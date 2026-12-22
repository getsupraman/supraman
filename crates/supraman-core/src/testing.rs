//! Waiting in a test for something another thread or process does, with a deadline and a named failure.

use std::time::{Duration, Instant};

/// Calls `check` until it gives `Some`, `wake` between tries; panics naming `what` once `within` passes.
#[track_caller]
pub fn eventually<T>(within: Duration, what: &str, wake: impl FnMut(Duration), check: impl FnMut() -> Option<T>) -> T {
    match until(within, wake, check) {
        Some(found) => found,
        None => panic!("{what}: not within {within:?}"),
    }
}

/// Whether `done` held within `within`, for a caller that asserts after its own cleanup.
pub fn wait_until(within: Duration, wake: impl FnMut(Duration), mut done: impl FnMut() -> bool) -> bool {
    until(within, wake, || done().then_some(())).is_some()
}

/// The wake of state no event announces (a file, a pid, a fake's counter): a sleep of `every`, or of the time left.
pub fn polled(every: Duration) -> impl FnMut(Duration) {
    move |left| std::thread::sleep(every.min(left))
}

fn until<T>(within: Duration, mut wake: impl FnMut(Duration), mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + within;
    loop {
        if let Some(found) = check() {
            return Some(found);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        wake(left);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn eventually_returns_the_first_some_and_wait_until_says_whether_it_came() {
        let tries = Cell::new(0);
        let found = eventually(Duration::from_secs(5), "the third try", polled(Duration::from_millis(1)), || {
            tries.set(tries.get() + 1);
            (tries.get() == 3).then_some(tries.get())
        });
        assert_eq!(found, 3);
        let woken = Cell::new(0);
        assert!(!wait_until(Duration::from_millis(30), |left| {
            woken.set(woken.get() + 1);
            polled(Duration::from_millis(5))(left)
        }, || false));
        assert!(woken.get() >= 2, "woken between the tries: {}", woken.get());
    }

    #[test]
    #[should_panic(expected = "the never: not within")]
    fn eventually_names_what_never_came() {
        eventually::<()>(Duration::from_millis(10), "the never", polled(Duration::from_millis(1)), || None);
    }
}

/// A job that kills what is left in it when dropped and lets a child break away from it: a terminal's or launcher's
/// job a caller of [`crate::process::run`] may run in.
#[cfg(windows)]
pub struct ClosingJob(#[allow(dead_code)] crate::platform::process::Job);

/// `cmd` started inside a [`ClosingJob`] before it runs a thing, so everything it starts is born there.
#[cfg(windows)]
pub fn in_closing_job(cmd: &mut std::process::Command) -> std::io::Result<(std::process::Child, ClosingJob)> {
    use windows::Win32::System::JobObjects::{JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE};
    let child = crate::platform::process::suspended(cmd).spawn()?;
    let job = crate::platform::process::Job::adopt_with(&child, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK).ok_or_else(|| std::io::Error::other("no job"))?;
    crate::platform::process::resume(&child)?;
    Ok((child, ClosingJob(job)))
}

/// This process's console input byte by byte, unechoed: a fake that reads Ctrl+Z as a key, as `claude attach` does.
#[cfg(windows)]
pub fn raw_console_input() {
    use windows::Win32::System::Console::{CONSOLE_MODE, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode};
    // SAFETY: this process's own input handle, only its mode changed; no console leaves it as it is.
    unsafe {
        if let Ok(input) = GetStdHandle(STD_INPUT_HANDLE) {
            let _ = SetConsoleMode(input, CONSOLE_MODE(0));
        }
    }
}
