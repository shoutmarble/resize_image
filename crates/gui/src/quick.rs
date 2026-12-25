//! Headless batch resize using the persisted GUI defaults.

use crate::backend::{self, native};
use crate::clipboard;
use crate::notify;
use crate::settings::{self, Settings};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wasmffmpeg_core::{ConversionJob, MediaKind, OutputFormat};

/// Result of one automatic batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReport {
    pub resized: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

impl BatchReport {
    pub fn notification_body(&self, settings: &Settings) -> String {
        let destination = settings
            .out_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "the same folder as each input".into());
        if self.resized.is_empty() && self.failed.is_empty() {
            return "No files were resized.".into();
        }
        let mut body = format!("Resized {} file(s) to {}.", self.resized.len(), destination);
        if !self.failed.is_empty() {
            body.push_str(&format!(" {} failed.", self.failed.len()));
            if let Some((path, error)) = self.failed.first() {
                body.push_str(&format!(
                    " First error: {} ({error})",
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                ));
            }
        }
        body
    }
}

/// Reads the clipboard and resizes every supported file with saved defaults.
pub fn resize_clipboard() -> Result<BatchReport, String> {
    let paths = clipboard::read_supported_media()?;
    if paths.is_empty() {
        return Err(
            "No supported images or videos on the clipboard. Copy files in COSMIC Files with Ctrl+C, then click the tray icon. Right-click the tray icon to open the GUI."
                .into(),
        );
    }
    resize_paths(&paths)
}

/// Resizes `paths` with the saved defaults.
pub fn resize_paths(paths: &[PathBuf]) -> Result<BatchReport, String> {
    backend::check_ffmpeg_available()?;
    let settings = settings::load();
    let supported = clipboard::supported_media_paths(paths.iter().cloned());
    if supported.is_empty() {
        return Err("None of the given paths are supported image or video files.".into());
    }

    let mut report = BatchReport {
        resized: Vec::new(),
        failed: Vec::new(),
    };
    for path in supported {
        match resize_one(&path, &settings) {
            Ok(output) => report.resized.push(output),
            Err(e) => report.failed.push((path, e)),
        }
    }
    Ok(report)
}

fn resize_one(path: &Path, settings: &Settings) -> Result<PathBuf, String> {
    let kind = MediaKind::from_path(path).ok_or_else(|| "unsupported file type".to_string())?;
    let probe = native::probe(path).map_err(|e| e.to_string())?;
    let format = match kind {
        MediaKind::Image => OutputFormat::Image(settings.image_format),
        MediaKind::Video => OutputFormat::Video(settings.video_format),
    };
    let out_dir = settings.out_dir.clone().or_else(|| {
        path.parent().map(|p| {
            if p.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                p.to_path_buf()
            }
        })
    });
    let Some(out_dir) = out_dir else {
        return Err("cannot determine output folder".into());
    };
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create output folder: {e}"))?;
    let output = native::unique_output_path(&out_dir, path, format, &native::timestamp_now());
    let job = ConversionJob {
        input: path.to_path_buf(),
        output: output.clone(),
        format,
        input_width: probe.width,
        input_height: probe.height,
        resize: settings.preset.spec(settings.allow_upscale),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    futures::executor::block_on(native::convert(job, probe.duration_secs, cancel))
        .map_err(|e| e.to_string())?;
    Ok(output)
}

/// Runs a clipboard resize and shows the matching desktop notification.
pub fn resize_clipboard_and_notify() {
    notify::show("wasmffmpeg", "Resizing copied files…");
    match resize_clipboard() {
        Ok(report) => {
            let settings = settings::load();
            notify::show("wasmffmpeg", &report.notification_body(&settings));
        }
        Err(e) => notify::show("wasmffmpeg", &e),
    }
}

/// Runs a path resize and shows the matching desktop notification.
pub fn resize_paths_and_notify(paths: &[PathBuf]) -> i32 {
    notify::show("wasmffmpeg", "Resizing files…");
    match resize_paths(paths) {
        Ok(report) => {
            let settings = settings::load();
            let body = report.notification_body(&settings);
            notify::show("wasmffmpeg", &body);
            println!("{body}");
            if report.failed.is_empty() { 0 } else { 1 }
        }
        Err(e) => {
            notify::show("wasmffmpeg", &e);
            eprintln!("wasmffmpeg: {e}");
            1
        }
    }
}

/// Prevents overlapping tray batches.
pub fn try_begin_batch(flag: &AtomicBool) -> bool {
    flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

pub fn end_batch(flag: &AtomicBool) {
    flag.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_body_summarizes_success_and_failures() {
        let settings = Settings::default();
        let report = BatchReport {
            resized: vec![PathBuf::from("/tmp/a.jpg")],
            failed: vec![(PathBuf::from("/tmp/b.mp4"), "boom".into())],
        };
        let body = report.notification_body(&settings);
        assert!(body.contains("Resized 1 file(s)"), "{body}");
        assert!(body.contains("1 failed"), "{body}");
        assert!(body.contains("b.mp4"), "{body}");
    }
}
