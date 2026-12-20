//! One TableCross per user: a second start shows the window of the running one and ends.
//!
//! The running app holds an exclusive lock on `instance.lock` in the settings folder (the system
//! frees it when the process ends, also after a crash) and listens on a loopback port named in
//! `instance.port`. A second start asks it there to show its window. A running app that does not
//! answer is on its way out (an update or a restart): the new one waits for the lock then.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use eframe::egui;

/// How long a new start waits for a running app that does not answer to end.
const WAIT_FOR_EXIT: Duration = Duration::from_secs(15);
/// How long the running app may take to answer.
const ANSWER_WITHIN: Duration = Duration::from_millis(1500);
const SHOW: &str = "show";
const PING: &str = "ping";
const OK: &str = "ok";

/// The window to show when another start asks for it (set once the window exists).
static WINDOW: OnceLock<egui::Context> = OnceLock::new();

/// Holds the lock while this app runs.
pub struct Instance {
    _lock: File,
}

/// Claims the one place for this app in `dir`. `None`: another one runs and was told to show its
/// window (unless `background`, a start at login); this one is to end. When the lock cannot be
/// used at all, this app runs (better twice than not at all).
pub fn claim(dir: &Path, background: bool) -> Option<Instance> {
    let _ = std::fs::create_dir_all(dir);
    let lock_path = dir.join("instance.lock");
    let port_path = dir.join("instance.port");
    let file = match File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(e) => {
            eprintln!("cannot open {}: {e}", lock_path.display());
            return Some(Instance { _lock: open_failed() });
        }
    };
    let deadline = Instant::now() + WAIT_FOR_EXIT;
    let mut asked = false;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => {
                eprintln!("cannot lock {}: {e}", lock_path.display());
                return Some(Instance { _lock: file });
            }
        }
        // Asked once: an app that answers runs on, one that does not is ending
        if !asked {
            asked = true;
            if ask(&port_path, if background { PING } else { SHOW }) {
                return None;
            }
        }
        if Instant::now() > deadline {
            eprintln!("another TableCross holds {} and does not answer", lock_path.display());
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    listen(&port_path);
    Some(Instance { _lock: file })
}

/// Lets requests to show the window reach `ctx`.
pub fn window_is(ctx: &egui::Context) {
    let _ = WINDOW.set(ctx.clone());
}

/// A stand-in when the lock file cannot be opened (the app runs without the check).
fn open_failed() -> File {
    File::open(if cfg!(windows) { "NUL" } else { "/dev/null" }).expect("the null device opens")
}

/// Sends `what` to the running app; true when it answered.
fn ask(port_path: &Path, what: &str) -> bool {
    let Some(port) = std::fs::read_to_string(port_path)
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
    else {
        return false;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, ANSWER_WITHIN) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(ANSWER_WITHIN));
    if writeln!(stream, "{what}").is_err() {
        return false;
    }
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).is_ok() && answer.trim() == OK
}

/// Answers other starts on a loopback port, named in `port_path`.
fn listen(port_path: &Path) {
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
        Ok(listener) => listener,
        Err(e) => {
            tracing::warn!("cannot listen for other starts: {e}");
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    if let Err(e) = std::fs::write(port_path, port.to_string()) {
        tracing::warn!("cannot write {}: {e}", port_path.display());
        return;
    }
    let _ = std::thread::Builder::new().name("other starts".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            answer(stream);
        }
    });
}

fn answer(stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(ANSWER_WITHIN));
    let mut request = String::new();
    let mut reader = BufReader::new(&stream);
    if reader.read_line(&mut request).is_err() {
        return;
    }
    match request.trim() {
        SHOW => {
            tracing::info!("TableCross was started again: showing the window of this one");
            if let Some(ctx) = WINDOW.get() {
                crate::tray::show_window_from_any_thread(ctx);
            }
        }
        PING => tracing::info!("TableCross was started again in the background: this one runs on"),
        _ => return,
    }
    let _ = (&stream).write_all(format!("{OK}\n").as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_finds_the_first_one() {
        let dir = std::env::temp_dir().join(format!("tc-single-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = claim(&dir, false);
        assert!(first.is_some());
        // The lock is per open file, so a second claim in the same process sees it taken
        assert!(claim(&dir, true).is_none());
        assert!(claim(&dir, false).is_none());
        drop(first);
        // Once the first one is gone, the place is free again
        assert!(claim(&dir, false).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
