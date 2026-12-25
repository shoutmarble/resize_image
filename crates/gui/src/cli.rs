//! Command-line flags for launching the desktop app.

use std::path::PathBuf;

/// How the process should present itself on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// Stay in the tray with no window (the default).
    Hidden,
    /// Open the main window immediately.
    Show,
}

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    Run(LaunchMode),
    /// Headless automatic resize of the given paths.
    ResizeFiles(Vec<PathBuf>),
    Help,
}

/// Parses `std::env::args`-style arguments. The first item is the program name.
pub fn parse<I, S>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut mode = LaunchMode::Hidden;
    let mut saw_show = false;
    let mut saw_hidden = false;
    let mut resize_files = None::<Vec<PathBuf>>;

    let mut args = args.into_iter();
    let _program = args.next();
    while let Some(arg) = args.next() {
        match arg.as_ref() {
            "-h" | "--help" => return Ok(Cli::Help),
            "--show" => {
                saw_show = true;
                mode = LaunchMode::Show;
            }
            "--hidden" => {
                saw_hidden = true;
                mode = LaunchMode::Hidden;
            }
            "--resize-files" => {
                let paths: Vec<PathBuf> =
                    args.by_ref().map(|p| PathBuf::from(p.as_ref())).collect();
                if paths.is_empty() {
                    return Err("--resize-files needs at least one path".into());
                }
                resize_files = Some(paths);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if saw_show && saw_hidden {
        return Err("use either --show or --hidden, not both".into());
    }
    if let Some(paths) = resize_files {
        if saw_show || saw_hidden {
            return Err("--resize-files cannot be combined with --show or --hidden".into());
        }
        return Ok(Cli::ResizeFiles(paths));
    }

    Ok(Cli::Run(mode))
}

pub fn help_text() -> &'static str {
    "\
wasmffmpeg — media converter

Usage:
  wasmffmpeg-gui [--hidden|--show]
  wasmffmpeg-gui --resize-files <paths...>

Options:
  --hidden    Start in the system tray with no window (default)
  --show      Open the main window on launch
  --resize-files
              Resize the given files with the saved GUI defaults and exit
  -h, --help  Show this help

The app stays running in the system tray. Left-click the tray icon to
resize files copied in the file manager. Right-click for Resize Copied
Files, Open GUI / Settings, and Quit. Close or minimize the window to
hide it back to the tray.
"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_launch_is_hidden() {
        assert_eq!(
            parse(["wasmffmpeg-gui"]).unwrap(),
            Cli::Run(LaunchMode::Hidden)
        );
    }

    #[test]
    fn show_flag_opens_the_window() {
        assert_eq!(
            parse(["wasmffmpeg-gui", "--show"]).unwrap(),
            Cli::Run(LaunchMode::Show)
        );
    }

    #[test]
    fn hidden_flag_keeps_the_window_closed() {
        assert_eq!(
            parse(["wasmffmpeg-gui", "--hidden"]).unwrap(),
            Cli::Run(LaunchMode::Hidden)
        );
    }

    #[test]
    fn help_flags_are_recognized() {
        assert_eq!(parse(["wasmffmpeg-gui", "--help"]).unwrap(), Cli::Help);
        assert_eq!(parse(["wasmffmpeg-gui", "-h"]).unwrap(), Cli::Help);
    }

    #[test]
    fn unknown_arguments_are_rejected() {
        let err = parse(["wasmffmpeg-gui", "--verbose"]).unwrap_err();
        assert!(err.contains("--verbose"), "{err}");
    }

    #[test]
    fn show_and_hidden_together_are_rejected() {
        let err = parse(["wasmffmpeg-gui", "--show", "--hidden"]).unwrap_err();
        assert!(err.contains("--show") || err.contains("both"), "{err}");
    }

    #[test]
    fn resize_files_collects_paths() {
        assert_eq!(
            parse([
                "wasmffmpeg-gui",
                "--resize-files",
                "/tmp/a.png",
                "/tmp/b.mp4"
            ])
            .unwrap(),
            Cli::ResizeFiles(vec![
                PathBuf::from("/tmp/a.png"),
                PathBuf::from("/tmp/b.mp4")
            ])
        );
    }

    #[test]
    fn resize_files_requires_a_path() {
        let err = parse(["wasmffmpeg-gui", "--resize-files"]).unwrap_err();
        assert!(err.contains("--resize-files"), "{err}");
    }
}
