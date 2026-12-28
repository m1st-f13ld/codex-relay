//! The account browser uses one snapshot for both tabs. No email addresses in
//! the default limits view, the cache, or the non-interactive output.
use super::{Key, Screen, clean, clip};
use crate::{
    App,
    activity::{self, Availability},
    probe::{self, Row, State, Window},
    runtime::{self, now},
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Local};
use std::{
    collections::HashSet,
    io::{self, IsTerminal, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

mod panel;
mod subscriptions;
use panel::{DIM, GREEN, Palette, RED, SILVER, TEXT, YELLOW};
use subscriptions::{Subscriptions, Term};

const RETRY_DELAYS: [u64; 4] = [2, 5, 10, 20];

// Only the renderer sees old percentages. Neither occupancy nor the launch
// cache can use these values to mark a failed check as ready.
#[derive(Default)]
struct Refresh {
    previous: Option<probe::Cache>,
    remaining: usize,
    stalled: usize,
    running: bool,
    next: Option<Instant>,
}
impl Refresh {
    fn pending(&self) -> bool {
        self.running || self.next.is_some()
    }
    fn finish(&mut self, rows: &[Row]) {
        self.running = false;
        let remaining = rows.iter().filter(|r| r.status.retry()).count();
        // A flaky link may still deliver a few answers per pass. Only
        // consecutive passes without progress consume the retry budget.
        self.stalled = if remaining > 0 && remaining == self.remaining {
            self.stalled + 1
        } else {
            0
        };
        self.remaining = remaining;
        self.next = RETRY_DELAYS
            .get(self.stalled)
            .filter(|_| remaining > 0)
            .map(|&delay| Instant::now() + Duration::from_secs(delay));
    }
    fn message(&self) -> String {
        if let Some(next) = self.next {
            let seconds = next
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil() as u64;
            format!("Retrying in {seconds}s")
        } else {
            "Retrying…".into()
        }
    }
    fn previous(&self, index: usize, row: &Row, ts: f64) -> Option<(&Row, String)> {
        let cache = self.previous.as_ref()?;
        let old = cache.results.get(index)?;
        if !(row.status == State::Checking || row.status.retry())
            || row.primary.is_some()
            || row.secondary.is_some()
            || !(0.0..=probe::CACHE_SECONDS).contains(&(ts - cache.ts))
            || old.profile != row.profile
            || !(old.verified() || old.status.limited())
            || old.primary.is_none() && old.secondary.is_none()
            || [old.primary, old.secondary]
                .into_iter()
                .flatten()
                .any(|w| w.reset().is_some_and(|reset| reset <= ts))
        {
            return None;
        }
        let checked = DateTime::from_timestamp(cache.ts as i64, 0)?.with_timezone(&Local);
        Some((old, checked.format("%H:%M:%S").to_string()))
    }
}

pub fn duration(delta: f64) -> String {
    if delta <= 0. {
        return "now".into();
    }
    let mins = (delta / 60.).ceil() as u64;
    let hours = mins / 60;
    if hours == 0 {
        return format!("{mins}m");
    }
    let (major, a, minor, b) = if hours >= 24 {
        (hours / 24, "d", hours % 24, "h")
    } else {
        (hours, "h", mins % 60, "m")
    };
    if minor == 0 {
        format!("{major}{a}")
    } else if hours < 24 {
        format!("{major}h {minor:02}m")
    } else {
        format!("{major}{a} {minor}{b}")
    }
}

#[derive(Default)]
struct Period {
    left: String,
    relative: String,
    local: String,
    tint: u32,
}
impl Period {
    fn previous(window: Option<Window>) -> Self {
        Self {
            left: window.map_or_else(
                || "-".into(),
                |w| format!("~{}%", 100 - w.used_percent as u8),
            ),
            tint: DIM,
            ..Self::default()
        }
    }
    fn new(window: Option<Window>, week: bool, ts: f64) -> Self {
        let mut p = Self {
            left: "-".into(),
            tint: DIM,
            ..Self::default()
        };
        let Some(w) = window else { return p };
        let left = 100 - w.used_percent as u8;
        p.left = format!("{left}%");
        p.tint = match left {
            0 => RED,
            1..=24 => YELLOW,
            _ => GREEN,
        };
        let Some(at) = w.reset() else { return p };
        let span = w
            .window_duration_mins
            .filter(|v| *v > 0.)
            .unwrap_or(if week { 10080. } else { 300. });
        // An unused window can report a reset time that keeps moving with the clock.
        if left == 100 && at - ts >= (span - if week { 10. } else { 2. }) * 60. {
            return p;
        }
        if let Some(dt) = DateTime::from_timestamp(at as i64, 0) {
            p.local = dt.with_timezone(&Local).format("%d %b %H:%M").to_string();
            p.relative = duration(at - ts);
        }
        p
    }
    fn reset(&self, dates: bool) -> &str {
        if dates { &self.local } else { &self.relative }
    }
}

#[derive(Default)]
struct Cursor {
    index: usize,
    accounts: bool,
    dates: bool,
    detail: bool,
    days: bool,
    bars: bool,
}
impl Cursor {
    fn handle(&mut self, key: Key, n: usize) {
        match key {
            Key::Tab | Key::Right | Key::Left => {
                self.accounts = !self.accounts;
                self.detail = false;
            }
            Key::Char('w') => {
                if self.accounts {
                    self.days = !self.days;
                } else {
                    self.dates = !self.dates;
                }
            }
            Key::Char('b') if !self.accounts && !self.dates => self.bars = !self.bars,
            Key::Enter | Key::Esc => self.detail = !self.detail,
            Key::Down | Key::Char('j') => self.index = (self.index + 1) % n,
            Key::Up | Key::Char('k') => self.index = (self.index + n - 1) % n,
            Key::Home => self.index = 0,
            Key::End => self.index = n - 1,
            _ => {}
        }
    }
}

struct Account {
    id: String,
    status: &'static str,
    tint: u32,
    project: String,
    plan: String,
    email: String,
    paid: Option<Term>,
    short: Period,
    week: Period,
    note: String,
}
impl Account {
    fn new(row: &Row, live: &Availability, ts: f64, retrying: bool) -> Self {
        let name = row.name();
        let busy = live.busy.get(name);
        let (status, tint) = if busy.is_some() {
            ("BUSY", YELLOW)
        } else if live.ready.iter().any(|r| r == name) {
            ("READY", GREEN)
        } else if live.reserved.contains(name) {
            ("RESERVED", SILVER)
        } else {
            match row.status {
                State::Checking => ("CHECKING", DIM),
                State::HourLimit => ("5H LIMIT", RED),
                State::WeekLimit => ("WEEK LIMIT", RED),
                State::Limit => ("LIMIT", RED),
                State::Login => ("SIGN IN", RED),
                State::Api => ("API KEY", DIM),
                _ if retrying && row.status.retry() => ("RETRYING", SILVER),
                State::Network => ("NETWORK", YELLOW),
                State::Timeout => ("TIMEOUT", YELLOW),
                _ => ("UNVERIFIED", DIM),
            }
        };
        let note = match row.status {
            State::Login => format!("Sign in with codex-relay account login {name}"),
            State::Api => "API key profile. Subscription limits do not apply.".into(),
            State::Checking => "Checking limits…".into(),
            _ if retrying && row.status.retry() => "Checking limits again automatically.".into(),
            State::Network => "Connection interrupted. Press r to retry.".into(),
            State::Timeout => "The limit check timed out. Press r to retry.".into(),
            State::Error => "Could not fetch rate limits. Press r to retry.".into(),
            State::Unknown => "Limits could not be verified. Press r to retry.".into(),
            State::HourLimit => "5-hour limit reached.".into(),
            State::WeekLimit => "Weekly limit reached.".into(),
            State::Limit => "Usage limit reached.".into(),
            _ => String::new(),
        };
        let field = |s: &str| if s.is_empty() { "-".into() } else { clean(s) };
        Self {
            id: format!("{}{name}", if live.current == name { "*" } else { "" }),
            status,
            tint,
            project: busy.map(|s| clean(s)).unwrap_or_default(),
            plan: field(&row.plan),
            email: field(&row.email),
            paid: None,
            short: Period::new(row.primary, false, ts),
            week: Period::new(row.secondary, true, ts),
            note,
        }
    }
    fn details(&self, width: usize, ink: Palette, accounts: bool) -> Vec<String> {
        let mut lines = vec![];
        let indent = width.saturating_sub(8).clamp(1, 11);
        let mut field = |label: &str, value: &str| {
            let mut value = value;
            let mut prefix = format!("{:<indent$}", clip(label, indent - 1));
            while !value.is_empty() {
                let mut end = 0;
                for (i, c) in value.char_indices() {
                    let next = i + c.len_utf8();
                    if value[..next].width() + indent > width {
                        break;
                    }
                    end = next;
                }
                if end == 0 {
                    break;
                }
                let (part, rest) = value.split_at(end);
                let tint = if label == "Status" { self.tint } else { TEXT };
                lines.push(ink.paint(&prefix, DIM, false) + &ink.paint(part, tint, false));
                prefix = " ".repeat(indent);
                value = rest;
            }
        };
        field("Status", self.status);
        if !accounts {
            field("Project", &self.project);
        }
        field("Plan", &self.plan);
        field("Email", &self.email);
        if let Some(paid) = &self.paid {
            field("Paid until", &format!("{}  ({})", paid.date, paid.left));
        } else if accounts {
            field("Paid until", "—");
        }
        for (label, period) in [("5h left", &self.short), ("Week left", &self.week)] {
            field(label, &period.left);
            if !period.local.is_empty() {
                field(
                    "Resets",
                    &format!("{}  ({})", period.local, period.relative),
                );
            }
        }
        field("Note", &self.note);
        lines
    }
}

struct View {
    rows: Vec<Account>,
    summary: String,
    counts: Vec<(String, u32)>,
    notice: String,
    previous: Option<String>,
    pending: bool,
    unresolved: bool,
    ink: Palette,
}
impl View {
    fn new(rows: &[Row], live: &Availability, ts: f64, ink: Palette, refresh: &Refresh) -> Self {
        let mut previous = None;
        let accounts: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut account = Account::new(r, live, ts, refresh.pending());
                if let Some((old, time)) = refresh.previous(i, r, ts) {
                    account.short = Period::previous(old.primary);
                    account.week = Period::previous(old.secondary);
                    account.note.push_str(&format!(" ~ last known at {time}."));
                    previous = Some(time);
                }
                account
            })
            .collect();
        let errors: Vec<_> = rows
            .iter()
            .filter(|r| r.status.retry())
            .map(Row::name)
            .collect();
        let pending = rows.iter().filter(|r| r.status == State::Checking).count();
        let checking = pending > 0 || (refresh.pending() && !errors.is_empty());
        let summary = if pending > 0 {
            format!(
                "Checking accounts…  {}/{}",
                rows.len() - pending - errors.len(),
                rows.len()
            )
        } else if let Some(name) = live.ready.first() {
            format!("Next → {name}")
        } else if checking {
            "Checking accounts…".into()
        } else {
            "No ready accounts".into()
        };
        let mut counts = Vec::new();
        if !live.current.is_empty() {
            counts.push(("* current".into(), DIM));
        }
        for (tag, label, tint) in [
            ("READY", "ready", GREEN),
            ("BUSY", "busy", YELLOW),
            ("LIMIT", "limited", RED),
            ("RESERVED", "reserved", SILVER),
            ("RETRYING", "retrying", SILVER),
        ] {
            let n = accounts.iter().filter(|r| r.status.ends_with(tag)).count();
            if n != 0 {
                counts.push((format!("{n} {label}"), tint));
            }
        }
        let notice = if errors.is_empty() || pending > 0 {
            String::new()
        } else if refresh.pending() {
            refresh.message()
        } else {
            format!(
                "Limits not confirmed  ·  r to retry  ·  {}",
                errors.join(", ")
            )
        };
        Self {
            rows: accounts,
            summary,
            counts,
            notice,
            previous,
            pending: checking,
            unresolved: !errors.is_empty(),
            ink,
        }
    }
}

fn live(app: &App, rows: &[Row], external: &activity::Busy) -> Availability {
    let entries = activity::entries(&app.locks, false);
    let catalog: Vec<_> = rows.iter().map(|r| r.profile.clone()).collect();
    let mut occupancy = activity::occupancy(app, &catalog, &entries, external);
    let _ = crate::bindings::protect(app, &mut occupancy.0, None);
    activity::available(
        rows,
        occupancy,
        &activity::ahead(&entries, f64::INFINITY),
        &HashSet::new(),
        activity::Preference::default(),
    )
}

// A background thread owns all slow work (including lsof). Only the main
// thread reads keys and paints the screen, even if a probe is stuck.
fn browse(app: &App) -> Result<()> {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let (request, refresh) = mpsc::sync_channel(1);
    let mut screen = Screen::new()?;
    thread::scope(|scope| -> Result<()> {
        let stop = &cancel;
        let worker = scope.spawn(move || -> Result<()> {
            let mut reload = true;
            let mut rows = vec![];
            let mut inventory = None;
            let mut checks = Refresh::default();
            let mut checked = Instant::now();
            let mut external = activity::Busy::new();
            let mut expires = checked;
            let mut subscriptions = Subscriptions::default();
            let ink = Palette::detect();
            while !probe::cancelled(stop) {
                let catalog = app.catalog()?;
                ensure!(!catalog.is_empty(), "No profiles found.");
                let stamp = probe::Inventory::get(app, &catalog);
                reload |= inventory.as_ref() != Some(&stamp);
                if reload || expires <= Instant::now() {
                    subscriptions = Subscriptions::read();
                    external = activity::outside(app, &catalog, false)?;
                    expires = Instant::now() + Duration::from_secs(5);
                }
                let send = |data: &[Row], checks: &Refresh, when: Instant| {
                    let mut view = View::new(data, &live(app, data, &external), now(), ink, checks);
                    let today = Local::now().date_naive();
                    for (row, account) in data.iter().zip(&mut view.rows) {
                        account.paid = subscriptions.lookup(&row.email, today);
                    }
                    let _ = tx.send((view, when));
                };
                if reload || checks.next.is_some_and(|at| at <= Instant::now()) {
                    let (pass, indices): (_, Vec<_>) = if reload {
                        checks = Refresh {
                            previous: probe::hints(app, &catalog, &stamp),
                            ..Refresh::default()
                        };
                        rows = catalog
                            .iter()
                            .cloned()
                            .map(|p| Row::new(p, State::Checking))
                            .collect();
                        (probe::Pass::List, (0..rows.len()).collect())
                    } else {
                        checks.next = None;
                        let failed = rows
                            .iter()
                            .enumerate()
                            .filter_map(|(i, r)| r.status.retry().then_some(i))
                            .collect();
                        (probe::Pass::Retry, failed)
                    };
                    checks.running = true;
                    send(&rows, &checks, checked);
                    probe::refresh(&app.binary, &mut rows, &indices, pass, stop, |chunk| {
                        send(chunk, &checks, checked)
                    });
                    if probe::cancelled(stop) {
                        break;
                    }
                    checks.finish(&rows);
                    // Keep completed checks even if the user quits during backoff.
                    // A late retry must not renew the age of earlier results.
                    if reload {
                        checked = Instant::now();
                    }
                    let _ = probe::cache(app, &stamp, &rows, checked);
                    inventory = Some(stamp);
                }
                if probe::cancelled(stop) {
                    break;
                }
                send(&rows, &checks, checked);
                let delay = checks.next.map_or(Duration::from_secs(1), |at| {
                    at.saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(1))
                });
                reload = match refresh.recv_timeout(delay) {
                    Ok(false) => {
                        if checks.remaining > 0 {
                            checks.stalled = 0;
                            checks.remaining = 0;
                            checks.next = Some(Instant::now());
                        }
                        false
                    }
                    Ok(true) => true,
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(_) => break,
                };
            }
            Ok(())
        });
        let handle = (|| -> Result<()> {
            let mut cursor = Cursor::default();
            let mut view: Option<(View, Instant)> = None;
            let mut wave = panel::Wave::default();
            let mut last_size = None;
            let mut dirty = true;
            let color = super::color();
            loop {
                runtime::check()?;
                while let Ok((new, checked)) = rx.try_recv() {
                    if let Some((old, _)) = &view {
                        let selected = old.rows[cursor.index].id.trim_start_matches('*');
                        cursor.index = new
                            .rows
                            .iter()
                            .position(|r| r.id.trim_start_matches('*') == selected)
                            .unwrap_or(0);
                    }
                    dirty = true;
                    wave.update(&new);
                    view = Some((new, checked));
                }
                if worker.is_finished() {
                    break;
                }
                let (w, h) = super::size();
                let w = w.saturating_sub(1);
                let animate = !cursor.detail && wave.active();
                if dirty || animate || last_size != Some((w, h)) {
                    let lines = view.as_ref().map_or_else(
                        || vec![clip("Checking accounts…", w)],
                        |(v, checked)| v.frame(w, h, &cursor, checked.elapsed().as_secs(), &wave),
                    );
                    last_size = Some((w, h));
                    screen.update(&lines, if color { last_size } else { None })?;
                    dirty = false;
                }
                let Some(key) = super::read_key(if animate { 33 } else { 80 })? else {
                    continue;
                };
                dirty = true;
                match key {
                    Key::Char('q' | 'Q') | Key::Cancel => break,
                    Key::Esc if !cursor.detail => break,
                    Key::Char(c @ ('r' | 'R')) => {
                        // A queued retry must not restart a successful scan.
                        let all = c == 'R' || view.as_ref().is_none_or(|(v, _)| !v.unresolved);
                        let _ = request.try_send(all);
                    }
                    _ => {
                        if let Some((v, _)) = &view {
                            cursor.handle(key, v.rows.len());
                        }
                    }
                }
            }
            Ok(())
        })();
        cancel.store(true, Ordering::Relaxed);
        drop(request);
        drop(screen);
        let result = worker.join().expect("account browser worker panicked");
        handle.and(result)
    })
}
pub fn show(app: &App) -> Result<i32> {
    if super::interactive() {
        browse(app)?;
    } else {
        let catalog = app.catalog()?;
        let rows = probe::collect(
            app,
            &catalog,
            &HashSet::new(),
            false,
            &AtomicBool::new(false),
        );
        runtime::check()?;
        let external = activity::outside(app, &catalog, false)?;
        let view = View::new(
            &rows,
            &live(app, &rows, &external),
            now(),
            Palette::Plain,
            &Refresh::default(),
        );
        let width = if io::stdout().is_terminal() {
            super::size().0.saturating_sub(1)
        } else {
            512
        };
        writeln!(io::stdout(), "{}", view.plain(width).join("\n"))?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::sample;
    #[test]
    fn old_percentages_disappear_on_expiry_reset_or_sign_out() {
        let old = sample("1", 20., 32.);
        let mut row = Row::new(old.profile.clone(), State::Network);
        let mut checks = Refresh {
            previous: Some(
                serde_json::from_value(serde_json::json!({
                    "ts": 100., "generation": 1, "inventory": [], "results": [old]
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        assert!(checks.previous(0, &row, 101.).is_some());
        assert!(checks.previous(0, &row, 221.).is_none());
        row.status = State::Login;
        assert!(checks.previous(0, &row, 101.).is_none());
        row.status = State::Checking;
        checks.previous.as_mut().unwrap().results[0]
            .primary
            .as_mut()
            .unwrap()
            .resets_at = Some(105.);
        assert!(checks.previous(0, &row, 105.).is_none());
    }
    #[test]
    fn retries_are_bounded_and_exhaustion_is_not_an_account_limit() {
        let mut checks = Refresh::default();
        let mut row = sample("1", 0., 0.);
        row.status = State::Network;
        row.primary = None;
        row.secondary = None;
        let rows = [row];
        for seconds in [2, 5, 10, 20] {
            let before = Instant::now();
            checks.finish(&rows);
            let at = checks.next.unwrap();
            assert!(at >= before + Duration::from_secs(seconds));
            assert!(at <= Instant::now() + Duration::from_secs(seconds));
            let view = View::new(&rows, &Availability::default(), 0., Palette::Rgb, &checks);
            assert!(view.pending);
            assert_eq!(view.rows[0].status, "RETRYING");
        }
        checks.finish(&rows);
        assert!(!checks.pending());
        let view = View::new(&rows, &Availability::default(), 0., Palette::Rgb, &checks);
        assert_eq!(view.rows[0].status, "NETWORK");
        assert_ne!(view.rows[0].tint, RED);
        assert!(view.notice.contains("r to retry"));
    }
    #[test]
    fn progress_on_the_last_retry_earns_more_time_for_the_remaining_profiles() {
        let mut rows = [sample("1", 0., 0.), sample("2", 0., 0.)];
        for row in &mut rows {
            row.status = State::Network;
        }
        let mut checks = Refresh::default();
        for _ in 0..4 {
            checks.finish(&rows);
        }
        assert_eq!(checks.stalled, 3);
        rows[0].status = State::Ok;
        checks.finish(&rows);
        assert!(checks.pending());
        assert_eq!(checks.stalled, 0);
        rows[1].status = State::WeekLimit;
        checks.finish(&rows);
        assert!(!checks.pending());
    }
    #[test]
    fn relative_times() {
        assert_eq!(duration(7300.), "2h 02m");
        assert_eq!(duration(0.), "now");
        assert_eq!(duration(255600.), "2d 23h");
        let w = Window {
            resets_at: Some(18000.),
            ..Window::default()
        };
        assert!(Period::new(Some(w), false, 0.).local.is_empty());
    }
    #[test]
    fn values_start_under_their_headers_with_bounded_gaps() {
        let mut data = vec![sample("1", 0., 0.), sample("2", 84., 13.)];
        data[1].primary.as_mut().unwrap().resets_at = Some(11280.);
        data[1].secondary.as_mut().unwrap().resets_at = Some(176400.);
        let mut live = Availability::default();
        live.busy.insert("2".into(), "web".into());
        let view = View::new(&data, &live, 0., Palette::Plain, &Refresh::default());
        for width in [60, 79, 98, 220] {
            for bars in [false, true] {
                let cursor = Cursor {
                    bars,
                    ..Cursor::default()
                };
                let lines = view.frame(width, 21, &cursor, 0, &panel::Wave::default());
                let header = lines.iter().find(|s| s.contains("PROJECT")).unwrap();
                let row = lines.iter().find(|s| s.contains("web")).unwrap();
                let col = |s: &str, term: &str| s[..s.find(term).unwrap()].width();
                for (label, value) in [
                    ("5H LEFT", "16%"),
                    ("RESET IN", "3h 08m"),
                    ("WEEK LEFT", "87%"),
                ] {
                    assert_eq!(col(header, label), col(row, value));
                }
                assert_eq!(header.rfind("RESET IN").unwrap(), col(row, "2d 1h"));
                let gap = col(header, "5H LEFT") - col(header, "PROJECT") - "PROJECT".len();
                assert!((1..=3).contains(&gap));
                assert_eq!(
                    gap,
                    col(header, "WEEK LEFT") - col(header, "RESET IN") - "RESET IN".len()
                );
                assert_eq!(bars && width >= 66, row.contains('━'));
            }
        }
    }

    #[test]
    fn tabs_and_small_panes() {
        let mut data: Vec<_> = (1..=10).map(|i| sample(&i.to_string(), 0., 50.)).collect();
        data[0].profile.name = "a-long-profile".repeat(5);
        data[1].email = "long".repeat(40);
        data[3].status = State::Error;
        data[9].primary.as_mut().unwrap().resets_at = Some(6900.);
        let mut live = Availability {
            ready: vec!["5".into()],
            ..Default::default()
        };
        live.busy.insert("4".into(), "東京".into());
        let view = View::new(&data, &live, 0., Palette::Plain, &Refresh::default());
        let out = view.plain(95).join("\n");
        assert!(!out.contains("example.org"));
        assert!(out.contains("1h 55m") && out.contains("BUSY") && out.contains("READY"));
        assert!(view.notice.contains("r to retry  ·  4"));
        for w in 1..130 {
            for mode in 0..6 {
                let c = Cursor {
                    index: 9,
                    accounts: mode == 1 || mode == 5,
                    detail: mode == 2,
                    dates: mode == 3,
                    bars: mode == 4,
                    days: mode == 5,
                };
                for h in [1, 4, 7, 12, 24] {
                    let lines = view.frame(w, h, &c, 2, &panel::Wave::default());
                    assert!(
                        lines.len() <= h && lines.iter().all(|s| s.width() <= w),
                        "{w} {lines:?}"
                    );
                    if w >= 32 && h >= 7 && !c.detail {
                        assert!(lines.iter().any(|s| s.trim_start().starts_with('>')));
                    }
                }
            }
        }
    }
}
