//! System tray / StatusNotifierItem integration.
//!
//! Linux uses `ksni` (D-Bus StatusNotifierItem), which is what COSMIC and other
//! Wayland panels implement. Windows and macOS use `tray-icon`.

use crate::icon::TRAY_ICON_PNG;
#[cfg(target_os = "linux")]
use crate::icon::TRAY_ICON_PNG_HIDPI;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

/// Events produced by the tray icon or its menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    ResizeCopied,
    SettingsChanged,
    Quit,
}

/// Snapshot of the tray defaults menu, used to keep the menu in sync with settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuState {
    pub preset_index: usize,
    pub allow_upscale: bool,
    pub image_index: usize,
    pub video_index: usize,
    pub output_label: String,
    pub custom_output: bool,
}

impl MenuState {
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self {
            preset_index: crate::settings::Preset::ALL
                .iter()
                .position(|preset| *preset == settings.preset)
                .unwrap_or(0),
            allow_upscale: settings.allow_upscale,
            image_index: wasmffmpeg_core::ImageFormat::ALL
                .iter()
                .position(|format| *format == settings.image_format)
                .unwrap_or(0),
            video_index: wasmffmpeg_core::VideoFormat::ALL
                .iter()
                .position(|format| *format == settings.video_format)
                .unwrap_or(0),
            output_label: settings.output_label(),
            custom_output: settings.out_dir.is_some(),
        }
    }
}

fn apply_settings(update: impl FnOnce(&mut crate::settings::Settings)) {
    let mut settings = crate::settings::load();
    update(&mut settings);
    crate::settings::save(&settings);
    emit(TrayEvent::SettingsChanged);
    refresh();
}

fn pick_output_folder() {
    std::thread::spawn(|| {
        let picked = futures::executor::block_on(
            rfd::AsyncFileDialog::new()
                .set_title("Choose output folder")
                .pick_folder(),
        );
        if let Some(handle) = picked {
            apply_settings(|settings| settings.out_dir = Some(handle.path().to_path_buf()));
        }
    });
}

/// Asks the platform tray to rebuild its menu from the saved settings.
pub fn refresh() {
    refresh_platform();
}

static EVENT_TX: OnceLock<Mutex<Option<Sender<TrayEvent>>>> = OnceLock::new();

fn event_slot() -> &'static Mutex<Option<Sender<TrayEvent>>> {
    EVENT_TX.get_or_init(|| Mutex::new(None))
}

fn emit(event: TrayEvent) {
    if let Ok(guard) = event_slot().lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(event);
    }
}

/// Starts the tray icon. Returns the event receiver on success.
pub fn start() -> Result<Receiver<TrayEvent>, String> {
    let (tx, rx) = mpsc::channel();
    {
        let mut slot = event_slot()
            .lock()
            .map_err(|_| "tray event lock poisoned".to_string())?;
        *slot = Some(tx);
    }
    start_platform()?;
    Ok(rx)
}

/// Stops the tray icon if it is running.
pub fn stop() {
    stop_platform();
    if let Ok(mut slot) = event_slot().lock() {
        *slot = None;
    }
}

/// Creates the platform tray if it is not running yet. Used on platforms
/// where the icon can only be created after the GUI event loop starts.
pub fn ensure_started() -> Result<(), String> {
    if is_running() {
        return Ok(());
    }
    start_platform()
}

pub fn is_running() -> bool {
    is_running_platform()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn tray_rgba() -> Result<(Vec<u8>, u32, u32), String> {
    let image = crate::icon::decode_png(TRAY_ICON_PNG)?;
    Ok((image.rgba, image.width, image.height))
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use crate::icon::{decode_png, rgba_to_argb};
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, ToolTip};
    use std::sync::Mutex;
    use std::sync::mpsc::{self, Sender};
    use std::thread;

    static HANDLE: Mutex<Option<Handle<LinuxTray>>> = Mutex::new(None);
    static REFRESH_TX: Mutex<Option<Sender<()>>> = Mutex::new(None);

    struct LinuxTray;

    fn lock_handle() -> std::sync::MutexGuard<'static, Option<Handle<LinuxTray>>> {
        HANDLE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_refresh_tx() -> std::sync::MutexGuard<'static, Option<Sender<()>>> {
        REFRESH_TX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs a blocking ksni call on a thread that is not driving Tokio.
    ///
    /// `ksni::blocking` uses `Runtime::block_on`. Calling it from a tray
    /// callback or from any other Tokio worker panics with
    /// "Cannot start a runtime from within a runtime" and then poisons
    /// ksni's menu mutex, which permanently freezes the tray.
    fn on_ksni_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        thread::Builder::new()
            .name("wasmffmpeg-ksni".into())
            .spawn(work)
            .expect("ksni helper thread should start")
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    fn spawn_refresh_worker(handle: Handle<LinuxTray>) {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("wasmffmpeg-tray-refresh".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    while rx.try_recv().is_ok() {}
                    let _ = handle.update(|_| {});
                }
            })
            .expect("tray refresh worker should start");
        *lock_refresh_tx() = Some(tx);
    }

    impl ksni::Tray for LinuxTray {
        fn id(&self) -> String {
            "wasmffmpeg".into()
        }

        fn title(&self) -> String {
            "wasmffmpeg".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            [TRAY_ICON_PNG, TRAY_ICON_PNG_HIDPI]
                .into_iter()
                .filter_map(|png| {
                    let image = decode_png(png).ok()?;
                    Some(Icon {
                        width: image.width as i32,
                        height: image.height as i32,
                        data: rgba_to_argb(&image.rgba),
                    })
                })
                .collect()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: "wasmffmpeg".into(),
                description: "Click to resize copied files".into(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            emit(TrayEvent::ResizeCopied);
        }

        fn secondary_activate(&mut self, _x: i32, _y: i32) {
            emit(TrayEvent::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            linux_menu()
        }

        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            // Keep the service alive; COSMIC/KDE can restart the watcher.
            true
        }
    }

    pub fn start_platform() -> Result<(), String> {
        let mut slot = lock_handle();
        if slot.is_some() {
            return Ok(());
        }
        let handle = on_ksni_thread(|| {
            LinuxTray
                .spawn()
                .map_err(|e| format!("could not create StatusNotifierItem tray: {e}"))
        })?;
        spawn_refresh_worker(handle.clone());
        *slot = Some(handle);
        Ok(())
    }

    pub fn stop_platform() {
        *lock_refresh_tx() = None;
        if let Some(handle) = lock_handle().take() {
            handle.shutdown();
        }
    }

    pub fn is_running_platform() -> bool {
        lock_handle().is_some()
    }

    pub fn refresh_platform() {
        // Never call Handle::update on the current thread: menu callbacks run
        // on ksni's Tokio runtime, and waiting here would also deadlock
        // because update needs the tray lock held by the callback.
        if let Some(tx) = lock_refresh_tx().as_ref() {
            let _ = tx.send(());
        }
    }

    fn linux_menu() -> Vec<MenuItem<LinuxTray>> {
        use crate::settings::Preset;
        use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, SubMenu};
        use wasmffmpeg_core::{ImageFormat, VideoFormat};

        let settings = crate::settings::load();
        let state = crate::tray::MenuState::from_settings(&settings);
        vec![
            StandardItem {
                label: "Resize Copied Files".into(),
                activate: Box::new(|_| emit(TrayEvent::ResizeCopied)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            SubMenu {
                label: "Size".into(),
                submenu: vec![
                    RadioGroup {
                        selected: state.preset_index,
                        select: Box::new(|_, index| {
                            if let Some(preset) = Preset::ALL.get(index).copied() {
                                apply_settings(|settings| settings.preset = preset);
                            }
                        }),
                        options: Preset::ALL
                            .iter()
                            .map(|preset| RadioItem {
                                label: preset.to_string(),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Allow upscale".into(),
                checked: state.allow_upscale,
                activate: Box::new(|_| {
                    apply_settings(|settings| settings.allow_upscale = !settings.allow_upscale);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Images →".into(),
                submenu: vec![
                    RadioGroup {
                        selected: state.image_index,
                        select: Box::new(|_, index| {
                            if let Some(format) = ImageFormat::ALL.get(index).copied() {
                                apply_settings(|settings| settings.image_format = format);
                            }
                        }),
                        options: ImageFormat::ALL
                            .iter()
                            .map(|format| RadioItem {
                                label: format.to_string(),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Videos →".into(),
                submenu: vec![
                    RadioGroup {
                        selected: state.video_index,
                        select: Box::new(|_, index| {
                            if let Some(format) = VideoFormat::ALL.get(index).copied() {
                                apply_settings(|settings| settings.video_format = format);
                            }
                        }),
                        options: VideoFormat::ALL
                            .iter()
                            .map(|format| RadioItem {
                                label: format.to_string(),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: format!("Output folder: {}", state.output_label),
                submenu: vec![
                    StandardItem {
                        label: format!("Current: {}", state.output_label),
                        enabled: false,
                        ..Default::default()
                    }
                    .into(),
                    StandardItem {
                        label: "Choose folder…".into(),
                        activate: Box::new(|_| pick_output_folder()),
                        ..Default::default()
                    }
                    .into(),
                    StandardItem {
                        label: "Same folder as source".into(),
                        enabled: state.custom_output,
                        activate: Box::new(|_| {
                            apply_settings(|settings| settings.out_dir = None);
                        }),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open GUI / Settings".into(),
                activate: Box::new(|_| emit(TrayEvent::Show)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_| emit(TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use super::*;
    use std::cell::RefCell;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    const SHOW_ID: &str = "wasmffmpeg-show";
    const RESIZE_ID: &str = "wasmffmpeg-resize";
    const QUIT_ID: &str = "wasmffmpeg-quit";

    thread_local! {
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
        static POLLING: RefCell<bool> = const { RefCell::new(false) };
    }

    pub fn start_platform() -> Result<(), String> {
        TRAY.with(|slot| {
            if slot.borrow().is_some() {
                return Ok(());
            }
            let (rgba, width, height) = tray_rgba()?;
            let icon = Icon::from_rgba(rgba, width, height)
                .map_err(|e| format!("invalid tray icon: {e}"))?;
            let menu =
                build_desktop_menu().map_err(|e| format!("could not build tray menu: {e}"))?;

            let tray = TrayIconBuilder::new()
                .with_tooltip("wasmffmpeg")
                .with_icon(icon)
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()
                .map_err(|e| format!("could not create tray icon: {e}"))?;
            *slot.borrow_mut() = Some(tray);
            start_polling();
            Ok(())
        })
    }

    fn start_polling() {
        POLLING.with(|flag| {
            if *flag.borrow() {
                return;
            }
            *flag.borrow_mut() = true;
            std::thread::Builder::new()
                .name("wasmffmpeg-tray".into())
                .spawn(|| {
                    loop {
                        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                            if matches!(
                                event,
                                TrayIconEvent::Click {
                                    button: tray_icon::MouseButton::Left,
                                    button_state: tray_icon::MouseButtonState::Up,
                                    ..
                                } | TrayIconEvent::DoubleClick {
                                    button: tray_icon::MouseButton::Left,
                                    ..
                                }
                            ) {
                                emit(TrayEvent::ResizeCopied);
                            }
                        }
                        while let Ok(event) = MenuEvent::receiver().try_recv() {
                            if event.id.0 == SHOW_ID {
                                emit(TrayEvent::Show);
                            } else if event.id.0 == RESIZE_ID {
                                emit(TrayEvent::ResizeCopied);
                            } else if event.id.0 == QUIT_ID {
                                emit(TrayEvent::Quit);
                            } else {
                                handle_desktop_menu(&event.id.0);
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                })
                .ok();
        });
    }

    pub fn stop_platform() {
        TRAY.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    pub fn is_running_platform() -> bool {
        TRAY.with(|slot| slot.borrow().is_some())
    }

    pub fn refresh_platform() {
        TRAY.with(|slot| {
            if let Some(tray) = slot.borrow().as_ref()
                && let Ok(menu) = build_desktop_menu()
            {
                tray.set_menu(Some(Box::new(menu)));
            }
        });
    }

    fn build_desktop_menu() -> Result<Menu, tray_icon::menu::Error> {
        use tray_icon::menu::{CheckMenuItem, Submenu};

        let settings = crate::settings::load();
        let state = crate::tray::MenuState::from_settings(&settings);
        let menu = Menu::new();
        menu.append(&MenuItem::with_id(
            RESIZE_ID,
            "Resize Copied Files",
            true,
            None,
        ))?;

        let size = Submenu::new("Size", true);
        for (index, preset) in crate::settings::Preset::ALL.iter().enumerate() {
            size.append(&CheckMenuItem::with_id(
                format!("size-{index}"),
                preset.to_string(),
                true,
                index == state.preset_index,
                None,
            ))?;
        }
        menu.append(&size)?;
        menu.append(&CheckMenuItem::with_id(
            "upscale",
            "Allow upscale",
            true,
            state.allow_upscale,
            None,
        ))?;

        let images = Submenu::new("Images →", true);
        for (index, format) in wasmffmpeg_core::ImageFormat::ALL.iter().enumerate() {
            images.append(&CheckMenuItem::with_id(
                format!("image-{index}"),
                format.to_string(),
                true,
                index == state.image_index,
                None,
            ))?;
        }
        menu.append(&images)?;

        let videos = Submenu::new("Videos →", true);
        for (index, format) in wasmffmpeg_core::VideoFormat::ALL.iter().enumerate() {
            videos.append(&CheckMenuItem::with_id(
                format!("video-{index}"),
                format.to_string(),
                true,
                index == state.video_index,
                None,
            ))?;
        }
        menu.append(&videos)?;

        let output = Submenu::new(format!("Output folder: {}", state.output_label), true);
        output.append(&MenuItem::with_id(
            "output-current",
            format!("Current: {}", state.output_label),
            false,
            None,
        ))?;
        output.append(&MenuItem::with_id(
            "output-choose",
            "Choose folder…",
            true,
            None,
        ))?;
        output.append(&MenuItem::with_id(
            "output-reset",
            "Same folder as source",
            state.custom_output,
            None,
        ))?;
        menu.append(&output)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&MenuItem::with_id(
            SHOW_ID,
            "Open GUI / Settings",
            true,
            None,
        ))?;
        menu.append(&MenuItem::with_id(QUIT_ID, "Quit", true, None))?;
        Ok(menu)
    }

    fn handle_desktop_menu(id: &str) {
        if let Some(index) = id.strip_prefix("size-").and_then(|s| s.parse().ok())
            && let Some(preset) = crate::settings::Preset::ALL.get(index).copied()
        {
            apply_settings(|settings| settings.preset = preset);
        } else if id == "upscale" {
            apply_settings(|settings| settings.allow_upscale = !settings.allow_upscale);
        } else if let Some(index) = id.strip_prefix("image-").and_then(|s| s.parse().ok())
            && let Some(format) = wasmffmpeg_core::ImageFormat::ALL.get(index).copied()
        {
            apply_settings(|settings| settings.image_format = format);
        } else if let Some(index) = id.strip_prefix("video-").and_then(|s| s.parse().ok())
            && let Some(format) = wasmffmpeg_core::VideoFormat::ALL.get(index).copied()
        {
            apply_settings(|settings| settings.video_format = format);
        } else if id == "output-choose" {
            pick_output_folder();
        } else if id == "output-reset" {
            apply_settings(|settings| settings.out_dir = None);
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    pub fn start_platform() -> Result<(), String> {
        Err("system tray is not supported on this platform".into())
    }

    pub fn stop_platform() {}

    pub fn is_running_platform() -> bool {
        false
    }

    pub fn refresh_platform() {}
}

use platform::{is_running_platform, refresh_platform, start_platform, stop_platform};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_event_channel_delivers_show_and_quit() {
        let (tx, rx) = mpsc::channel();
        {
            let mut slot = event_slot().lock().unwrap();
            *slot = Some(tx);
        }
        emit(TrayEvent::Show);
        emit(TrayEvent::ResizeCopied);
        emit(TrayEvent::Quit);
        emit(TrayEvent::SettingsChanged);
        assert_eq!(rx.recv().unwrap(), TrayEvent::Show);
        assert_eq!(rx.recv().unwrap(), TrayEvent::ResizeCopied);
        assert_eq!(rx.recv().unwrap(), TrayEvent::Quit);
        assert_eq!(rx.recv().unwrap(), TrayEvent::SettingsChanged);
        if let Ok(mut slot) = event_slot().lock() {
            *slot = None;
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refresh_from_tokio_runtime_does_not_panic_when_tray_is_stopped() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            refresh();
        });
    }

    #[test]
    fn menu_state_tracks_saved_defaults() {
        let settings = crate::settings::Settings {
            out_dir: Some(std::path::PathBuf::from("/chosen/exports")),
            image_format: wasmffmpeg_core::ImageFormat::WebP,
            video_format: wasmffmpeg_core::VideoFormat::WebMAv1,
            preset: crate::settings::Preset::Uhd,
            allow_upscale: true,
        };
        let state = MenuState::from_settings(&settings);
        assert_eq!(state.preset_index, 2);
        assert!(state.allow_upscale);
        assert_eq!(state.image_index, 2);
        assert_eq!(state.video_index, 3);
        assert_eq!(state.output_label, "exports");
        assert!(state.custom_output);

        let reset = MenuState::from_settings(&crate::settings::Settings::default());
        assert_eq!(reset.output_label, "Same folder as source");
        assert!(!reset.custom_output);
    }
}
