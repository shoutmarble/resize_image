//! Single-instance lock so a second launch focuses the existing tray app.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

const SHOW_COMMAND: &[u8] = b"show\n";

/// Holds the exclusive lock and the IPC listener for the primary instance.
pub struct InstanceGuard {
    _lock_file: File,
    _dir: PathBuf,
}

/// Result of trying to become the primary instance.
pub enum Acquire {
    Primary {
        guard: InstanceGuard,
        show_requests: Receiver<()>,
    },
    /// Another process already owns the lock; it has been asked to show.
    Secondary,
}

/// Directory used for the lock file and IPC endpoint.
pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("wasmffmpeg");
    }
    if let Some(dir) = std::env::var_os("TMPDIR") {
        return PathBuf::from(dir).join("wasmffmpeg");
    }
    if let Some(dir) = std::env::var_os("TEMP") {
        return PathBuf::from(dir).join("wasmffmpeg");
    }
    std::env::temp_dir().join("wasmffmpeg")
}

/// Tries to become the primary instance in `dir`.
pub fn acquire_in(dir: &Path) -> io::Result<Acquire> {
    std::fs::create_dir_all(dir)?;
    let lock_path = dir.join("instance.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .truncate(false)
        .open(&lock_path)?;

    match lock_file.try_lock() {
        Ok(()) => {
            let (tx, rx) = mpsc::channel();
            start_ipc_server(dir, tx)?;
            Ok(Acquire::Primary {
                guard: InstanceGuard {
                    _lock_file: lock_file,
                    _dir: dir.to_path_buf(),
                },
                show_requests: rx,
            })
        }
        Err(_) => {
            request_show_in(dir)?;
            Ok(Acquire::Secondary)
        }
    }
}

/// Asks the primary instance listening in `dir` to show its window.
pub fn request_show_in(dir: &Path) -> io::Result<()> {
    let mut last_error = None;
    for _ in 0..20 {
        match send_show(dir) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_error = Some(e);
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("primary instance did not respond")))
}

fn start_ipc_server(dir: &Path, tx: Sender<()>) -> io::Result<()> {
    #[cfg(unix)]
    {
        start_unix_server(dir, tx)
    }
    #[cfg(not(unix))]
    {
        start_tcp_server(dir, tx)
    }
}

fn send_show(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        send_unix_show(dir)
    }
    #[cfg(not(unix))]
    {
        send_tcp_show(dir)
    }
}

#[cfg(unix)]
fn socket_path(dir: &Path) -> PathBuf {
    dir.join("instance.sock")
}

#[cfg(unix)]
fn start_unix_server(dir: &Path, tx: Sender<()>) -> io::Result<()> {
    use std::os::unix::net::UnixListener;

    let path = socket_path(dir);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    thread::Builder::new()
        .name("wasmffmpeg-ipc".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 16];
                let _ = stream.read(&mut buf);
                if buf.starts_with(b"show") {
                    let _ = tx.send(());
                }
            }
        })?;
    Ok(())
}

#[cfg(unix)]
fn send_unix_show(dir: &Path) -> io::Result<()> {
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(socket_path(dir))?;
    stream.write_all(SHOW_COMMAND)?;
    Ok(())
}

#[cfg(not(unix))]
fn port_path(dir: &Path) -> PathBuf {
    dir.join("instance.port")
}

#[cfg(not(unix))]
fn start_tcp_server(dir: &Path, tx: Sender<()>) -> io::Result<()> {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::fs::write(port_path(dir), port.to_string())?;
    thread::Builder::new()
        .name("wasmffmpeg-ipc".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 16];
                let _ = stream.read(&mut buf);
                if buf.starts_with(b"show") {
                    let _ = tx.send(());
                }
            }
        })?;
    Ok(())
}

#[cfg(not(unix))]
fn send_tcp_show(dir: &Path) -> io::Result<()> {
    use std::net::TcpStream;

    let port: u16 = std::fs::read_to_string(port_path(dir))?
        .trim()
        .parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.write_all(SHOW_COMMAND)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_acquire_is_primary_and_second_process_is_secondary() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire_in(dir.path()).expect("primary");
        let Acquire::Primary {
            guard,
            show_requests,
        } = first
        else {
            panic!("first launch must own the lock");
        };

        // File locks are per-process on Unix, so the second acquire has to
        // happen in a child process — the same situation as a real relaunch.
        let exe = std::env::current_exe().expect("test binary");
        let status = std::process::Command::new(exe)
            .env("WASMFFMPEG_INSTANCE_CHILD", dir.path())
            .args(["--exact", "instance::tests::child_acquire_helper"])
            .status()
            .expect("spawn child");
        assert!(status.success(), "child exit: {status}");

        show_requests
            .recv_timeout(Duration::from_secs(2))
            .expect("secondary launch should ask the primary to show");

        drop(guard);
    }

    #[test]
    fn child_acquire_helper() {
        let Ok(dir) = std::env::var("WASMFFMPEG_INSTANCE_CHILD") else {
            return;
        };
        match acquire_in(Path::new(&dir)).expect("child acquire") {
            Acquire::Secondary => {}
            Acquire::Primary { .. } => panic!("child must not become primary"),
        }
    }

    #[test]
    fn request_show_without_primary_fails() {
        let dir = tempfile::tempdir().unwrap();
        assert!(request_show_in(dir.path()).is_err());
    }
}
