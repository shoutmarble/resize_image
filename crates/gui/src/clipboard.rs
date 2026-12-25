//! Clipboard file-list parsing and headless clipboard reads.
//!
//! COSMIC Files puts copied paths on the clipboard as `text/uri-list` and
//! `x-special/gnome-copied-files`. A hidden tray process cannot use the
//! focused-window Wayland clipboard, so Linux reads go through data-control
//! and, when the app is on XWayland, the X11 CLIPBOARD selection.

use std::path::PathBuf;
use wasmffmpeg_core::MediaKind;

/// Parses clipboard payloads into local filesystem paths.
pub fn paths_from_clipboard_text(mime: &str, text: &str) -> Vec<PathBuf> {
    let mime = mime.to_ascii_lowercase();
    if mime.contains("gnome-copied-files") {
        parse_gnome_copied_files(text)
    } else if mime.contains("uri-list") {
        parse_uri_list(text)
    } else {
        parse_plain_paths(text)
    }
}

/// Keeps existing files whose extension the converter supports.
pub fn supported_media_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if out.iter().any(|seen| seen == &path) {
            continue;
        }
        if path.is_file() && MediaKind::from_path(&path).is_some() {
            out.push(path);
        }
    }
    out
}

fn parse_gnome_copied_files(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "copy" && *line != "cut")
        .filter_map(token_to_path)
        .collect()
}

fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(token_to_path)
        .collect()
}

fn parse_plain_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(token_to_path)
        .collect()
}

fn token_to_path(token: &str) -> Option<PathBuf> {
    if let Some(path) = file_uri_to_path(token) {
        return Some(path);
    }
    let path = PathBuf::from(token);
    if path.is_absolute() || token.starts_with('.') || path.exists() {
        Some(path)
    } else {
        None
    }
}

/// Converts a `file:` URI into a local path, including percent-decoding.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(stripped) = rest.strip_prefix("localhost") {
        stripped
    } else if rest.starts_with('/') {
        rest
    } else {
        // file://host/path — drop the host.
        rest.find('/').map(|i| &rest[i..])?
    };
    let decoded = percent_decode(path_part)?;
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = input.get(i + 1..i + 3)?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Reads supported media paths from the system clipboard.
pub fn read_supported_media() -> Result<Vec<PathBuf>, String> {
    let payloads = read_clipboard_payloads()?;
    let mut paths = Vec::new();
    for (mime, text) in payloads {
        paths.extend(paths_from_clipboard_text(&mime, &text));
    }
    Ok(supported_media_paths(paths))
}

fn read_clipboard_payloads() -> Result<Vec<(String, String)>, String> {
    let mut payloads = Vec::new();
    let mut errors = Vec::new();

    #[cfg(target_os = "linux")]
    {
        match linux::read_wayland_payloads() {
            Ok(found) => payloads.extend(found),
            Err(e) => errors.push(e),
        }
        if payloads.is_empty() {
            match linux::read_x11_payloads() {
                Ok(found) => payloads.extend(found),
                Err(e) => errors.push(e),
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        errors.push("clipboard file reads are implemented for Linux".into());
    }

    if payloads.is_empty() {
        if errors.is_empty() {
            Ok(Vec::new())
        } else {
            Err(errors.join("; "))
        }
    } else {
        Ok(payloads)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Read;
    use std::time::Duration;
    use x11rb::protocol::xproto::ConnectionExt as _;

    const MIME_CANDIDATES: &[&str] = &[
        "text/uri-list",
        "x-special/gnome-copied-files",
        "text/plain;charset=utf-8",
        "text/plain",
        "UTF8_STRING",
        "STRING",
    ];

    pub fn read_wayland_payloads() -> Result<Vec<(String, String)>, String> {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Err("Wayland display is not available".into());
        }
        use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};

        let mut payloads = Vec::new();
        let mut last_error = None;
        for mime in [
            "text/uri-list",
            "x-special/gnome-copied-files",
            "text/plain;charset=utf-8",
            "text/plain",
        ] {
            match get_contents(
                ClipboardType::Regular,
                Seat::Unspecified,
                MimeType::Specific(mime),
            ) {
                Ok((mut pipe, actual)) => {
                    let mut buf = Vec::new();
                    if pipe.read_to_end(&mut buf).is_ok()
                        && let Ok(text) = String::from_utf8(buf)
                        && !text.trim().is_empty()
                    {
                        payloads.push((actual, text));
                        if mime.starts_with("text/uri-list")
                            || mime.starts_with("x-special/gnome-copied-files")
                        {
                            break;
                        }
                    }
                }
                Err(e) => last_error = Some(e.to_string()),
            }
        }
        if payloads.is_empty() {
            Err(last_error.unwrap_or_else(|| "Wayland clipboard did not offer file paths".into()))
        } else {
            Ok(payloads)
        }
    }

    pub fn read_x11_payloads() -> Result<Vec<(String, String)>, String> {
        if std::env::var_os("DISPLAY").is_none() {
            return Err("X11 display is not available".into());
        }
        match read_x11_native() {
            Ok(payloads) if !payloads.is_empty() => Ok(payloads),
            Ok(_) | Err(_) => read_x11_xclip(),
        }
    }

    fn read_x11_native() -> Result<Vec<(String, String)>, String> {
        let clipboard = x11_clipboard::Clipboard::new().map_err(|e| e.to_string())?;
        let mut payloads = Vec::new();
        for mime in MIME_CANDIDATES {
            let target = clipboard
                .getter
                .connection
                .intern_atom(false, mime.as_bytes())
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?
                .atom;
            if let Ok(bytes) = clipboard.load(
                clipboard.getter.atoms.clipboard,
                target,
                clipboard.getter.atoms.property,
                Duration::from_millis(400),
            ) && let Ok(text) = String::from_utf8(bytes)
                && !text.trim().is_empty()
            {
                payloads.push(((*mime).to_string(), text));
                if *mime == "text/uri-list" || *mime == "x-special/gnome-copied-files" {
                    break;
                }
            }
        }
        Ok(payloads)
    }

    fn read_x11_xclip() -> Result<Vec<(String, String)>, String> {
        for mime in [
            "text/uri-list",
            "x-special/gnome-copied-files",
            "UTF8_STRING",
        ] {
            let output = std::process::Command::new("xclip")
                .args(["-selection", "clipboard", "-t", mime, "-o"])
                .output();
            if let Ok(output) = output
                && output.status.success()
                && let Ok(text) = String::from_utf8(output.stdout)
                && !text.trim().is_empty()
            {
                return Ok(vec![(mime.to_string(), text)]);
            }
        }
        Err("X11 clipboard did not offer file paths".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uri_list_and_decodes_spaces() {
        let text = "# copied\nfile:///tmp/My%20Photo.png\r\nfile://localhost/tmp/clip.mp4\r\n";
        let paths = paths_from_clipboard_text("text/uri-list", text);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/tmp/My Photo.png"),
                PathBuf::from("/tmp/clip.mp4")
            ]
        );
    }

    #[test]
    fn parses_gnome_copied_files() {
        let text = "copy\nfile:///media/a.jpg\nfile:///media/b.webm\n";
        let paths = paths_from_clipboard_text("x-special/gnome-copied-files", text);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/media/a.jpg"),
                PathBuf::from("/media/b.webm")
            ]
        );
    }

    #[test]
    fn parses_plain_file_uris_and_absolute_paths() {
        let text = "file:///tmp/one.png\n/tmp/two.mp4\nnot a path\n";
        let paths = paths_from_clipboard_text("text/plain", text);
        assert_eq!(
            paths,
            vec![PathBuf::from("/tmp/one.png"), PathBuf::from("/tmp/two.mp4")]
        );
    }

    #[test]
    fn supported_media_keeps_existing_image_and_video_files() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("shot.PNG");
        let video = dir.path().join("clip.mp4");
        let text = dir.path().join("notes.txt");
        std::fs::write(&image, b"img").unwrap();
        std::fs::write(&video, b"vid").unwrap();
        std::fs::write(&text, b"nope").unwrap();
        let kept = supported_media_paths(vec![image.clone(), video.clone(), text, image]);
        assert_eq!(kept, vec![dir.path().join("shot.PNG"), video]);
    }
}
