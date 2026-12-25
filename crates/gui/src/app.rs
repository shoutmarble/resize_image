//! The iced application: state, messages, update, view, subscription.

use crate::backend::{self, ProbeInfo};
use crate::cli::{self, LaunchMode};
use crate::events::{self, ShellEvent};
use crate::instance::{self, Acquire};
use crate::settings::{self, Preset, Settings};
use crate::shell::{self, CloseAction};
use crate::tray;
use iced::widget::{
    Column, button, checkbox, column, container, image, pick_list, progress_bar, row, scrollable,
    space, text, tooltip,
};
use iced::{Alignment, Element, Length, Size, Subscription, Task, Theme, event, window};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use wasmffmpeg_core::{ImageFormat, MediaKind, OutputFormat, VideoFormat};

pub type JobId = u64;

/// Window/taskbar icon, embedded so the release binary is self-contained.
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icons/icon_256.png");
/// Small icon shown next to the title in the header.
const TITLE_ICON_PNG: &[u8] = include_bytes!("../assets/icons/icon_64.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Probing,
    Unsupported,
    Pending,
    Running,
    Done,
    Cancelled,
    Failed,
}

pub struct Row {
    pub id: JobId,
    pub input: PathBuf,
    pub kind: Option<MediaKind>,
    pub format: Option<OutputFormat>,
    pub status: Status,
    pub progress: f32,
    pub probe: Option<ProbeInfo>,
    pub error: Option<String>,
}

pub struct App {
    rows: Vec<Row>,
    next_id: JobId,
    out_dir: Option<PathBuf>,
    image_format: ImageFormat,
    video_format: VideoFormat,
    preset: Preset,
    allow_upscale: bool,
    ffmpeg_error: Option<String>,
    cancel_flags: HashMap<JobId, Arc<AtomicBool>>,
    running: Option<JobId>,
    drag_hover: bool,
    window_id: Option<window::Id>,
    tray_active: bool,
    hide_when_tray_ready: bool,
    /// Ignore close/minimize until the window has actually been focused.
    /// X11/winit can emit a spurious CloseRequested while a window is opening.
    window_ready: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    AddFiles,
    FilesAdded(Vec<PathBuf>),
    PickOutputDir,
    OutputDirPicked(Option<PathBuf>),
    ClearOutputDir,
    ReloadSettings,
    FileDropped(PathBuf),
    DragHover(bool),
    Probed(JobId, Result<ProbeInfo, String>),
    SetRowFormat(JobId, OutputFormat),
    SetDefaultImageFormat(ImageFormat),
    SetDefaultVideoFormat(VideoFormat),
    SetPreset(Preset),
    ToggleUpscale(bool),
    RemoveRow(JobId),
    ClearFinished,
    Start,
    JobProgress(JobId, f32),
    JobFinished(JobId, Result<PathBuf, backend::BackendError>),
    CancelJob(JobId),
    StopAll,
    ShowWindow,
    ResizeCopied,
    QuickResizeFinished,
    HideWindow,
    Quit,
    WindowOpened(window::Id),
    WindowClosed(window::Id),
    CloseRequested(window::Id),
    CheckMinimized,
    Minimized(Option<bool>),
    WindowFocused,
}

static LAUNCH_MODE: OnceLock<LaunchMode> = OnceLock::new();
static INSTANCE_GUARD: OnceLock<instance::InstanceGuard> = OnceLock::new();
static QUICK_RESIZE_RUNNING: AtomicBool = AtomicBool::new(false);

/// Application entry point called from `main`.
pub fn run() -> iced::Result {
    prefer_x11_for_drag_and_drop();

    let launch_mode = match cli::parse(std::env::args()) {
        Ok(cli::Cli::Help) => {
            print!("{}", cli::help_text());
            return Ok(());
        }
        Ok(cli::Cli::ResizeFiles(paths)) => {
            let code = crate::quick::resize_paths_and_notify(&paths);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Ok(cli::Cli::Run(mode)) => mode,
        Err(e) => {
            eprintln!("wasmffmpeg: {e}");
            eprintln!("Try --help for usage.");
            std::process::exit(2);
        }
    };
    let _ = LAUNCH_MODE.set(launch_mode);

    let show_requests = match instance::acquire_in(&instance::runtime_dir()) {
        Ok(Acquire::Secondary) => return Ok(()),
        Ok(Acquire::Primary {
            guard,
            show_requests,
        }) => {
            let _ = INSTANCE_GUARD.set(guard);
            Some(show_requests)
        }
        Err(e) => {
            eprintln!("wasmffmpeg: single-instance lock failed: {e}");
            None
        }
    };

    let tray_events = match tray::start() {
        Ok(rx) => Some(rx),
        Err(e) => {
            eprintln!("wasmffmpeg: system tray unavailable ({e}); opening the window instead");
            None
        }
    };
    events::start_pumps(tray_events, show_requests);

    iced::daemon(boot, update, view)
        .subscription(subscription)
        .theme(Theme::Dark)
        .title("wasmffmpeg — media converter")
        .run()
}

/// Routes the app through XWayland on Linux/Wayland sessions.
///
/// winit's Wayland backend does not implement file drag & drop
/// (rust-windowing/winit#1881, iced-rs/iced#2538), so on Wayland
/// `FileDropped`/`FileHovered` never fire. Running under X11 makes them
/// work. Only applies when an X server is actually available (`DISPLAY`),
/// i.e. XWayland. Set `WASMFFMPEG_NATIVE_WAYLAND=1` to keep native Wayland
/// (drop stays broken there until winit ships its new DnD API in iced).
#[cfg(target_os = "linux")]
fn prefer_x11_for_drag_and_drop() {
    if std::env::var_os("WASMFFMPEG_NATIVE_WAYLAND").is_some() {
        return;
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_some() {
        // SAFETY: called at process start, before iced/winit spins up any
        // threads, so no concurrent env access can occur.
        unsafe {
            std::env::set_var("WINIT_UNIX_BACKEND", "x11");
            // Keep WAYLAND_DISPLAY so the hidden tray process can still read
            // the clipboard through data-control when that protocol is enabled.
        }
        eprintln!(
            "wasmffmpeg: using the X11 backend so drag & drop works \
             (set WASMFFMPEG_NATIVE_WAYLAND=1 to use native Wayland instead)"
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn prefer_x11_for_drag_and_drop() {}

pub fn boot() -> (App, Task<Msg>) {
    let ffmpeg_error = backend::check_ffmpeg_available().err();
    let settings = settings::load();
    let tray_active = tray::is_running();
    let launch_mode = LAUNCH_MODE.get().copied().unwrap_or(LaunchMode::Hidden);
    let mut app = App {
        rows: Vec::new(),
        next_id: 0,
        out_dir: settings.out_dir,
        image_format: settings.image_format,
        video_format: settings.video_format,
        preset: settings.preset,
        allow_upscale: settings.allow_upscale,
        ffmpeg_error,
        cancel_flags: HashMap::new(),
        running: None,
        drag_hover: false,
        window_id: None,
        tray_active,
        hide_when_tray_ready: !tray_active && launch_mode == LaunchMode::Hidden,
        window_ready: false,
    };
    let task = if shell::should_open_window_on_start(tray_active, launch_mode) {
        open_main_window(&mut app)
    } else {
        Task::none()
    };
    (app, task)
}

fn window_settings() -> window::Settings {
    window::Settings {
        size: Size::new(1100.0, 720.0),
        position: window::Position::Centered,
        // A missing/corrupt icon must never stop the app from starting.
        icon: window::icon::from_file_data(WINDOW_ICON_PNG, None).ok(),
        // Keep the window alive until we decide to hide it. Some X11/XWayland
        // stacks emit CloseRequested while a window is being mapped.
        exit_on_close_request: false,
        ..Default::default()
    }
}

fn open_main_window(app: &mut App) -> Task<Msg> {
    if let Some(id) = app.window_id {
        return Task::batch([window::minimize(id, false), window::gain_focus(id)]);
    }
    let (id, open) = window::open(window_settings());
    app.window_id = Some(id);
    open.map(Msg::WindowOpened)
}

fn hide_or_exit(app: &mut App) -> Task<Msg> {
    match shell::close_action(app.tray_active) {
        CloseAction::Hide => {
            if let Some(id) = app.window_id.take() {
                window::close(id)
            } else {
                Task::none()
            }
        }
        CloseAction::Exit => iced::exit(),
    }
}

fn supported_extensions() -> Vec<&'static str> {
    wasmffmpeg_core::media::IMAGE_EXTENSIONS
        .iter()
        .chain(wasmffmpeg_core::media::VIDEO_EXTENSIONS)
        .copied()
        .collect()
}

fn update(app: &mut App, msg: Msg) -> Task<Msg> {
    match msg {
        Msg::AddFiles => Task::perform(
            async {
                rfd::AsyncFileDialog::new()
                    .set_title("Add media files")
                    .add_filter("Media files", &supported_extensions())
                    .pick_files()
                    .await
                    .map(|handles| handles.iter().map(|h| h.path().to_path_buf()).collect())
                    .unwrap_or_default()
            },
            Msg::FilesAdded,
        ),
        Msg::FileDropped(path) => {
            app.drag_hover = false;
            update(app, Msg::FilesAdded(vec![path]))
        }
        Msg::DragHover(hovering) => {
            app.drag_hover = hovering;
            Task::none()
        }
        Msg::FilesAdded(paths) => {
            let mut tasks = Vec::new();
            for path in paths {
                if app.rows.iter().any(|r| r.input == path) {
                    continue;
                }
                let kind = MediaKind::from_path(&path);
                let id = app.next_id;
                app.next_id += 1;
                let row = Row {
                    id,
                    input: path.clone(),
                    kind,
                    format: kind.map(|k| match k {
                        MediaKind::Image => OutputFormat::Image(app.image_format),
                        MediaKind::Video => OutputFormat::Video(app.video_format),
                    }),
                    status: if kind.is_some() {
                        Status::Probing
                    } else {
                        Status::Unsupported
                    },
                    progress: 0.0,
                    probe: None,
                    error: None,
                };
                app.rows.push(row);
                if kind.is_some() {
                    tasks.push(Task::perform(
                        {
                            let path = path.clone();
                            async move { backend::native::probe(&path).map_err(|e| e.to_string()) }
                        },
                        move |result| Msg::Probed(id, result),
                    ));
                }
            }
            Task::batch(tasks)
        }
        Msg::Probed(id, result) => {
            let mut became_pending = false;
            if let Some(row) = app.rows.iter_mut().find(|r| r.id == id) {
                match result {
                    Ok(info) => {
                        row.probe = Some(info);
                        row.status = Status::Pending;
                        became_pending = true;
                    }
                    Err(e) => {
                        row.error = Some(e);
                        row.status = Status::Failed;
                    }
                }
            }
            // Files start converting as soon as they are ready; if the queue
            // is already busy they simply wait their turn.
            if became_pending {
                start_next(app)
            } else {
                Task::none()
            }
        }
        Msg::PickOutputDir => Task::perform(
            async {
                rfd::AsyncFileDialog::new()
                    .set_title("Choose output folder")
                    .pick_folder()
                    .await
                    .map(|h| h.path().to_path_buf())
            },
            Msg::OutputDirPicked,
        ),
        Msg::OutputDirPicked(dir) => {
            if let Some(dir) = dir {
                app.out_dir = Some(dir);
                app.persist();
            }
            Task::none()
        }
        Msg::ClearOutputDir => {
            app.out_dir = None;
            app.persist();
            Task::none()
        }
        Msg::ReloadSettings => {
            app.apply_settings(settings::load());
            Task::none()
        }
        Msg::SetRowFormat(id, format) => {
            if let Some(row) = app.rows.iter_mut().find(|r| r.id == id) {
                row.format = Some(format);
            }
            Task::none()
        }
        Msg::SetDefaultImageFormat(format) => {
            app.image_format = format;
            app.persist();
            Task::none()
        }
        Msg::SetDefaultVideoFormat(format) => {
            app.video_format = format;
            app.persist();
            Task::none()
        }
        Msg::SetPreset(preset) => {
            app.preset = preset;
            app.persist();
            Task::none()
        }
        Msg::ToggleUpscale(allow) => {
            app.allow_upscale = allow;
            app.persist();
            Task::none()
        }
        Msg::RemoveRow(id) => {
            if app.running != Some(id) {
                app.rows.retain(|r| r.id != id);
            }
            Task::none()
        }
        Msg::ClearFinished => {
            app.rows
                .retain(|r| !matches!(r.status, Status::Done | Status::Cancelled));
            Task::none()
        }
        Msg::Start => start_next(app),
        Msg::JobProgress(id, progress) => {
            if let Some(row) = app.rows.iter_mut().find(|r| r.id == id) {
                row.progress = progress;
            }
            Task::none()
        }
        Msg::JobFinished(id, result) => {
            app.cancel_flags.remove(&id);
            if app.running == Some(id) {
                app.running = None;
            }
            if let Some(row) = app.rows.iter_mut().find(|r| r.id == id) {
                match result {
                    Ok(_) => {
                        row.status = Status::Done;
                        row.progress = 1.0;
                    }
                    Err(backend::BackendError::Cancelled) => {
                        row.status = Status::Cancelled;
                    }
                    Err(e) => {
                        row.status = Status::Failed;
                        row.error = Some(e.to_string());
                    }
                }
            }
            start_next(app)
        }
        Msg::CancelJob(id) => {
            if let Some(flag) = app.cancel_flags.get(&id) {
                flag.store(true, Ordering::Relaxed);
            }
            Task::none()
        }
        Msg::StopAll => {
            for flag in app.cancel_flags.values() {
                flag.store(true, Ordering::Relaxed);
            }
            for row in app.rows.iter_mut() {
                if row.status == Status::Pending {
                    row.status = Status::Cancelled;
                }
            }
            Task::none()
        }
        Msg::ShowWindow => open_main_window(app),
        Msg::ResizeCopied => {
            if !crate::quick::try_begin_batch(&QUICK_RESIZE_RUNNING) {
                crate::notify::show("wasmffmpeg", "A resize is already running.");
                Task::none()
            } else {
                Task::perform(
                    async {
                        let (tx, rx) = futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            crate::quick::resize_clipboard_and_notify();
                            let _ = tx.send(());
                        });
                        let _ = rx.await;
                    },
                    |_| Msg::QuickResizeFinished,
                )
            }
        }
        Msg::QuickResizeFinished => {
            crate::quick::end_batch(&QUICK_RESIZE_RUNNING);
            Task::none()
        }
        Msg::HideWindow => hide_or_exit(app),
        Msg::CloseRequested(_) => {
            if app.window_ready {
                hide_or_exit(app)
            } else {
                Task::none()
            }
        }
        Msg::WindowFocused => {
            app.window_ready = true;
            Task::none()
        }
        Msg::Quit => {
            tray::stop();
            iced::exit()
        }
        Msg::WindowOpened(id) => {
            app.window_id = Some(id);
            app.window_ready = false;
            if !app.tray_active && tray::ensure_started().is_ok() && tray::is_running() {
                app.tray_active = true;
            }
            if app.hide_when_tray_ready && app.tray_active {
                app.hide_when_tray_ready = false;
                hide_or_exit(app)
            } else {
                window::gain_focus(id)
            }
        }
        Msg::WindowClosed(id) => {
            if app.window_id == Some(id) {
                app.window_id = None;
                app.window_ready = false;
            }
            if app.tray_active {
                Task::none()
            } else {
                iced::exit()
            }
        }
        Msg::CheckMinimized => {
            if let Some(id) = app.window_id {
                window::is_minimized(id).map(Msg::Minimized)
            } else {
                Task::none()
            }
        }
        Msg::Minimized(Some(true)) if app.window_ready => hide_or_exit(app),
        Msg::Minimized(_) => Task::none(),
    }
}

impl App {
    /// Where this row's output lands: the user-chosen folder when set,
    /// otherwise the input file's own folder.
    fn out_dir_for(&self, row: &Row) -> Option<PathBuf> {
        self.out_dir.clone().or_else(|| {
            row.input.parent().map(|p| {
                if p.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    p.to_path_buf()
                }
            })
        })
    }

    /// Saves the current preferences; failures are logged inside
    /// `settings::save` and never interrupt the session.
    fn persist(&self) {
        settings::save(&Settings {
            out_dir: self.out_dir.clone(),
            image_format: self.image_format,
            video_format: self.video_format,
            preset: self.preset,
            allow_upscale: self.allow_upscale,
        });
        tray::refresh();
    }

    fn apply_settings(&mut self, settings: Settings) {
        self.out_dir = settings.out_dir;
        self.image_format = settings.image_format;
        self.video_format = settings.video_format;
        self.preset = settings.preset;
        self.allow_upscale = settings.allow_upscale;
    }
}

/// Starts the next pending job, if any and none is running. Rows whose
/// output directory cannot be created fail immediately and the queue moves
/// on. Exactly one ffmpeg runs at a time.
fn start_next(app: &mut App) -> Task<Msg> {
    if app.running.is_some() {
        return Task::none();
    }
    let Some(index) = app
        .rows
        .iter()
        .position(|r| r.status == Status::Pending && r.probe.is_some())
    else {
        app.running = None;
        return Task::none();
    };

    let Some(out_dir) = app.out_dir_for(&app.rows[index]) else {
        let row = &mut app.rows[index];
        row.status = Status::Failed;
        row.error = Some("cannot determine output folder".into());
        return start_next(app);
    };

    let row = &mut app.rows[index];
    let id = row.id;
    let probe = row.probe.expect("checked above");
    let format = row.format.expect("pending rows always have a format");

    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        row.status = Status::Failed;
        row.error = Some(format!("cannot create output folder: {e}"));
        return start_next(app);
    }

    let output = backend::native::unique_output_path(
        &out_dir,
        &row.input,
        format,
        &backend::native::timestamp_now(),
    );
    row.status = Status::Running;
    row.progress = 0.0;

    let flag = Arc::new(AtomicBool::new(false));
    app.cancel_flags.insert(id, flag.clone());
    app.running = Some(id);

    let job = wasmffmpeg_core::ConversionJob {
        input: row.input.clone(),
        output,
        format,
        input_width: probe.width,
        input_height: probe.height,
        resize: app.preset.spec(app.allow_upscale),
    };
    let duration = probe.duration_secs;
    let sipper = backend::native::convert(job, duration, flag);
    Task::sip(
        sipper,
        move |progress| Msg::JobProgress(id, progress),
        move |output| Msg::JobFinished(id, output),
    )
}

fn subscription(_app: &App) -> Subscription<Msg> {
    let subscriptions = vec![
        event::listen().filter_map(|event| match event {
            iced::Event::Window(window::Event::FileHovered(_)) => Some(Msg::DragHover(true)),
            iced::Event::Window(window::Event::FileDropped(path)) => Some(Msg::FileDropped(path)),
            iced::Event::Window(window::Event::FilesHoveredLeft) => Some(Msg::DragHover(false)),
            // Minimizing typically unfocuses the window; we then query the
            // minimized flag and hide to the tray so the dock entry disappears.
            iced::Event::Window(window::Event::Focused) => Some(Msg::WindowFocused),
            iced::Event::Window(window::Event::Unfocused) => Some(Msg::CheckMinimized),
            _ => None,
        }),
        window::close_requests().map(Msg::CloseRequested),
        window::close_events().map(Msg::WindowClosed),
        Subscription::run(shell_event_stream),
    ];
    Subscription::batch(subscriptions)
}

fn shell_event_stream() -> impl iced::futures::Stream<Item = Msg> {
    iced::stream::channel(32, async |mut output| {
        let (tx, mut async_rx) = iced::futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            loop {
                while let Some(event) = events::pop() {
                    if tx.unbounded_send(event).is_err() {
                        return;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        });
        use iced::futures::{SinkExt, StreamExt};
        while let Some(event) = async_rx.next().await {
            let msg = match event {
                ShellEvent::Show => Msg::ShowWindow,
                ShellEvent::ResizeCopied => Msg::ResizeCopied,
                ShellEvent::SettingsChanged => Msg::ReloadSettings,
                ShellEvent::Quit => Msg::Quit,
            };
            if output.send(msg).await.is_err() {
                break;
            }
        }
    })
}

fn view(app: &App, _window: window::Id) -> Element<'_, Msg> {
    let mut content = column![].spacing(12);

    if let Some(error) = &app.ffmpeg_error {
        content = content.push(
            container(text(error).size(14))
                .padding(12)
                .width(Length::Fill)
                .style(container::danger),
        );
    }

    let header = row![
        image(image::Handle::from_bytes(TITLE_ICON_PNG))
            .width(32)
            .height(32),
        text("wasmffmpeg").size(24),
        space().width(Length::Fill),
        button("Add files").on_press(Msg::AddFiles),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let controls = row![
        text("Size:"),
        pick_list(Preset::ALL, Some(app.preset), Msg::SetPreset),
        checkbox(app.allow_upscale)
            .label("Allow upscale")
            .on_toggle(Msg::ToggleUpscale),
        text("Images →"),
        pick_list(
            ImageFormat::ALL,
            Some(app.image_format),
            Msg::SetDefaultImageFormat
        ),
        text("Videos →"),
        pick_list(
            VideoFormat::ALL,
            Some(app.video_format),
            Msg::SetDefaultVideoFormat
        ),
        space().width(Length::Fill),
        text(format!(
            "Output: {}",
            settings::Settings {
                out_dir: app.out_dir.clone(),
                image_format: app.image_format,
                video_format: app.video_format,
                preset: app.preset,
                allow_upscale: app.allow_upscale,
            }
            .output_label()
        ))
        .size(13),
        button("Output folder…").on_press(Msg::PickOutputDir),
        button("Same folder").on_press(Msg::ClearOutputDir),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let pending = app
        .rows
        .iter()
        .filter(|r| r.status == Status::Pending)
        .count();
    let mut start_button = button("Convert");
    if pending > 0 && app.ffmpeg_error.is_none() && app.running.is_none() {
        start_button = start_button.on_press(Msg::Start);
    }
    let mut stop_button = button("Stop all");
    if app.running.is_some() {
        stop_button = stop_button.on_press(Msg::StopAll);
    }
    let actions = row![
        start_button,
        stop_button,
        button("Clear finished").on_press(Msg::ClearFinished),
        text(format!("{} file(s), {} ready", app.rows.len(), pending)).size(13),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let list = app
        .rows
        .iter()
        .fold(Column::new().spacing(8), |col, row| col.push(view_row(row)));

    let hovering = app.drag_hover;
    // The drop zone swallows all remaining window space, so the drop target
    // always reaches the bottom edge no matter how the window is resized.
    // The queue list lives inside it once files exist.
    let zone_body: Element<'_, Msg> = if app.rows.is_empty() {
        container(
            text(if hovering {
                "Release to add — conversion starts immediately"
            } else {
                "Drag & drop images/videos anywhere here — conversion starts automatically"
            })
            .size(15),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
    } else {
        column![
            text(if hovering {
                "Release to add — conversion starts immediately"
            } else {
                "Drop more files here — conversion starts automatically"
            })
            .size(12),
            scrollable(list),
        ]
        .spacing(8)
        .into()
    };
    let drop_zone = container(zone_body)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(move |theme: &Theme| drop_zone_style(theme, hovering));

    content = content
        .push(header)
        .push(controls)
        .push(actions)
        .push(drop_zone);
    container(content).padding(16).into()
}

/// Highlights the drop zone while files hover over the window.
fn drop_zone_style(theme: &Theme, hovering: bool) -> container::Style {
    let palette = theme.extended_palette();
    let (border_color, background) = if hovering {
        (palette.primary.strong.color, palette.primary.weak.color)
    } else {
        (
            palette.background.strong.color,
            palette.background.weak.color,
        )
    };
    container::Style {
        border: iced::Border {
            color: border_color,
            width: 2.0,
            radius: 8.0.into(),
        },
        background: Some(iced::Background::Color(background)),
        ..Default::default()
    }
}

fn view_row(row: &Row) -> Element<'_, Msg> {
    let id = row.id;
    let name = row
        .input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?")
        .to_string();

    let kind_label = match row.kind {
        Some(MediaKind::Image) => "image",
        Some(MediaKind::Video) => "video",
        None => "unsupported",
    };

    let mut line = row![
        text(name).width(Length::FillPortion(3)),
        text(kind_label).width(Length::FillPortion(1)),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    if let (Some(kind), Some(format)) = (row.kind, row.format) {
        line = line.push(
            pick_list(OutputFormat::all_for(kind), Some(format), move |f| {
                Msg::SetRowFormat(id, f)
            })
            .width(Length::FillPortion(2)),
        );
    } else {
        line = line.push(text("—").width(Length::FillPortion(2)));
    }

    let status_widget: Element<'_, Msg> = match row.status {
        Status::Probing => text("Probing…").size(13).into(),
        Status::Unsupported => text("Unsupported type").size(13).into(),
        Status::Pending => {
            let dims = row
                .probe
                .map(|p| format!("{}×{}", p.width, p.height))
                .unwrap_or_default();
            text(format!("Ready {dims}")).size(13).into()
        }
        Status::Running if row.kind == Some(MediaKind::Image) => {
            text("Processing…").size(13).into()
        }
        Status::Running => progress_bar(0.0..=1.0, row.progress).into(),
        Status::Done => text("Done").size(13).into(),
        Status::Cancelled => text("Cancelled").size(13).into(),
        Status::Failed => tooltip(
            text("Failed").size(13),
            text(row.error.clone().unwrap_or_default()).size(12),
            tooltip::Position::Bottom,
        )
        .into(),
    };
    line = line.push(container(status_widget).width(Length::FillPortion(2)));

    if row.status == Status::Running {
        line = line.push(button("Cancel").on_press(Msg::CancelJob(id)));
    } else {
        line = line.push(button("Remove").on_press(Msg::RemoveRow(id)));
    }

    line.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn app() -> App {
        App {
            rows: Vec::new(),
            next_id: 0,
            out_dir: None,
            image_format: ImageFormat::Jpeg,
            video_format: VideoFormat::Mp4H264,
            preset: Preset::Fhd,
            allow_upscale: false,
            ffmpeg_error: None,
            cancel_flags: HashMap::new(),
            running: None,
            drag_hover: false,
            window_id: None,
            tray_active: false,
            hide_when_tray_ready: false,
            window_ready: false,
        }
    }

    fn row(input: &str) -> Row {
        Row {
            id: 0,
            input: PathBuf::from(input),
            kind: MediaKind::from_path(Path::new(input)),
            format: None,
            status: Status::Pending,
            progress: 0.0,
            probe: None,
            error: None,
        }
    }

    #[test]
    fn out_dir_defaults_to_input_folder() {
        let app = app();
        assert_eq!(
            app.out_dir_for(&row("/media/clip.mp4")),
            Some(PathBuf::from("/media"))
        );
    }

    #[test]
    fn reload_settings_syncs_gui_defaults() {
        let mut app = app();
        app.apply_settings(Settings {
            out_dir: Some(PathBuf::from("/tray/out")),
            image_format: ImageFormat::Png,
            video_format: VideoFormat::WebMVp9,
            preset: Preset::Hd,
            allow_upscale: true,
        });
        assert_eq!(app.out_dir, Some(PathBuf::from("/tray/out")));
        assert_eq!(app.image_format, ImageFormat::Png);
        assert_eq!(app.video_format, VideoFormat::WebMVp9);
        assert_eq!(app.preset, Preset::Hd);
        assert!(app.allow_upscale);
    }

    #[test]
    fn clear_output_dir_resets_to_source_folder() {
        let mut app = app();
        app.out_dir = Some(PathBuf::from("/chosen"));
        app.out_dir = None;
        assert_eq!(
            app.out_dir_for(&row("/media/clip.mp4")),
            Some(PathBuf::from("/media"))
        );
    }

    #[test]
    fn chosen_out_dir_wins_over_input_folder() {
        let mut app = app();
        app.out_dir = Some(PathBuf::from("/chosen"));
        assert_eq!(
            app.out_dir_for(&row("/media/clip.mp4")),
            Some(PathBuf::from("/chosen"))
        );
    }

    #[test]
    fn bare_filename_falls_back_to_current_dir() {
        let app = app();
        assert_eq!(app.out_dir_for(&row("clip.mp4")), Some(PathBuf::from(".")));
    }

    #[test]
    fn added_files_get_persisted_default_formats() {
        let mut app = app();
        app.image_format = ImageFormat::WebP;
        app.video_format = VideoFormat::WebMAv1;
        let _ = update(
            &mut app,
            Msg::FilesAdded(vec![PathBuf::from("/a/photo.png")]),
        );
        let _ = update(
            &mut app,
            Msg::FilesAdded(vec![PathBuf::from("/a/clip.mkv")]),
        );
        assert_eq!(
            app.rows[0].format,
            Some(OutputFormat::Image(ImageFormat::WebP))
        );
        assert_eq!(
            app.rows[1].format,
            Some(OutputFormat::Video(VideoFormat::WebMAv1))
        );
    }

    #[test]
    fn start_next_is_a_no_op_while_running() {
        let mut app = app();
        app.running = Some(42);
        let _ = update(&mut app, Msg::Start);
        assert_eq!(app.running, Some(42));
        assert!(app.rows.is_empty());
    }

    #[test]
    fn drag_hover_toggles_and_drop_clears_it() {
        let mut app = app();
        let _ = update(&mut app, Msg::DragHover(true));
        assert!(app.drag_hover);
        let _ = update(&mut app, Msg::FileDropped(PathBuf::from("/a/photo.png")));
        assert!(!app.drag_hover);
        assert_eq!(app.rows.len(), 1);
    }
}
