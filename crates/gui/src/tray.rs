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
    Quit,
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

    static HANDLE: Mutex<Option<Handle<LinuxTray>>> = Mutex::new(None);

    struct LinuxTray;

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
            let summary = crate::settings::load().summary();
            vec![
                StandardItem {
                    label: "Resize Copied Files".into(),
                    activate: Box::new(|_| emit(TrayEvent::ResizeCopied)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: summary,
                    enabled: false,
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

        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            // Keep the service alive; COSMIC/KDE can restart the watcher.
            true
        }
    }

    pub fn start_platform() -> Result<(), String> {
        let mut slot = HANDLE
            .lock()
            .map_err(|_| "tray handle lock poisoned".to_string())?;
        if slot.is_some() {
            return Ok(());
        }
        let handle = LinuxTray
            .spawn()
            .map_err(|e| format!("could not create StatusNotifierItem tray: {e}"))?;
        *slot = Some(handle);
        Ok(())
    }

    pub fn stop_platform() {
        if let Ok(mut slot) = HANDLE.lock()
            && let Some(handle) = slot.take()
        {
            handle.shutdown();
        }
    }

    pub fn is_running_platform() -> bool {
        HANDLE.lock().map(|slot| slot.is_some()).unwrap_or(false)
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
            let menu = Menu::new();
            let resize = MenuItem::with_id(RESIZE_ID, "Resize Copied Files", true, None);
            let summary = MenuItem::with_id(
                "wasmffmpeg-defaults",
                crate::settings::load().summary(),
                false,
                None,
            );
            let show = MenuItem::with_id(SHOW_ID, "Open GUI / Settings", true, None);
            let quit = MenuItem::with_id(QUIT_ID, "Quit", true, None);
            menu.append(&resize)
                .and_then(|_| menu.append(&summary))
                .and_then(|_| menu.append(&PredefinedMenuItem::separator()))
                .and_then(|_| menu.append(&show))
                .and_then(|_| menu.append(&quit))
                .map_err(|e| format!("could not build tray menu: {e}"))?;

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
}

use platform::{is_running_platform, start_platform, stop_platform};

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
        assert_eq!(rx.recv().unwrap(), TrayEvent::Show);
        assert_eq!(rx.recv().unwrap(), TrayEvent::ResizeCopied);
        assert_eq!(rx.recv().unwrap(), TrayEvent::Quit);
        if let Ok(mut slot) = event_slot().lock() {
            *slot = None;
        }
    }
}
