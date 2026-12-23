//! Local PTY-backed session backed by `portable-pty` (ConPTY on Windows).

// This module is the public building block consumed by the app layer.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use portable_pty::{Child, CommandBuilder, MasterPty};

use super::shell::ShellProfile;
use super::{PtySize, SessionBackend, SessionEvent};

/// A local shell session running in a PTY.
pub struct LocalPtySession {
    /// PTY master, shared with the Windows exit watcher.
    ///
    /// It is wrapped in `Option` because dropping the master is the only way
    /// to close the pseudoconsole (and unblock the reader) on Windows: the
    /// master is taken out once the child exits or [`SessionBackend::close`]
    /// is called. On Unix the master is never taken until drop.
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    writer: Mutex<Box<dyn Write + Send>>,
    /// Child handle, shared with the reader thread (exit status) and the
    /// Windows exit watcher (`try_wait`).
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    rx: Mutex<Receiver<SessionEvent>>,
    alive: Arc<AtomicBool>,
}

impl std::fmt::Debug for LocalPtySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalPtySession")
            .field("alive", &self.is_alive())
            .finish()
    }
}

/// Convert the public [`PtySize`] into a `portable_pty` size, clamping to
/// sane minimums.
fn to_pty_size(size: PtySize) -> portable_pty::PtySize {
    portable_pty::PtySize {
        rows: size.rows.max(1),
        cols: size.cols.max(2),
        pixel_width: 0,
        pixel_height: 0,
    }
}

impl LocalPtySession {
    /// Spawn `shell` in a new PTY of the given size.
    ///
    /// `on_event` is invoked from the background reader thread whenever an
    /// event is pushed into the queue (output, error, or exit); the callback
    /// must not block and is expected to wake the UI/event loop.
    ///
    /// Windows note: ConPTY emits a cursor-position query (`ESC[6n`) before
    /// it flushes the child's output and waits for a reply. The consumer (a
    /// VT parser such as `alacritty_terminal`, which surfaces it as a
    /// `PtyWrite` event) must answer it through [`SessionBackend::write`],
    /// e.g. `ESC[1;1R`; a headless consumer must do the same or output will
    /// stall.
    pub fn spawn(
        shell: &ShellProfile,
        size: PtySize,
        on_event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let pty_system = portable_pty::native_pty_system();
        let pair = pty_system
            .openpty(to_pty_size(size))
            .map_err(|e| format!("failed to open PTY: {e}"))?;

        let mut cmd = CommandBuilder::new(&shell.program);
        cmd.args(&shell.args);
        if let Some(cwd) = &shell.cwd {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to spawn shell '{}': {e}", shell.program))?;
        // Drop the slave handle so the PTY reports EOF once the child exits.
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("failed to clone PTY reader: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("failed to take PTY writer: {e}"))?;

        let (tx, rx) = mpsc::channel::<SessionEvent>();
        let alive = Arc::new(AtomicBool::new(true));
        let child = Arc::new(Mutex::new(child));
        let master = Arc::new(Mutex::new(Some(pair.master)));
        let captured_exit_code: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));

        let reader_alive = Arc::clone(&alive);
        let reader_child = Arc::clone(&child);
        let reader_exit_code = Arc::clone(&captured_exit_code);
        let reader_tx: Sender<SessionEvent> = tx;
        thread::Builder::new()
            .name("termc-pty-read".to_string())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if reader_tx
                                .send(SessionEvent::Output(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                            on_event();
                        }
                        Err(e) => {
                            if reader_alive.load(Ordering::SeqCst) {
                                let _ = reader_tx.send(SessionEvent::Error(e.to_string()));
                                on_event();
                            }
                            break;
                        }
                    }
                }

                reader_alive.store(false, Ordering::SeqCst);

                // Reuse exit code captured by the Windows watcher if available,
                // otherwise poll briefly for child exit status.
                let exit_code = (*reader_exit_code.lock())
                    .or_else(|| wait_exit_code(&reader_child, Duration::from_millis(500)));

                let _ = reader_tx.send(SessionEvent::Exited(exit_code));
                on_event();
            })
            .map_err(|e| format!("failed to spawn PTY reader thread: {e}"))?;

        // On Windows, ConPTY keeps its output pipe open after the child
        // process exits (the `openconsole` host stays alive until
        // `ClosePseudoConsole` runs), so the reader never sees EOF on its
        // own. Watch for child exit and close the master so the reader can
        // finish, after giving ConPTY a moment to flush the last output.
        #[cfg(windows)]
        {
            let watcher_child = Arc::clone(&child);
            let watcher_master = Arc::clone(&master);
            let watcher_alive = Arc::clone(&alive);
            let watcher_exit_code = Arc::clone(&captured_exit_code);
            thread::Builder::new()
                .name("termc-pty-watch".to_string())
                .spawn(move || {
                    loop {
                        if !watcher_alive.load(Ordering::SeqCst) {
                            return;
                        }
                        match watcher_child.lock().try_wait() {
                            Ok(Some(status)) => {
                                *watcher_exit_code.lock() = Some(status.exit_code());
                                break;
                            }
                            Ok(None) => {}
                            Err(_) => return,
                        }
                        thread::sleep(Duration::from_millis(50));
                    }

                    // Grace period for ConPTY to flush trailing output that
                    // was produced around the time the child exited.
                    for _ in 0..10 {
                        if !watcher_alive.load(Ordering::SeqCst) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(15));
                    }

                    if watcher_alive.load(Ordering::SeqCst) {
                        // Mark not-alive first so the reader's error path
                        // doesn't report a spurious `Error` event.
                        watcher_alive.store(false, Ordering::SeqCst);
                        // Dropping the master runs `ClosePseudoConsole`, which
                        // makes the blocked reader return EOF/error.
                        let _ = watcher_master.lock().take();
                    }
                })
                .map_err(|e| format!("failed to spawn PTY watcher thread: {e}"))?;
        }

        Ok(Self {
            master,
            writer: Mutex::new(writer),
            child,
            rx: Mutex::new(rx),
            alive,
        })
    }
}

/// Poll `try_wait` until the child is reapable or `timeout` elapses.
fn wait_exit_code(
    child: &Mutex<Box<dyn Child + Send + Sync>>,
    timeout: std::time::Duration,
) -> Option<u32> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.lock().try_wait() {
            Ok(Some(status)) => return Some(status.exit_code()),
            Ok(None) => {}
            Err(_) => return None,
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

impl SessionBackend for LocalPtySession {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        let mut writer = self.writer.lock();
        writer.write_all(data)?;
        writer.flush()
    }

    fn resize(&self, size: PtySize) -> std::io::Result<()> {
        let master = self.master.lock();
        let Some(master) = master.as_ref() else {
            // The session has already exited/closed; nothing to resize.
            return Ok(());
        };
        master
            .resize(to_pty_size(size))
            .map_err(|e| std::io::Error::other(format!("failed to resize PTY: {e}")))
    }

    fn try_recv(&self) -> Option<SessionEvent> {
        self.rx.lock().try_recv().ok()
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.alive.store(false, Ordering::SeqCst);
        // The child may already have exited; kill errors are expected then.
        let _ = self.child.lock().kill();
        // Dropping the master closes the PTY (and on Windows the
        // pseudoconsole), unblocking the reader thread so it can terminate.
        let _ = self.master.lock().take();
    }
}

impl Drop for LocalPtySession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    fn echo_shell() -> ShellProfile {
        #[cfg(windows)]
        {
            ShellProfile {
                id: "test-cmd".to_string(),
                name: "Test cmd".to_string(),
                program: "cmd.exe".to_string(),
                args: vec!["/C".to_string(), "echo hello_termc".to_string()],
                cwd: None,
            }
        }
        #[cfg(not(windows))]
        {
            ShellProfile {
                id: "test-sh".to_string(),
                name: "Test sh".to_string(),
                program: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "echo hello_termc".to_string()],
                cwd: None,
            }
        }
    }

    #[test]
    fn spawn_echo_smoke() {
        let fired = Arc::new(AtomicUsize::new(0));
        let fired_cb = Arc::clone(&fired);
        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            fired_cb.fetch_add(1, Ordering::SeqCst);
        });

        let session =
            LocalPtySession::spawn(&echo_shell(), PtySize { cols: 80, rows: 24 }, on_event)
                .expect("spawn should succeed");

        let mut collected: Vec<u8> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_exit = false;
        let mut answered_dsr = false;
        while Instant::now() < deadline {
            let mut got_output_after_exit = false;
            match session.try_recv() {
                Some(SessionEvent::Output(bytes)) => {
                    collected.extend_from_slice(&bytes);
                    // Act as the terminal emulator would: Windows ConPTY
                    // emits a cursor-position query (`ESC[6n`) and waits for
                    // the host to report the cursor position before it
                    // flushes the child's output.
                    if !answered_dsr && collected.windows(4).any(|w| w == b"\x1b[6n") {
                        answered_dsr = true;
                        let _ = session.write(b"\x1b[1;1R");
                    }
                }
                Some(SessionEvent::Exited(_)) => saw_exit = true,
                Some(SessionEvent::Error(e)) => panic!("unexpected PTY error: {e}"),
                Some(
                    SessionEvent::Status(_)
                    | SessionEvent::Connected
                    | SessionEvent::HostKeyPrompt(_),
                ) => {}
                None => thread::sleep(Duration::from_millis(20)),
            }
            if saw_exit {
                // Drain any trailing output that arrived with the exit event.
                while let Some(ev) = session.try_recv() {
                    if let SessionEvent::Output(bytes) = ev {
                        collected.extend_from_slice(&bytes);
                        got_output_after_exit = true;
                    }
                }
                if !got_output_after_exit {
                    break;
                }
            }
        }

        assert!(
            collected.windows(11).any(|w| w == b"hello_termc"),
            "expected output containing hello_termc, got: {:?}",
            String::from_utf8_lossy(&collected)
        );
        assert!(
            fired.load(Ordering::SeqCst) > 0,
            "on_event callback should have been invoked"
        );
        assert!(
            saw_exit,
            "expected an Exited event after the child finished"
        );
    }

    #[test]
    fn write_and_resize_work() {
        #[cfg(windows)]
        let shell = ShellProfile {
            id: "cmd".to_string(),
            name: "cmd".to_string(),
            program: "cmd.exe".to_string(),
            args: vec!["/D".to_string(), "/Q".to_string()],
            cwd: None,
        };
        #[cfg(not(windows))]
        let shell = ShellProfile {
            id: "sh".to_string(),
            name: "sh".to_string(),
            program: "/bin/sh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let session = LocalPtySession::spawn(&shell, PtySize { cols: 80, rows: 24 }, on_event)
            .expect("spawn interactive shell");

        session
            .resize(PtySize {
                cols: 100,
                rows: 30,
            })
            .expect("resize should succeed");
        session
            .write(b"echo termc_write_ok\r\n")
            .expect("write should succeed");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected: Vec<u8> = Vec::new();
        let mut answered_dsr = false;
        while Instant::now() < deadline {
            let mut progressed = false;
            while let Some(ev) = session.try_recv() {
                if let SessionEvent::Output(bytes) = ev {
                    collected.extend_from_slice(&bytes);
                    progressed = true;
                    if !answered_dsr && collected.windows(4).any(|w| w == b"\x1b[6n") {
                        answered_dsr = true;
                        let _ = session.write(b"\x1b[1;1R");
                    }
                }
            }
            if collected.windows(14).any(|w| w == b"termc_write_ok") {
                break;
            }
            if !progressed {
                thread::sleep(Duration::from_millis(20));
            }
        }
        assert!(
            collected.windows(14).any(|w| w == b"termc_write_ok"),
            "expected echoed command output, got: {:?}",
            String::from_utf8_lossy(&collected)
        );

        session.close();
        assert!(!session.is_alive());
    }
}
