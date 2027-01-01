//! Modal keyboard handling. Operations retain the exact visible profile and
//! inventory, never a number to resolve again after returning from a dialog.
use super::{
    App, Cursor, Key, Palette, Screen, Snapshot, archive, clean, now, panel, probe, runtime,
    sheets::{self, Archive, Sheet},
};
use crate::{
    activity,
    profiles::{self, Profile, card},
    ui,
};
use anyhow::{Context, Result, ensure};
use std::{
    io::{self, Write},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct Input {
    paste: bool,
}
impl Input {
    fn new() -> Result<Self> {
        let mut out = io::stdout().lock();
        out.write_all(b"\x1b[?2004h")?;
        out.flush()?;
        Ok(Self { paste: false })
    }
    // Bracketed paste is data, never a sequence of management shortcuts.
    fn key(&mut self, ms: u64) -> Result<Option<Key>> {
        match ui::read_key(ms)? {
            Some(Key::PasteStart) => self.paste = true,
            Some(Key::PasteEnd) => self.paste = false,
            Some(Key::Cancel) => return Ok(Some(Key::Cancel)),
            key if !self.paste => return Ok(key),
            _ => {}
        }
        Ok(None)
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        let _ = io::stdout().write_all(b"\x1b[?2004l");
    }
}

fn copy_email(value: &str) -> Result<()> {
    ensure!(card::address(value), "No email available for this profile.");
    let bin =
        std::env::var_os("CODEX_RELAY_PBCOPY_BIN").unwrap_or_else(|| "/usr/bin/pbcopy".into());
    let mut helper = runtime::Helper(
        Command::new(bin)
            .env("LC_CTYPE", "UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Clipboard unavailable.")?,
    );
    helper
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(value.as_bytes())
        .context("Clipboard unavailable.")?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = helper.0.try_wait()? {
            ensure!(status.success(), "Could not copy email.");
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "Clipboard timed out.");
        runtime::pause(Duration::from_millis(10))?;
    }
}

struct Selection {
    items: Vec<archive::Candidate>,
    stamp: Arc<probe::Inventory>,
}

impl Selection {
    fn preview(&self) -> Sheet {
        let mut rows: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                format!(
                    "Account {}   ·   {}",
                    item.profile.label(),
                    item.reason.label()
                )
            })
            .collect();
        rows.push(String::new());
        rows.push("Keep local chats and sign-in files. Higher numbers shift down.".into());
        let n = self.items.len();
        Sheet::new(
            format!(
                "Archive {n} {}?",
                if n == 1 { "profile" } else { "profiles" }
            ),
            rows,
            "Y archive   Esc cancel   Enter cancel   PgUp/PgDn review",
        )
    }
}

enum Operation {
    SignIn {
        profile: Profile,
        adding: bool,
        stamp: Arc<probe::Inventory>,
    },
    Archive(Selection),
    Restore(archive::Entry),
}

struct Outcome {
    message: String,
    focus: Option<String>,
}

impl Operation {
    fn progress(&self) -> Sheet {
        match self {
            Self::SignIn {
                profile, adding, ..
            } => Sheet::new(
                format!(
                    "{} account {}   ·   Chrome Incognito",
                    if *adding { "Add" } else { "Sign in to" },
                    profile.label()
                ),
                vec![
                    "Finish signing in in the private Chrome window.".into(),
                    "Close other Incognito windows first if you need a fresh session.".into(),
                ],
                "Esc cancel   q quit",
            ),
            Self::Archive(_) => Sheet::new(
                "Archiving profiles…",
                vec!["Checking for open windows and reservations.".into()],
                "Keep this window open",
            ),
            Self::Restore(_) => Sheet::new(
                "Restoring profile…",
                vec!["Checking the original folder.".into()],
                "Keep this window open",
            ),
        }
    }

    fn execute(&self, app: &App, cancel: &AtomicBool) -> Result<Outcome> {
        Ok(match self {
            Self::SignIn {
                profile,
                adding,
                stamp,
            } => {
                let code = profiles::sign_in(app, profile, *adding, &[], Some((stamp, cancel)))?;
                let message = if code == 0 {
                    if *adding {
                        "Profile added. Signed in."
                    } else {
                        "Signed in. Refreshing limits."
                    }
                } else {
                    "Signed in, but the Codex daemon restart failed."
                };
                Outcome {
                    message: message.into(),
                    focus: Some(profile.name.clone()),
                }
            }
            Self::Archive(selection) => {
                let count = archive::save(app, &selection.items, Some(&selection.stamp))?.len();
                Outcome {
                    message: format!("Archived {count}. History kept. Z opens the archive."),
                    focus: None,
                }
            }
            Self::Restore(entry) => {
                let profile = archive::restore(app, entry)?;
                Outcome {
                    message: format!("Restored account {} with its history.", profile.label()),
                    focus: Some(profile.name),
                }
            }
        })
    }
}

#[derive(Default)]
enum Mode {
    #[default]
    Table,
    Keys,
    Stats,
    Confirm(Selection),
    Archive(Archive),
}

#[derive(Default)]
struct Browser {
    cursor: Cursor,
    mode: Mode,
    focus: Option<String>,
    scroll: usize,
}

enum Step {
    Quit,
    Continue,
    Start(Operation),
}

impl Browser {
    fn select(&mut self, previous: Option<&Snapshot>, new: &Snapshot) {
        let rows = &new.view.rows;
        let old = previous.and_then(|s| s.view.rows.get(self.cursor.index));
        let focus = self.focus.take();
        let name = focus.as_ref().or_else(|| old.map(|a| &a.profile.name));
        if let Some(i) = rows.iter().position(|a| Some(&a.profile.name) == name) {
            self.cursor.index = i;
        } else {
            self.cursor.index = self.cursor.index.min(rows.len().saturating_sub(1));
            self.cursor.detail = false;
        }
        if !self.cursor.marked.is_empty() && previous.is_some_and(|s| s.stamp != new.stamp) {
            self.cursor.marked.clear();
            self.cursor.flash = "Accounts changed. Marks cleared.".into();
        }
    }

    fn frame(
        &self,
        app: &App,
        data: &Snapshot,
        width: usize,
        height: usize,
        wave: &panel::Wave,
    ) -> Vec<String> {
        let v = &data.view;
        let mut sheet = match &self.mode {
            Mode::Table => {
                return v.frame(
                    width,
                    height,
                    &self.cursor,
                    data.checked.elapsed().as_secs(),
                    wave,
                );
            }
            Mode::Keys => Sheet::new(
                "Account keys",
                sheets::KEYS.iter().map(|s| s.to_string()).collect(),
                "Esc back   ↑↓ scroll   PgUp/PgDn page",
            ),
            Mode::Stats => Sheet::new(
                "Usage summary",
                v.stats.lines(now(), activity::handoffs::count(&app.locks)),
                "Esc back   ↑↓ scroll   S close",
            ),
            Mode::Confirm(_) if !can_manage(width, height) => Sheet::new(
                "Enlarge window",
                vec!["Confirmation hidden.".into()],
                "Esc cancel",
            ),
            Mode::Confirm(selection) => selection.preview(),
            Mode::Archive(archive) => archive.sheet(app, width),
        };
        if !self.cursor.flash.is_empty() {
            sheet.hint.clone_from(&self.cursor.flash);
        }
        sheet.frame(width, height, v.ink, self.scroll)
    }

    fn key(
        &mut self,
        key: Key,
        app: &App,
        data: &Snapshot,
        request: &mpsc::SyncSender<bool>,
    ) -> Result<Step> {
        let v = &data.view;
        let row = v.rows.get(self.cursor.index);
        self.cursor.flash.clear();
        if matches!(key, Key::Char('q' | 'Q') | Key::Cancel) {
            return Ok(Step::Quit);
        }
        let (width, height) = dimensions();
        // Never dispatch a management action from an invisible row or prompt.
        if matches!(
            key,
            Key::Char('y' | 'Y' | 'u' | 'U' | 'a' | 'A' | 'l' | 'L' | 'e' | 'E' | 'd' | 'D' | ' ')
        ) && !can_manage(width, height)
        {
            self.cursor.flash = "Enlarge window first.".into();
            return Ok(Step::Continue);
        }
        let page = height.saturating_sub(6).max(1);
        let line_up = matches!(key, Key::Up | Key::Char('k'));
        let line_down = matches!(key, Key::Down | Key::Char('j'));
        match &mut self.mode {
            Mode::Table => {
                match key {
                    Key::Esc if !self.cursor.detail => {
                        if self.cursor.marked.is_empty() {
                            return Ok(Step::Quit);
                        }
                        self.cursor.marked.clear();
                    }
                    Key::Char('?' | 'h' | 'H') => self.mode = Mode::Keys,
                    Key::Char('s' | 'S') => self.mode = Mode::Stats,
                    Key::Char('z' | 'Z') => {
                        self.mode = Mode::Archive(Archive {
                            items: archive::list(app)?,
                            ..Default::default()
                        })
                    }
                    Key::Char('e' | 'E') => {
                        let row = row.context("No profile selected.")?;
                        ensure!(
                            !data.stamp.changed(app),
                            "Accounts changed. Check the selection."
                        );
                        copy_email(&row.email)?;
                        self.cursor.flash = if row.remembered {
                            "Saved email copied."
                        } else {
                            "Email copied."
                        }
                        .into();
                    }
                    Key::Char(c @ ('l' | 'L' | 'a' | 'A')) => {
                        let adding = matches!(c, 'a' | 'A');
                        let profile = if adding {
                            let next = 2 + v
                                .rows
                                .iter()
                                .filter(|a| {
                                    !a.profile.is_default && crate::config::digits(&a.profile.name)
                                })
                                .count();
                            app.resolve(&next.to_string(), true)?
                        } else {
                            let row = row.context("No profile selected.")?;
                            ensure!(
                                !matches!(row.status, "BUSY" | "RESERVED"),
                                "Account {} is busy or reserved.",
                                row.profile.label()
                            );
                            row.profile.clone()
                        };
                        return Ok(Step::Start(Operation::SignIn {
                            profile,
                            adding,
                            stamp: Arc::clone(&data.stamp),
                        }));
                    }
                    Key::Char(' ') => {
                        let a = row.context("No profile selected.")?;
                        if !self.cursor.marked.remove(&a.profile.name) {
                            ensure!(!a.profile.is_default, "Account 1 is protected.");
                            ensure!(
                                !matches!(a.status, "BUSY" | "RESERVED"),
                                "Account {} is busy or reserved.",
                                a.profile.label()
                            );
                            self.cursor.marked.insert(a.profile.name.clone());
                        }
                    }
                    Key::Char('d' | 'D') => {
                        let mut items = vec![];
                        for (i, a) in v.rows.iter().enumerate() {
                            let chosen = if self.cursor.marked.is_empty() {
                                i == self.cursor.index
                            } else {
                                self.cursor.marked.contains(&a.profile.name)
                            };
                            if chosen {
                                ensure!(
                                    !matches!(a.status, "BUSY" | "RESERVED"),
                                    "Account {} is busy or reserved.",
                                    a.profile.label()
                                );
                                items.push(archive::Candidate::new(a.profile.clone(), a.reason)?);
                            }
                        }
                        ensure!(!items.is_empty(), "No profile selected.");
                        self.mode = Mode::Confirm(Selection {
                            items,
                            stamp: Arc::clone(&data.stamp),
                        });
                    }
                    Key::Char(c @ ('r' | 'R')) => {
                        let _ = request.try_send(c == 'R' || !v.unresolved);
                    }
                    Key::PageDown if self.cursor.detail => {
                        self.cursor.scroll = self.cursor.scroll.saturating_add(page)
                    }
                    Key::PageUp if self.cursor.detail => {
                        self.cursor.scroll = self.cursor.scroll.saturating_sub(page)
                    }
                    Key::PageDown => {
                        self.cursor.index =
                            (self.cursor.index + page).min(v.rows.len().saturating_sub(1))
                    }
                    Key::PageUp => self.cursor.index = self.cursor.index.saturating_sub(page),
                    _ => self.cursor.handle(key, v.rows.len()),
                }
                self.scroll = 0;
            }
            Mode::Archive(a) => {
                let n = a.items.len();
                match key {
                    Key::Esc if a.detail => {
                        a.detail = false;
                        self.scroll = 0;
                    }
                    Key::Esc | Key::Char('z' | 'Z') => self.mode = Mode::Table,
                    Key::Enter if n > 0 => {
                        a.detail = !a.detail;
                        self.scroll = 0;
                    }
                    Key::Char('u' | 'U') if n > 0 => {
                        let entry = &a.items[a.index];
                        ensure!(
                            entry.reason != archive::Reason::Unfinished,
                            "Unfinished sign-in. Use A in the list."
                        );
                        return Ok(Step::Start(Operation::Restore(entry.clone())));
                    }
                    Key::Char('r' | 'R') => {
                        let items = archive::list(app)?;
                        let key = a.items.get(a.index).map(|e| &e.bucket);
                        a.index = items
                            .iter()
                            .position(|e| Some(&e.bucket) == key)
                            .unwrap_or(0);
                        a.items = items;
                        a.detail = false;
                        self.scroll = 0;
                    }
                    Key::PageUp if a.detail => self.scroll = self.scroll.saturating_sub(page),
                    Key::PageDown if a.detail => self.scroll = self.scroll.saturating_add(page),
                    Key::PageUp => a.index = a.index.saturating_sub(page),
                    Key::PageDown => a.index = (a.index + page).min(n.saturating_sub(1)),
                    Key::Home => a.index = 0,
                    Key::End => a.index = n.saturating_sub(1),
                    _ if n > 0 && line_up => {
                        a.index = (a.index + n - 1) % n;
                        self.scroll = 0;
                    }
                    _ if n > 0 && line_down => {
                        a.index = (a.index + 1) % n;
                        self.scroll = 0;
                    }
                    _ => {}
                }
            }
            Mode::Confirm(_) if matches!(key, Key::Char('y' | 'Y')) => {
                if let Mode::Confirm(selection) = std::mem::take(&mut self.mode) {
                    return Ok(Step::Start(Operation::Archive(selection)));
                }
            }
            _ => match key {
                Key::PageUp => self.scroll = self.scroll.saturating_sub(page),
                Key::PageDown => self.scroll = self.scroll.saturating_add(page),
                _ if line_up => self.scroll = self.scroll.saturating_sub(1),
                _ if line_down => self.scroll = self.scroll.saturating_add(1),
                Key::Esc | Key::Enter | Key::Char('n' | 'N' | '?' | 'h' | 's' | 'S') => {
                    if matches!(self.mode, Mode::Confirm(_)) {
                        self.cursor.flash = "Archive cancelled.".into();
                    }
                    self.mode = Mode::Table;
                    self.scroll = 0;
                }
                _ => {}
            },
        }
        Ok(Step::Continue)
    }
}

fn can_manage(width: usize, height: usize) -> bool {
    width >= 26 && height >= 6
}

fn dimensions() -> (usize, usize) {
    let (w, h) = ui::size();
    (w.saturating_sub(1), h)
}

fn scan(
    app: &App,
    browser: &mut Browser,
    screen: &mut Screen,
    input: &mut Input,
) -> Result<Option<Operation>> {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let (request, refresh) = mpsc::sync_channel(1);
    thread::scope(|scope| {
        let worker = scope.spawn(|| super::watch(app, tx, refresh, &cancel));
        let handle = (|| -> Result<Option<Operation>> {
            let mut data = None;
            let mut wave = panel::Wave::default();
            let mut size = None;
            let mut dirty = true;
            loop {
                runtime::check()?;
                while let Ok(snapshot) = rx.try_recv() {
                    browser.select(data.as_ref(), &snapshot);
                    wave.update(&snapshot.view);
                    data = Some(snapshot);
                    dirty = true;
                }
                if worker.is_finished() {
                    return Ok(None);
                }
                let (w, h) = dimensions();
                let animate =
                    matches!(browser.mode, Mode::Table) && !browser.cursor.detail && wave.active();
                if dirty || animate || size != Some((w, h)) {
                    let lines = data.as_ref().map_or_else(
                        || vec![super::clip("Checking accounts…", w)],
                        |v| browser.frame(app, v, w, h, &wave),
                    );
                    size = Some((w, h));
                    screen.update(&lines, if ui::color() { size } else { None })?;
                    dirty = false;
                }
                let Some(key) = input.key(if animate { 33 } else { 70 })? else {
                    continue;
                };
                dirty = true;
                let Some(v) = &data else {
                    if matches!(key, Key::Esc | Key::Cancel | Key::Char('q' | 'Q')) {
                        return Ok(None);
                    }
                    continue;
                };
                match browser.key(key, app, v, &request) {
                    Ok(Step::Start(op)) => {
                        browser.focus = v
                            .view
                            .rows
                            .get(browser.cursor.index)
                            .map(|r| r.profile.name.clone());
                        return Ok(Some(op));
                    }
                    Ok(Step::Quit) => return Ok(None),
                    Ok(Step::Continue) => {}
                    Err(e) => browser.cursor.flash = clean(&e.to_string()),
                }
            }
        })();
        cancel.store(true, Ordering::Relaxed);
        drop(request);
        worker.join().expect("account browser worker panicked")?;
        handle
    })
}

fn perform(
    app: &App,
    operation: &Operation,
    browser: &mut Browser,
    screen: &mut Screen,
    input: &mut Input,
) -> Result<bool> {
    let cancel = AtomicBool::new(false);
    let mut quit = false;
    let result = thread::scope(|scope| {
        let task = scope.spawn(|| operation.execute(app, &cancel));
        let foreground = (|| -> Result<()> {
            let mut size = None;
            let ink = Palette::detect();
            while !task.is_finished() {
                runtime::check()?;
                let (w, h) = dimensions();
                if size != Some((w, h)) {
                    let sheet = if cancel.load(Ordering::Relaxed) {
                        Sheet::new("Cancelling…", vec![], "Waiting for Codex")
                    } else {
                        operation.progress()
                    };
                    screen.draw(&sheet.frame(w, h, ink, 0))?;
                    size = Some((w, h));
                }
                if let Some(key) = input.key(50)? {
                    quit |= matches!(key, Key::Char('q' | 'Q') | Key::Cancel);
                    if (quit || key == Key::Esc) && matches!(operation, Operation::SignIn { .. }) {
                        cancel.store(true, Ordering::Relaxed);
                        size = None;
                    }
                }
            }
            Ok(())
        })();
        if foreground.is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
        let result = task.join().expect("profile operation panicked");
        foreground.map(|()| result)
    })?;
    runtime::check()?;
    browser.cursor.marked.clear();
    browser.cursor.scroll = 0;
    match result {
        Ok(outcome) => {
            browser.cursor.flash = outcome.message;
            if outcome.focus.is_some() {
                browser.focus = outcome.focus;
            }
            browser.mode = Mode::Table;
            if !matches!(operation, Operation::SignIn { adding: false, .. }) {
                browser.cursor.detail = false;
            }
        }
        Err(e) => {
            browser.cursor.flash = if cancel.load(Ordering::Relaxed) {
                "Sign-in cancelled.".into()
            } else {
                clean(&e.to_string())
            };
        }
    }
    Ok(quit)
}

pub fn browse(app: &App) -> Result<()> {
    let mut screen = Screen::new()?;
    let mut input = Input::new()?;
    let mut browser = Browser::default();
    while let Some(operation) = scan(app, &mut browser, &mut screen, &mut input)? {
        if perform(app, &operation, &mut browser, &mut screen, &mut input)? {
            break;
        }
    }
    Ok(())
}
