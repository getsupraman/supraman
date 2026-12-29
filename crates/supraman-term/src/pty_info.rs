// Vendored from Zed crates/terminal/src/pty_info.rs @ 03efd49220ba06703d04f9c4732fdf814f9c523c
// (GPL-3.0-or-later).

use gpui::{Context, Task};
use parking_lot::{Mutex, RwLock};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(target_os = "windows")]
use windows::Win32::{Foundation::HANDLE, System::Threading::GetProcessId};

#[cfg(windows)]
use supraman_core::platform::process;
use sysinfo::Pid;
#[cfg(unix)]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::{Event, Terminal};

/// The shortest gap between two refreshes while output streams.
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub(crate) struct ProcessIdGetter {
    handle: i32,
    fallback_pid: u32,
}

impl ProcessIdGetter {
    pub fn new(handle: i32, fallback_pid: u32) -> ProcessIdGetter {
        ProcessIdGetter {
            handle,
            fallback_pid,
        }
    }

    pub(crate) fn fallback_pid(&self) -> Pid {
        Pid::from_u32(self.fallback_pid)
    }
}

#[cfg(unix)]
impl ProcessIdGetter {
    fn pid(&self) -> Option<Pid> {
        // Negative is an error, zero is no foreground group yet; a zero pid would kill the current process.
        let pid = unsafe { libc::tcgetpgrp(self.handle) };
        if pid > 0 {
            return Some(Pid::from_u32(pid as u32));
        }

        if self.fallback_pid > 0 {
            return Some(Pid::from_u32(self.fallback_pid));
        }

        None
    }
}

#[cfg(windows)]
impl ProcessIdGetter {
    fn pid(&self) -> Option<Pid> {
        let pid = unsafe { GetProcessId(HANDLE(self.handle as _)) };
        // the GetProcessId may fail and returns zero, which will lead to a stack overflow issue
        if pid == 0 {
            if self.fallback_pid == 0 {
                return None;
            }
            return Some(Pid::from_u32(self.fallback_pid));
        }
        Some(Pid::from_u32(pid))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProcessInfo {
    pub(crate) name: String,
    pub(crate) cwd: PathBuf,
}

/// The PTY's child and foreground process, as sysinfo reads them.
#[cfg(unix)]
struct Processes {
    system: Mutex<System>,
    refresh_kind: ProcessRefreshKind,
    last_foreground_pid: Mutex<Option<Pid>>,
}

#[cfg(unix)]
impl Processes {
    fn new(child: Pid) -> Self {
        // Tasks would keep a `Process` per thread, each pinning an open `/proc/<pid>/task/<tid>/stat` on Linux.
        let refresh_kind = ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_exe(UpdateKind::Always)
            .without_tasks();
        // Only the child, not every process as `new_with_specifics` would; `kill` needs it before the first refresh.
        let mut system = System::new();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[child]), true, refresh_kind);
        Self {
            system: Mutex::new(system),
            refresh_kind,
            last_foreground_pid: Mutex::new(None),
        }
    }

    fn read(&self, pid: Pid, child: Pid) -> Option<ProcessInfo> {
        let mut system = self.system.lock();
        // sysinfo never evicts absent pids, so the `System` is rebuilt when the foreground process changes.
        if self.last_foreground_pid.lock().replace(pid) != Some(pid) {
            *system = System::new();
        }
        let pids = [pid, child];
        let pids = if pid == child { &pids[..1] } else { &pids[..] };
        system.refresh_processes_specifics(ProcessesToUpdate::Some(pids), true, self.refresh_kind);
        let process = system.process(pid)?;
        Some(ProcessInfo {
            name: process.name().to_str()?.to_owned(),
            cwd: process.cwd().map_or(PathBuf::new(), |p| p.to_owned()),
        })
    }

    fn kill(&self, child: Pid) -> bool {
        self.system
            .lock()
            .process(child)
            .is_some_and(|process| process.kill())
    }
}

/// The PTY's child, each read a query of that one process: sysinfo snapshots every process on Windows.
#[cfg(windows)]
struct Processes {
    child_started: Option<u64>,
}

#[cfg(windows)]
impl Processes {
    fn new(child: Pid) -> Self {
        Self {
            child_started: process::started(child.as_u32()),
        }
    }

    fn read(&self, pid: Pid, _child: Pid) -> Option<ProcessInfo> {
        let image = process::image(pid.as_u32())?;
        Some(ProcessInfo {
            name: image.exe,
            cwd: image.cwd.unwrap_or_default(),
        })
    }

    fn kill(&self, child: Pid) -> bool {
        self.child_started
            .is_some_and(|started| process::terminate_started(child.as_u32(), started))
    }
}

pub(crate) struct PtyProcessInfo {
    processes: Processes,
    pid_getter: ProcessIdGetter,
    pub(crate) current: RwLock<Option<ProcessInfo>>,
    task: Mutex<Option<Task<()>>>,
    refreshed_at: Mutex<Option<Instant>>,
}

impl PtyProcessInfo {
    pub fn new(pid_getter: ProcessIdGetter) -> PtyProcessInfo {
        PtyProcessInfo {
            processes: Processes::new(pid_getter.fallback_pid()),
            pid_getter,
            current: RwLock::new(None),
            task: Mutex::new(None),
            refreshed_at: Mutex::new(None),
        }
    }

    pub(crate) fn kill_child_process(&self) -> bool {
        self.processes.kill(self.pid_getter.fallback_pid())
    }

    #[cfg(unix)]
    pub(crate) fn terminate_child_process(&self) -> bool {
        let pid = self.pid_getter.fallback_pid();
        unsafe { libc::killpg(pid.as_u32() as i32, libc::SIGTERM) == 0 }
    }

    #[cfg(not(unix))]
    pub(crate) fn terminate_child_process(&self) -> bool {
        false
    }

    fn load(&self) -> Option<ProcessInfo> {
        let info = self
            .processes
            .read(self.pid_getter.pid()?, self.pid_getter.fallback_pid())?;
        *self.current.write() = Some(info.clone());
        Some(info)
    }

    /// The next refresh runs without waiting out [`REFRESH_INTERVAL`].
    pub(crate) fn refresh_soon(&self) {
        self.refreshed_at.lock().take();
    }

    /// Updates the cached process info, emitting a [`Event::TitleChanged`] event if it has changed;
    /// at most once per [`REFRESH_INTERVAL`], the last call's refresh deferred to its end.
    pub(crate) fn emit_title_changed_if_changed(self: &Arc<Self>, cx: &mut Context<'_, Terminal>) {
        if self.task.lock().is_some() {
            return;
        }
        let wait = self.refreshed_at.lock().map_or(Duration::ZERO, |at| {
            REFRESH_INTERVAL.saturating_sub(at.elapsed())
        });
        let this = self.clone();
        let executor = cx.background_executor().clone();
        let change_task = cx.background_executor().spawn(async move {
            if !wait.is_zero() {
                executor.timer(wait).await;
            }
            *this.refreshed_at.lock() = Some(Instant::now());
            let previous = this.current.read().clone();
            let current = this.load();
            let has_changed = match (previous.as_ref(), current.as_ref()) {
                (None, None) => false,
                (Some(prev), Some(now)) => prev.cwd != now.cwd || prev.name != now.name,
                _ => true,
            };
            if has_changed {
                *this.current.write() = current.clone();
            }
            let changed_cwd = match (previous.as_ref(), current.as_ref()) {
                (Some(prev), Some(now)) if prev.cwd != now.cwd => Some(now.cwd.clone()),
                (None, Some(now)) => Some(now.cwd.clone()),
                _ => None,
            };
            (has_changed, changed_cwd)
        });
        let this = Arc::downgrade(self);
        *self.task.lock() = Some(cx.spawn(async move |term, cx| {
            let (has_changed, new_cwd) = change_task.await;
            if has_changed {
                term.update(cx, |terminal, cx| {
                    if let Some(cwd) = new_cwd {
                        terminal.record_cwd_change(cwd);
                    }
                    cx.emit(Event::TitleChanged);
                })
                .ok();
            }
            if let Some(this) = this.upgrade() {
                this.task.lock().take();
            }
        }));
    }

    pub fn pid(&self) -> Option<Pid> {
        self.pid_getter.pid()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;
    use std::process::{Child, Stdio};
    use supraman_core::testing::{eventually, polled};

    /// A `cmd` in this crate's folder that takes commands on its stdin.
    struct Shell(Child);

    impl Shell {
        fn start() -> (Self, PtyProcessInfo) {
            let child = supraman_core::process::command("cmd")
                .arg("/k")
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .expect("cmd");
            let getter = ProcessIdGetter::new(child.as_raw_handle() as i32, child.id());
            (Self(child), PtyProcessInfo::new(getter))
        }
    }

    impl Drop for Shell {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn reads(info: &PtyProcessInfo, folder: &Path) {
        eventually(
            Duration::from_secs(10),
            &format!("cmd in {}", folder.display()),
            polled(Duration::from_millis(5)),
            || {
                info.load()
                    .filter(|now| now.name.eq_ignore_ascii_case("cmd.exe") && now.cwd == folder)
            },
        );
    }

    #[test]
    fn a_refresh_reads_the_shells_name_and_follows_its_folder_until_it_exits() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (mut shell, info) = Shell::start();
        reads(&info, folder);
        writeln!(shell.0.stdin.as_mut().expect("stdin"), "cd src").expect("cd");
        reads(&info, &folder.join("src"));

        assert!(info.kill_child_process());
        shell.0.wait().expect("cmd ends");
        assert!(info.load().is_none(), "exited, its handle still held");
        assert!(!info.kill_child_process(), "nothing left to kill");
    }

    /// Timed against one snapshot, so a snapshot any library takes under a refresh fails it.
    #[test]
    fn a_refresh_takes_no_snapshot_of_every_process() {
        let (_shell, info) = Shell::start();
        let fastest = |run: &dyn Fn() -> bool| {
            (0..10)
                .map(|_| {
                    let start = Instant::now();
                    assert!(run());
                    start.elapsed()
                })
                .min()
                .expect("10 runs")
        };
        let snapshot = fastest(&|| !process::snapshot().is_empty());
        let refresh = fastest(&|| info.load().is_some());
        println!("refresh {refresh:?}, snapshot {snapshot:?}");
        assert!(refresh * 4 < snapshot, "refresh {refresh:?}, snapshot {snapshot:?}");
    }
}
