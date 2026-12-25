//! Desktop notifications for tray quick-resize results.

/// Shows a desktop notification. Failures are logged and never abort a resize.
pub fn show(summary: &str, body: &str) {
    if let Err(e) = show_inner(summary, body) {
        eprintln!("wasmffmpeg: notification failed: {e}");
        eprintln!("wasmffmpeg: {summary}: {body}");
    }
}

fn show_inner(summary: &str, body: &str) -> Result<(), String> {
    notify_rust::Notification::new()
        .summary(summary)
        .body(body)
        .appname("wasmffmpeg")
        .show()
        .map(|_| ())
        .map_err(|e| e.to_string())
}
