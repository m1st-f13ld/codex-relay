//! One watcher per Mac user. Leave brightness, dimming and screen locking to
//! macOS. Ask for display sleep once if the lid closed over an awake panel.
use super::{AUTO, Battery, CAFF, LID, MANUAL, MONITOR, battery, deferred, mac, state};
use crate::runtime;
use anyhow::Result;
use std::{
    fs::File,
    path::Path,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
enum Display {
    #[default]
    Open,
    Closed,
    SentSleep,
    Opening(Instant),
}

#[derive(Debug, PartialEq)]
enum Action {
    SleepDisplay,
    WakeDisplay,
}

impl Display {
    fn needs_panel(&self, closed: bool) -> bool {
        matches!(
            (self, closed),
            (Self::Closed, true) | (Self::SentSleep | Self::Opening(_), false)
        )
    }
    fn update(&mut self, now: Instant, closed: bool, asleep: Option<bool>) -> Option<Action> {
        use Display::*;
        match (&*self, closed, asleep) {
            // The first sample lets macOS handle the lid switch. Recheck the
            // panel and the external display list before sending anything.
            (Open | Opening(_), true, _) => *self = Closed,
            (Closed, true, Some(false)) => {
                *self = SentSleep;
                return Some(Action::SleepDisplay);
            }
            (SentSleep, false, Some(true)) => *self = Opening(now),
            (Opening(at), false, Some(true)) => {
                if now.duration_since(*at) >= Duration::from_millis(600) {
                    *self = Open;
                    return Some(Action::WakeDisplay);
                }
            }
            (_, false, _) => *self = Open,
            _ => {}
        }
        None
    }
}

fn run_pmset(arg: &str) -> bool {
    runtime::capture(
        Command::new("/usr/bin/pmset").arg(arg),
        Duration::from_secs(3),
    )
    .is_ok_and(|(code, _)| code == 0)
}

fn owned(dir: &Path) -> bool {
    dir.join(AUTO).exists() || dir.join(MANUAL).exists()
}

fn request_sleep(low: bool, closed: Option<bool>, disabled: Option<bool>) -> bool {
    low && closed == Some(true) && disabled == Some(false)
}

// The watcher cannot call the normal restore path (it would wait for itself).
// Never block on a closing client that may already have asked us to exit.
fn retire(
    dir: &Path,
    low: impl Fn() -> bool,
    restore: impl FnOnce(i32) -> bool,
    on_reserve: impl FnOnce(),
) -> bool {
    if !owned(dir) || (!low() && !super::ready_to_restore(dir)) {
        return false;
    }
    let Ok(lock) = File::open(dir.join(".power.lock")) else {
        return false;
    };
    let me = process::id() as i32;
    if lock.try_lock().is_err() || super::pid(&dir.join(LID)) != Some(me) {
        return false;
    }
    let cutoff = owned(dir) && low();
    if !cutoff && !super::ready_to_restore(dir) {
        return false;
    }
    // Release the already authorized command even with active clients at
    // reserve. A failed restore leaves ownership intact for a later retry.
    if !restore(me) {
        return false;
    }
    let _ = runtime::remove(&dir.join(MONITOR));
    let _ = runtime::remove(&dir.join(AUTO));
    let _ = runtime::remove(&dir.join(MANUAL));
    let _ = runtime::remove(&dir.join(LID));
    if cutoff {
        on_reserve();
    }
    true
}

fn check_power(dir: &Path) -> bool {
    let low = || battery().is_some_and(Battery::low);
    let restore = |me| {
        if !deferred::unlock(dir, me) && state() != Some(false) && !super::toggle(false, false) {
            return false;
        }
        let _ = super::stop_daemon(dir, CAFF); // legacy manual assertion
        true
    };
    // The lid might have opened or the charger reconnected during sudo.
    // With an open lid the normal macOS idle timer takes over.
    retire(dir, low, restore, || {
        if request_sleep(low(), mac::property(c"AppleClamshellState"), state()) {
            run_pmset("sleepnow");
        }
    })
}

pub fn run(dir: &Path) -> Result<()> {
    let file = dir.join(LID);
    let me = Some(process::id() as i32);
    for _ in 0..20 {
        if super::pid(&file) == me {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let poll = runtime::env_secs("CODEX_NOSLEEP_POLL_SEC", 0.4)
        .clamp(Duration::from_millis(100), Duration::from_secs(5));
    let grace = runtime::env_secs("CODEX_NOSLEEP_AUTOEXIT_SEC", 5.);
    let mut display = Display::default();
    let mut disabled_at = None;
    let mut next_check = Instant::now();
    while runtime::signal() == 0 && super::pid(&file) == me {
        let now = Instant::now();
        let lid = mac::property(c"AppleClamshellState");
        if now >= next_check || (lid == Some(true) && matches!(display, Display::Open)) {
            if check_power(dir) {
                return Ok(());
            }
            next_check = now + Duration::from_secs(10);
        }
        match state() {
            Some(true) => {
                disabled_at = None;
                if let Some(closed) = lid {
                    let panel = display
                        .needs_panel(closed)
                        .then(mac::panel_asleep)
                        .flatten();
                    match display.update(now, closed, panel) {
                        Some(Action::SleepDisplay) => {
                            run_pmset("displaysleepnow");
                        }
                        Some(Action::WakeDisplay) => {
                            let _ = runtime::capture(
                                Command::new("/usr/bin/caffeinate").args(["-u", "-t", "1"]),
                                Duration::from_secs(2),
                            );
                        }
                        None => {}
                    }
                }
            }
            Some(false) => {
                if disabled_at.get_or_insert(now).elapsed() >= grace {
                    break;
                }
            }
            // A transient registry read failure must not release the gate.
            None => disabled_at = None,
        }
        thread::sleep(poll);
    }
    if super::pid(&file) == me {
        let _ = runtime::remove(&dir.join(MONITOR));
        let _ = runtime::remove(&file);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    #[test]
    fn native_screen_sleep_and_external_displays_are_left_alone() {
        for panel in [Some(true), None] {
            let mut display = Display::default();
            let now = Instant::now();
            for closed in [false, true, true, true, false, false] {
                assert_eq!(display.update(now, closed, panel), None);
            }
        }
    }

    #[test]
    fn one_fallback_per_close_and_no_synthetic_wake_if_macos_wakes_the_panel() {
        let now = Instant::now();
        let mut display = Display::default();
        for _ in 0..2 {
            assert_eq!(display.update(now, true, None), None);
            assert_eq!(
                display.update(now, true, Some(false)),
                Some(Action::SleepDisplay)
            );
            assert_eq!(display.update(now, true, Some(false)), None);
            assert_eq!(display.update(now, false, Some(true)), None);
            assert_eq!(display.update(now, false, Some(false)), None);
            assert_eq!(
                display.update(now + Duration::from_secs(1), false, Some(true)),
                None
            );
        }
    }

    #[test]
    fn short_close_never_darkens_an_open_panel_and_delayed_wake_only_runs_once() {
        let mut display = Display::default();
        let now = Instant::now();
        assert_eq!(display.update(now, true, None), None);
        assert_eq!(display.update(now, false, Some(false)), None);
        assert_eq!(display.update(now, true, None), None);
        assert_eq!(
            display.update(now, true, Some(false)),
            Some(Action::SleepDisplay)
        );
        assert_eq!(display.update(now, false, Some(true)), None);
        let later = now + Duration::from_secs(1);
        assert_eq!(
            display.update(later, false, Some(true)),
            Some(Action::WakeDisplay)
        );
        assert_eq!(display.update(later, false, Some(true)), None);
    }

    #[test]
    fn demand_sleep_requires_a_confirmed_restore_closed_lid_and_low_battery() {
        for low in [true, false] {
            for lid in [Some(true), Some(false), None] {
                for disabled in [Some(true), Some(false), None] {
                    assert_eq!(
                        request_sleep(low, lid, disabled),
                        matches!((low, lid, disabled), (true, Some(true), Some(false)))
                    );
                }
            }
        }
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in [LID, MONITOR] {
            fs::write(dir.path().join(file), process::id().to_string()).unwrap();
        }
        File::create(dir.path().join(".power.lock")).unwrap();
        // The active window belongs to another process from the watcher's perspective.
        fs::write(
            dir.path().join("tab.json"),
            serde_json::json!({
                "account":"2", "pid":unsafe { libc::getppid() }, "power_active":true
            })
            .to_string(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn low_battery_releases_all_relay_modes_once_and_keeps_tabs_open() {
        for marker in [AUTO, MANUAL] {
            let temp = fixture();
            let dir = temp.path();
            fs::write(dir.join(marker), "active").unwrap();
            let requested = Cell::new(false);
            let reserve = || requested.set(true);
            assert!(!retire(dir, || false, |_| panic!(), reserve));
            let lock = runtime::mutex(dir, ".power.lock").unwrap();
            assert!(!retire(dir, || true, |_| panic!(), reserve));
            drop(lock);
            assert!(!retire(dir, || true, |_| false, reserve));
            assert!(dir.join(marker).exists() && dir.join(LID).exists());
            assert!(!requested.get());
            assert!(retire(dir, || true, |_| true, reserve));
            assert!(requested.get());
            assert!(dir.join("tab.json").exists());
            for file in [marker, LID, MONITOR] {
                assert!(!dir.join(file).exists());
            }
            assert!(!retire(dir, || true, |_| panic!(), || panic!()));
        }
    }

    #[test]
    fn reconnect_external_override_and_stale_watchers_never_force_sleep() {
        let temp = fixture();
        let dir = temp.path();
        assert!(!retire(dir, || true, |_| panic!(), || panic!()));
        fs::write(dir.join(AUTO), "auto").unwrap();
        let low = Cell::new(true);
        assert!(!retire(
            dir,
            || low.replace(false),
            |_| panic!(),
            || panic!()
        ));
        fs::remove_file(dir.join(LID)).unwrap();
        assert!(!retire(dir, || true, |_| panic!(), || panic!()));
    }

    #[test]
    fn last_client_restore_never_demands_sleep_at_normal_charge() {
        let temp = fixture();
        let dir = temp.path();
        fs::write(dir.join(AUTO), "auto").unwrap();
        fs::remove_file(dir.join("tab.json")).unwrap();
        assert!(retire(dir, || false, |_| true, || panic!()));
        assert!(!dir.join(AUTO).exists());
    }
}
