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

const DIM: u8 = 2;
const CYAN: u8 = 36;
const RED: u8 = 31;
const GREEN: u8 = 32;
const YELLOW: u8 = 33;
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

fn paint(s: &str, style: u8, color: bool) -> String {
    if color && style > 0 && !s.trim().is_empty() {
        format!("\x1b[{style}m{s}\x1b[0m")
    } else {
        s.to_owned()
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
    } else {
        format!("{major}{a} {minor}{b}")
    }
}

#[derive(Default)]
struct Period {
    left: String,
    relative: String,
    local: String,
    tint: u8,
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
            1..=25 => YELLOW,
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
}
impl Cursor {
    fn handle(&mut self, key: Key, n: usize) {
        match key {
            Key::Tab | Key::Right | Key::Left => {
                self.accounts = !self.accounts;
                self.detail = false;
            }
            Key::Char('w') => {
                self.dates = !self.dates;
                self.accounts = false;
                self.detail = false;
            }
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
    tint: u8,
    project: String,
    plan: String,
    email: String,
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
            ("RESERVED", CYAN)
        } else {
            match row.status {
                State::Checking => ("CHECKING", DIM),
                State::HourLimit => ("5H LIMIT", RED),
                State::WeekLimit => ("WEEK LIMIT", RED),
                State::Limit => ("LIMIT", RED),
                State::Login => ("SIGN IN", RED),
                State::Api => ("API KEY", DIM),
                _ if retrying && row.status.retry() => ("RETRYING", CYAN),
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
            short: Period::new(row.primary, false, ts),
            week: Period::new(row.secondary, true, ts),
            note,
        }
    }
    fn details(&self, width: usize, color: bool) -> Vec<String> {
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
                let tint = if label == "Status" { self.tint } else { 0 };
                lines.push(paint(&prefix, DIM, color) + &paint(part, tint, color));
                prefix = " ".repeat(indent);
                value = rest;
            }
        };
        field("Status", self.status);
        field("Project", &self.project);
        field("Plan", &self.plan);
        field("Email", &self.email);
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

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Id,
    Status,
    Project,
    Plan,
    Email,
    Short,
    ShortReset,
    Week,
    WeekReset,
    Back,
}
impl Col {
    fn label(self, compact: bool, dates: bool) -> &'static str {
        match self {
            Self::Id => "ID",
            Self::Status => "STATUS",
            Self::Project => "PROJECT",
            Self::Plan => "PLAN",
            Self::Email => "EMAIL",
            Self::Short => {
                if compact {
                    "5H"
                } else {
                    "5H LEFT"
                }
            }
            Self::Week => {
                if compact {
                    "WEEK"
                } else {
                    "WEEK LEFT"
                }
            }
            Self::ShortReset | Self::WeekReset => {
                if compact {
                    "RESET"
                } else if dates {
                    "RESET AT"
                } else {
                    "RESET IN"
                }
            }
            Self::Back => {
                if dates {
                    "BACK AT"
                } else {
                    "BACK IN"
                }
            }
        }
    }
    fn cell(self, a: &Account, dates: bool) -> (&str, u8) {
        match self {
            Self::Id => (&a.id, if a.id.starts_with('*') { CYAN } else { 0 }),
            Self::Status => (a.status, a.tint),
            Self::Project => (&a.project, 0),
            Self::Plan => (&a.plan, 0),
            Self::Email => (&a.email, 0),
            Self::Short => (&a.short.left, a.short.tint),
            Self::Week => (&a.week.left, a.week.tint),
            Self::ShortReset => (a.short.reset(dates), DIM),
            Self::WeekReset => (a.week.reset(dates), DIM),
            Self::Back => (
                if a.week.left == "0%" {
                    a.week.reset(dates)
                } else if a.short.left == "0%" {
                    a.short.reset(dates)
                } else {
                    ""
                },
                DIM,
            ),
        }
    }
}
struct View {
    rows: Vec<Account>,
    footer: Vec<String>,
    pending: bool,
    unresolved: bool,
    color: bool,
}
impl View {
    fn new(rows: &[Row], live: &Availability, ts: f64, color: bool, refresh: &Refresh) -> Self {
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
        let mut footer = vec![];
        if pending > 0 {
            footer.push(format!(
                "Checking accounts…  {}/{}",
                rows.len() - pending - errors.len(),
                rows.len()
            ));
        } else {
            let mut info = vec![live.ready.first().map_or_else(
                || {
                    if refresh.pending() && !errors.is_empty() {
                        "Checking accounts…".to_owned()
                    } else {
                        "No ready accounts".to_owned()
                    }
                },
                |name| format!("Next → {name}"),
            )];
            if !live.current.is_empty() {
                info.push("* current".into())
            }
            for tag in ["READY", "BUSY", "LIMIT", "RESERVED"] {
                let n = accounts.iter().filter(|r| r.status.ends_with(tag)).count();
                if n > 0 {
                    info.push(format!(
                        "{n} {}",
                        if tag == "LIMIT" {
                            "limited".into()
                        } else {
                            tag.to_lowercase()
                        }
                    ));
                }
            }
            footer.push(info.join("  ·  "));
            if !errors.is_empty() {
                let label = if refresh.pending() {
                    refresh.message()
                } else {
                    "Limits not confirmed  ·  r to retry".into()
                };
                footer.push(format!("{label}  ·  {}", errors.join(", ")));
            }
        }
        if let Some(time) = previous {
            footer
                .last_mut()
                .unwrap()
                .push_str(&format!("  ·  ~ last known at {time}"));
        }
        Self {
            rows: accounts,
            footer,
            pending: pending > 0 || (refresh.pending() && !errors.is_empty()),
            unresolved: !errors.is_empty(),
            color,
        }
    }
    fn table(&self, width: usize, cursor: &Cursor) -> Vec<String> {
        use Col::*;
        let dates = cursor.dates;
        let has_project = self.rows.iter().any(|r| !r.project.is_empty());
        let layouts: &[(&[Col], bool)] = if cursor.accounts {
            &[
                (&[Id, Status, Plan, Email], false),
                (&[Id, Plan, Email], true),
                (&[Id, Email], true),
            ]
        } else {
            &[
                (
                    &[Id, Status, Project, Short, ShortReset, Week, WeekReset],
                    false,
                ),
                (
                    &[Id, Status, Project, Short, ShortReset, Week, WeekReset],
                    true,
                ),
                (&[Id, Status, Project, Short, Week, Back], true),
                (&[Id, Status, Short, Week, Back], true),
                (&[Id, Status, Short, Week], true),
                (&[Id, Status], true),
            ]
        };
        for (i, &(cols, compact)) in layouts.iter().enumerate() {
            let mut sizes: Vec<_> = cols
                .iter()
                .copied()
                .filter(|c| *c != Project || has_project)
                .map(|c| {
                    let label = c.label(compact, dates);
                    let mut w = self
                        .rows
                        .iter()
                        .map(|r| c.cell(r, dates).0.width())
                        .fold(label.len(), usize::max);
                    if c == Id {
                        w = w.min((width / 4).clamp(3, 18));
                    }
                    (c, label, w)
                })
                .collect();
            let total = sizes.iter().map(|c| c.2).sum::<usize>();
            let gaps = sizes.len() - 1;
            let gap = if total + gaps * 2 <= width { 2 } else { 1 };
            let extra = (total + gap * gaps).saturating_sub(width);
            if extra > 0 && i + 1 < layouts.len() {
                continue;
            }
            if extra > 0 {
                if sizes[0].2 + gap >= width {
                    sizes.truncate(1);
                    sizes[0].2 = width;
                } else if let Some(last) = sizes.last_mut() {
                    last.2 = last.2.saturating_sub(extra);
                }
            }
            let line = |row: Option<&Account>| {
                let mut parts = vec![];
                for &(col, label, w) in &sizes {
                    let (value, tint) = row.map_or((label, 1), |a| col.cell(a, dates));
                    let value = clip(value, w);
                    let pad = " ".repeat(w.saturating_sub(value.width()));
                    let cell = paint(&value, tint, self.color);
                    parts.push(if matches!(col, Status | Project | Plan | Email) {
                        cell + &pad
                    } else {
                        pad + &cell
                    });
                }
                parts.join(&" ".repeat(gap)).trim_end().to_owned()
            };
            return std::iter::once(line(None))
                .chain(self.rows.iter().map(|a| line(Some(a))))
                .collect();
        }
        unreachable!()
    }
    fn frame(&self, width: usize, height: usize, c: &Cursor, age: u64) -> Vec<String> {
        let current = &self.rows[c.index];
        let action = if self.unresolved {
            "r retry  R all"
        } else {
            "r refresh"
        };
        let (mut title, mut help) = if c.detail {
            (
                format!("Account {}", current.id.trim_start_matches('*')),
                format!("↑↓ accounts   Enter back   {action}   q quit"),
            )
        } else {
            let tabs = if c.accounts {
                " Limits   [Accounts]"
            } else {
                "[Limits]   Accounts"
            };
            let toggle = if c.accounts {
                ""
            } else if c.dates {
                "w timers  "
            } else {
                "w dates  "
            };
            (
                format!("{tabs}   ·   {} profiles", self.rows.len()),
                format!("Tab switch  ↑↓ select  Enter details  {toggle}{action}  q quit"),
            )
        };
        if !self.pending {
            let t = if age < 60 {
                format!("{age}s")
            } else {
                format!("{}m", age / 60)
            };
            for info in [format!("  ·  Checked {t} ago"), format!("  {t}")] {
                if title.width() + info.width() <= width {
                    title.push_str(&info);
                    break;
                }
            }
        }
        if help.width() > width {
            let action = if self.unresolved { "r retry" } else { action };
            help = if c.detail {
                format!("↑↓  Enter back  {action}  q quit")
            } else if c.accounts {
                format!("Tab  ↑↓  Enter  {action}  q quit")
            } else {
                format!(
                    "Tab  ↑↓  Enter  w {}  {action}  q quit",
                    if c.dates { "timers" } else { "dates" }
                )
            };
        }
        if help.width() > width {
            help = "q quit  Tab  ↑↓  Enter  w  r".into();
        }
        let mut out = vec![paint(&clip(&title, width), 1, self.color)];
        if height >= 7 {
            out.push(String::new());
        }
        if c.detail {
            out.extend(current.details(width, self.color));
        } else if width >= 3 {
            let table = self.table(width - 2, c);
            let count = height.saturating_sub(5 + self.footer.len()).max(1);
            let top = c
                .index
                .saturating_sub(count / 2)
                .min(self.rows.len().saturating_sub(count));
            if height >= 4 {
                out.push(format!("  {}", table[0]));
            }
            for (i, row) in table.iter().skip(1).enumerate().skip(top).take(count) {
                out.push(
                    if i == c.index {
                        paint("> ", CYAN, self.color)
                    } else {
                        "  ".into()
                    } + row,
                );
            }
            if height >= 7 {
                if out.len() + self.footer.len() + 1 < height {
                    out.push(String::new());
                }
                for (i, msg) in self.footer.iter().enumerate() {
                    let mut msg = msg.as_str();
                    if i == 0 {
                        while msg.width() > width {
                            let Some((shorter, _)) = msg.rsplit_once("  ·  ") else {
                                break;
                            };
                            msg = shorter;
                        }
                    }
                    out.push(paint(
                        &clip(msg, width),
                        if i > 0 && self.pending {
                            CYAN
                        } else if i > 0 {
                            YELLOW
                        } else if self.pending {
                            DIM
                        } else {
                            CYAN
                        },
                        self.color,
                    ));
                }
            }
        }
        out.truncate(height.saturating_sub(1).max(1));
        if height > 1 {
            out.push(paint(&clip(&help, width), DIM, self.color));
        }
        out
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
            while !probe::cancelled(stop) {
                let catalog = app.catalog()?;
                ensure!(!catalog.is_empty(), "No profiles found.");
                let stamp = probe::Inventory::get(app, &catalog);
                reload |= inventory.as_ref() != Some(&stamp);
                if reload || expires <= Instant::now() {
                    external = activity::outside(app, &catalog, false)?;
                    expires = Instant::now() + Duration::from_secs(5);
                }
                let send = |data: &[Row], checks: &Refresh, when: Instant| {
                    let view = View::new(
                        data,
                        &live(app, data, &external),
                        now(),
                        super::color(),
                        checks,
                    );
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
                    view = Some((new, checked));
                }
                if worker.is_finished() {
                    break;
                }
                let (w, h) = super::size();
                let w = w.saturating_sub(1);
                let lines = view.as_ref().map_or_else(
                    || vec![clip("Checking accounts…", w)],
                    |(v, checked)| v.frame(w, h, &cursor, checked.elapsed().as_secs()),
                );
                screen.draw(&lines)?;
                let Some(key) = super::read_key(80)? else {
                    continue;
                };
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
            false,
            &Refresh::default(),
        );
        let width = if io::stdout().is_terminal() {
            super::size().0.saturating_sub(1)
        } else {
            512
        };
        writeln!(
            io::stdout(),
            "{}",
            view.table(width, &Cursor::default()).join("\n")
        )?;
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
            let view = View::new(&rows, &Availability::default(), 0., true, &checks);
            assert!(view.pending);
            assert_eq!(view.rows[0].status, "RETRYING");
        }
        checks.finish(&rows);
        assert!(!checks.pending());
        let view = View::new(&rows, &Availability::default(), 0., true, &checks);
        assert_eq!(view.rows[0].status, "NETWORK");
        assert_ne!(view.rows[0].tint, RED);
        assert!(view.footer[1].contains("r to retry"));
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
        assert_eq!(duration(7300.), "2h 2m");
        assert_eq!(duration(0.), "now");
        assert_eq!(duration(255600.), "2d 23h");
        let w = Window {
            resets_at: Some(18000.),
            ..Window::default()
        };
        assert!(Period::new(Some(w), false, 0.).local.is_empty());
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
        let view = View::new(&data, &live, 0., false, &Refresh::default());
        let out = view.table(95, &Cursor::default()).join("\n");
        assert!(!out.contains("example.org"));
        assert!(out.contains("1h 55m") && out.contains("BUSY") && out.contains("READY"));
        assert!(view.footer[1].contains("r to retry  ·  4"));
        for w in 1..130 {
            for mode in 0..4 {
                let c = Cursor {
                    index: 9,
                    accounts: mode == 1,
                    detail: mode == 2,
                    dates: mode == 3,
                };
                for h in [1, 4, 7, 12, 24] {
                    let lines = view.frame(w, h, &c, 2);
                    assert!(
                        lines.len() <= h && lines.iter().all(|s| s.width() <= w),
                        "{w} {lines:?}"
                    );
                    if w >= 32 && h >= 7 && !c.detail {
                        assert!(lines.iter().any(|s| s.starts_with('>')));
                    }
                }
            }
        }
    }
}
