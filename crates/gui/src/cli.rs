//! Command-line flags for launching the desktop app.

/// How the process should present itself on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// Stay in the tray with no window (the default).
    Hidden,
    /// Open the main window immediately.
    Show,
}

/// Parsed command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Run(LaunchMode),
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

    for (index, arg) in args.into_iter().enumerate() {
        if index == 0 {
            continue;
        }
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
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if saw_show && saw_hidden {
        return Err("use either --show or --hidden, not both".into());
    }

    Ok(Cli::Run(mode))
}

pub fn help_text() -> &'static str {
    "\
wasmffmpeg — media converter

Usage:
  wasmffmpeg-gui [--hidden|--show]

Options:
  --hidden    Start in the system tray with no window (default)
  --show      Open the main window on launch
  -h, --help  Show this help

The app stays running in the system tray. Click the tray icon or choose
Show to open the window. Close or minimize the window to hide it back to
the tray. Choose Quit in the tray menu to exit.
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
}
