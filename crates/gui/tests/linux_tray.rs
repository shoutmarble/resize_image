//! Linux StatusNotifierItem regression tests.
//!
//! These cover the COSMIC/ksni crash where a tray menu callback called the
//! blocking `Handle::update` API (`compat::block_on`) on ksni's Tokio thread.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasmffmpeg_gui::settings;
use wasmffmpeg_gui::tray;
use zbus::blocking::{Connection, Proxy, connection};
use zbus::zvariant::OwnedValue;

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const MENU_PATH: &str = "/MenuBar";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

type LayoutTuple = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct SessionBus {
    child: Child,
}

impl SessionBus {
    fn start() -> Self {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1", "--nopidfile"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon should start a private session bus");
        let mut address = String::new();
        BufReader::new(child.stdout.take().expect("dbus-daemon stdout"))
            .read_line(&mut address)
            .expect("dbus-daemon should print its address");
        let address = address.trim().to_string();
        assert!(
            !address.is_empty(),
            "dbus-daemon printed an empty bus address"
        );
        // SAFETY: this integration test owns the process environment for the
        // duration of the tray checks and does not spawn concurrent tests that
        // read the bus address.
        unsafe {
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address);
        }
        Self { child }
    }
}

impl Drop for SessionBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct WatcherState {
    registered_items: Vec<String>,
}

struct MockWatcher {
    state: Arc<Mutex<WatcherState>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl MockWatcher {
    async fn register_status_notifier_item(&self, service: &str) -> zbus::fdo::Result<()> {
        self.state
            .lock()
            .unwrap()
            .registered_items
            .push(service.to_string());
        Ok(())
    }

    async fn register_status_notifier_host(&self, _service: &str) -> zbus::fdo::Result<()> {
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> zbus::fdo::Result<Vec<String>> {
        Ok(self.state.lock().unwrap().registered_items.clone())
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> zbus::fdo::Result<bool> {
        Ok(true)
    }

    #[zbus(property)]
    fn protocol_version(&self) -> zbus::fdo::Result<i32> {
        Ok(0)
    }
}

struct LayoutNode {
    id: i32,
    properties: HashMap<String, OwnedValue>,
    children: Vec<LayoutNode>,
}

fn decode_layout(layout: LayoutTuple) -> LayoutNode {
    LayoutNode {
        id: layout.0,
        properties: layout.1,
        children: layout.2.into_iter().map(layout_from_value).collect(),
    }
}

fn layout_from_value(value: OwnedValue) -> LayoutNode {
    let layout: LayoutTuple = value
        .try_into()
        .expect("menu child should decode into a layout tuple");
    decode_layout(layout)
}

fn find_layout_by_label<'a>(layout: &'a LayoutNode, label: &str) -> Option<&'a LayoutNode> {
    if layout
        .properties
        .get("label")
        .and_then(|value| value.clone().try_into().ok())
        == Some(label.to_string())
    {
        return Some(layout);
    }
    layout
        .children
        .iter()
        .find_map(|child| find_layout_by_label(child, label))
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool, description: &str) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {description}");
}

fn session_connection() -> Connection {
    connection::Builder::session()
        .expect("session bus builder")
        .method_timeout(DEFAULT_TIMEOUT)
        .build()
        .expect("session bus connection")
}

fn menu_layout(connection: &Connection, service: &str) -> LayoutNode {
    let proxy = Proxy::new(connection, service, MENU_PATH, MENU_INTERFACE)
        .expect("dbusmenu proxy should be valid");
    let (_, layout): (u32, LayoutTuple) = proxy
        .call("GetLayout", &(0_i32, -1_i32, Vec::<String>::new()))
        .expect("GetLayout should succeed while the tray is alive");
    decode_layout(layout)
}

fn click_menu_item(connection: &Connection, service: &str, id: i32) {
    let proxy = Proxy::new(connection, service, MENU_PATH, MENU_INTERFACE)
        .expect("dbusmenu proxy should be valid");
    proxy
        .call::<_, _, ()>(
            "Event",
            &(id, "clicked".to_string(), OwnedValue::from(0_u8), 0_u32),
        )
        .expect("menu click should be delivered");
}

fn click_label(connection: &Connection, service: &str, label: &str) {
    let layout = menu_layout(connection, service);
    let item = find_layout_by_label(&layout, label)
        .unwrap_or_else(|| panic!("menu should contain {label:?}"));
    click_menu_item(connection, service, item.id);
}

#[test]
fn tray_menu_clicks_and_updates_do_not_reenter_ksni_runtime() {
    let config = tempfile::tempdir().expect("temp config dir");
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", config.path());
    }
    settings::save(&settings::Settings::default());

    let _bus = SessionBus::start();
    let watcher_state = Arc::new(Mutex::new(WatcherState {
        registered_items: Vec::new(),
    }));
    let _watcher = connection::Builder::session()
        .expect("watcher bus builder")
        .serve_at(
            WATCHER_PATH,
            MockWatcher {
                state: watcher_state.clone(),
            },
        )
        .expect("watcher path")
        .name(WATCHER_NAME)
        .expect("watcher name")
        .build()
        .expect("mock StatusNotifierWatcher");

    let _events = tray::start().expect("tray should start against the mock watcher");
    wait_until(
        DEFAULT_TIMEOUT,
        || !watcher_state.lock().unwrap().registered_items.is_empty(),
        "tray registration",
    );
    let service = watcher_state.lock().unwrap().registered_items[0].clone();
    let connection = session_connection();

    click_label(&connection, &service, "Allow upscale");
    wait_until(
        DEFAULT_TIMEOUT,
        || settings::load().allow_upscale,
        "upscale setting after first tray click",
    );

    // A second click used to hit ksni's poisoned RadioGroup/menu mutex after
    // the first callback panicked inside `block_on`.
    click_label(&connection, &service, "Allow upscale");
    wait_until(
        DEFAULT_TIMEOUT,
        || !settings::load().allow_upscale,
        "upscale setting after second tray click",
    );

    click_label(&connection, &service, "1280×720 (HD)");
    wait_until(
        DEFAULT_TIMEOUT,
        || settings::load().preset == settings::Preset::Hd,
        "preset after radio menu click",
    );

    // Tray updates from a Tokio runtime must not call ksni's blocking
    // `Handle` methods on that runtime thread.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async {
        tray::refresh();
        tray::ensure_started().expect("ensure_started from a Tokio runtime");
    });

    let layout = menu_layout(&connection, &service);
    assert!(
        find_layout_by_label(&layout, "Allow upscale").is_some(),
        "tray menu should still answer GetLayout after clicks and updates"
    );
    assert!(tray::is_running(), "tray service should still be running");

    tray::stop();
}
