//! Local profiles and reversible operations. Authentication stays in the Codex CLI.
pub mod archive;
pub mod card;
mod daemon;

use crate::{
    App,
    activity::{self, Lease},
    config, login, probe,
    runtime::{self, home},
    ui,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cmp::Ordering,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Write},
    os::fd::AsRawFd,
    os::unix::fs::{self as unix, DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Stable key shared with existing launchers, leases and workspace clients.
    pub name: String,
    /// The current list number when it differs from the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(rename = "profile_dir")]
    pub dir: PathBuf,
    pub is_default: bool,
}
impl Profile {
    pub fn label(&self) -> &str {
        self.number.as_deref().unwrap_or(&self.name)
    }

    fn set_number(&mut self, number: String) {
        self.number = (self.name != number).then_some(number);
    }

    // A short-lived stdio probe may write caches even after its last reply.
    // Lock the home itself, so neither probes nor archive need to create it.
    pub fn lock_home(&self, exclusive: bool) -> Result<File> {
        self.lock_with_cancel(exclusive, None)
    }
    fn lock_with_cancel(&self, exclusive: bool, cancel: Option<&AtomicBool>) -> Result<File> {
        let home = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&self.dir)?;
        let home = runtime::lock(home, exclusive, cancel)?;
        ensure!(self.same_home(&home), "The profile changed.");
        Ok(home)
    }

    pub fn same_home(&self, guard: &File) -> bool {
        guard
            .metadata()
            .is_ok_and(|m| identity(self).ok() == Some((m.dev(), m.ino())))
    }

    pub fn exists(&self) -> bool {
        self.dir.symlink_metadata().is_ok_and(|m| m.is_dir())
    }
    pub fn configure(&self, cmd: &mut Command) {
        if self.is_default {
            cmd.env_remove("CODEX_HOME");
        } else {
            cmd.env("CODEX_HOME", &self.dir);
        }
    }
    pub fn link_config(&self, app: &App) -> Result<()> {
        if app.config.share_config && !self.is_default {
            let source = home().join(".codex/config.toml");
            let dest = self.dir.join("config.toml");
            if source.is_file()
                && !dest.is_symlink()
                && !dest.exists()
                && let Err(e) = unix::symlink(source, &dest)
                && (e.kind() != io::ErrorKind::AlreadyExists || !dest.is_file())
            {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

pub fn label_for<'a>(catalog: &'a [Profile], key: &'a str) -> &'a str {
    catalog
        .iter()
        .find(|p| p.name == key)
        .map_or(key, Profile::label)
}

// Compare digit runs by magnitude, so work2 sorts before work10.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    while !x.is_empty() && !y.is_empty() {
        let cmp = if x[0].is_ascii_digit() && y[0].is_ascii_digit() {
            let count = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
            let (p, q) = (count(x), count(y));
            let c = p.cmp(&q).then_with(|| x[..p].cmp(&y[..q]));
            x = &x[p..];
            y = &y[q..];
            c
        } else {
            let c = x[0].to_ascii_lowercase().cmp(&y[0].to_ascii_lowercase());
            x = &x[1..];
            y = &y[1..];
            c
        };
        if !cmp.is_eq() {
            return cmp;
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}
impl App {
    pub fn by_key(&self, word: &str) -> Result<Profile> {
        if matches!(word, "" | "1" | "default") {
            if self.config.exclude_default {
                invalid!(
                    "Account 1 (~/.codex) is excluded from Relay. Its number stays reserved. \
                     To bring it back, set \"exclude_default\": false in ~/.config/codex-relay/config.json."
                )
            }
            return Ok(Profile {
                name: "1".into(),
                number: None,
                dir: home().join(".codex"),
                is_default: true,
            });
        }
        if !config::name(word) || config::reserved(word) {
            invalid!("Invalid or reserved account name: '{word}'.")
        }
        let folder = if config::digits(word) {
            if word.starts_with('0') {
                invalid!("Use an account number starting at 1, without leading zeros.")
            }
            let Ok(n) = word.parse::<u64>() else {
                invalid!("Invalid account number.")
            };
            (n - 1).to_string()
        } else {
            word.to_owned()
        };
        Ok(Profile {
            name: word.to_owned(),
            number: None,
            dir: self.base.join(folder),
            is_default: false,
        })
    }

    /// Resolve a user-supplied number exactly once. All subsequent selection,
    /// waiting and handoff decisions use the stable key of the chosen home.
    pub fn resolve(&self, word: &str, adding: bool) -> Result<Profile> {
        let direct = self.by_key(word)?;
        if direct.is_default || !config::digits(word) {
            return Ok(direct);
        }
        let mut next = 2usize;
        let mut last = 1u64;
        for profile in self.catalog()? {
            if profile.label() == word {
                return Ok(profile);
            }
            if !profile.is_default
                && let Ok(key) = profile.name.parse::<u64>()
            {
                next += 1;
                last = last.max(key);
            }
        }
        if !adding {
            invalid!("Account '{word}' not found. Run codex-relay account list.")
        }
        if word != next.to_string() {
            invalid!("The next available number is {next}. Run codex-relay account add {next}.")
        }
        // Appending instead of filling a gap keeps every existing number intact.
        // Avoid reusing the last archived key for a different workspace owner.
        let archive = self.base.join(".archive");
        if archive.is_dir() && !archive.is_symlink() {
            for entry in fs::read_dir(archive)? {
                let entry = entry?;
                let tag = entry.file_name();
                if let Some((key, _)) = tag.to_str().and_then(|s| s.split_once('-'))
                    && let Ok(key) = key.parse::<u64>()
                    && key > last
                    && entry.file_type()?.is_dir()
                    && entry.path().join((key - 1).to_string()).is_dir()
                {
                    last = key;
                }
            }
        }
        let key = last
            .checked_add(1)
            .context("No more numeric profile keys available.")?;
        let mut profile = self.by_key(&key.to_string())?;
        profile.set_number(word.to_owned());
        Ok(profile)
    }

    pub fn catalog(&self) -> Result<Vec<Profile>> {
        let mut list = Vec::new();
        if !self.config.exclude_default {
            let first = self.by_key("1")?;
            if !first.dir.is_symlink() {
                list.push(first);
            }
        }
        let files = match fs::read_dir(&self.base) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(list),
            other => other?,
        };
        // A partial directory listing could direct a number to the wrong home.
        for entry in files {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if !config::name(&id) {
                continue;
            }
            let name = if config::digits(&id) {
                if id.starts_with('0') {
                    continue;
                }
                let Some(number) = id.parse::<u64>().ok().and_then(|n| n.checked_add(1)) else {
                    continue;
                };
                number.to_string()
            } else {
                id
            };
            if !config::reserved(&name) {
                list.push(Profile {
                    name,
                    number: None,
                    dir: entry.path(),
                    is_default: false,
                });
            }
        }
        list.sort_by(|a, b| {
            config::digits(&b.name)
                .cmp(&config::digits(&a.name))
                .then_with(|| natural(&a.name, &b.name))
        });
        // Slot 1 always belongs to ~/.codex, even when explicitly hidden.
        let mut number = 2usize;
        for profile in &mut list {
            if !profile.is_default && config::digits(&profile.name) {
                profile.set_number(number.to_string());
                number += 1;
            }
        }
        Ok(list)
    }
}

const HELP: &str = "Codex Relay accounts

  codex-relay account list                 Check limits and manage profiles
  codex-relay account add <name>           Sign in via Chrome Incognito
  codex-relay account login <name>         Sign in again via Chrome Incognito
  codex-relay account login <name> status  Check the saved sign-in
  codex-relay account archive <name>       Archive a profile and its history

In the list, press ? for shortcuts or Z to browse the local archive.
After archiving, higher numbers shift down by one. Check the current account list.
Account 1 uses ~/.codex. The other profiles live in ~/.codex-accounts.
Run codex-relay --help for chat, demo and sleep commands.";

fn idle(app: &App, profiles: &[Profile]) -> Result<()> {
    let active = activity::outside(app, profiles, true)?;
    let locks = activity::entries(&app.locks, false);
    let (mut busy, _) = activity::occupancy(app, profiles, &locks, &active);
    crate::bindings::protect(app, &mut busy, None)?;
    let queue = activity::ahead(&locks, f64::INFINITY);
    for p in profiles {
        let name = p.label();
        if busy.contains_key(&p.name) {
            invalid!("Account {name} is busy. Close its window first.")
        }
        if queue
            .iter()
            .any(|e| e.pinned == p.name || e.reserved == p.name)
        {
            invalid!("Account {name} is reserved by a waiting window.")
        }
    }
    Ok(())
}

pub(crate) fn identity(p: &Profile) -> Result<(u64, u64)> {
    let m = p.dir.symlink_metadata()?;
    ensure!(m.is_dir(), "Profile changed. Try again.");
    Ok((m.dev(), m.ino()))
}

fn confirm_archive(name: &str) -> Result<bool> {
    write!(
        io::stdout(),
        "Archive profile {name} and its local history? [y/N] "
    )?;
    io::stdout().flush()?;
    // read_line retries interrupted reads. Keep canonical input and check for
    // cancellation even when a pipe is open with only a partial answer.
    let mut input = io::stdin().lock();
    let mut answer = Vec::new();
    loop {
        runtime::check()?;
        if !runtime::ready(input.as_raw_fd(), Duration::from_millis(100))? {
            continue;
        }
        let chunk = input.fill_buf()?;
        let end = chunk.iter().position(|&c| c == b'\n');
        let n = end.unwrap_or(chunk.len());
        if answer.len() + n > 128 {
            return Ok(false);
        }
        answer.extend_from_slice(&chunk[..n]);
        if end.is_some() || chunk.is_empty() {
            break;
        }
        input.consume(n);
    }
    runtime::check()?;
    let answer = std::str::from_utf8(&answer)?.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

pub fn help(args: &[String]) -> Result<i32> {
    let Some(action) = args.first() else {
        writeln!(io::stdout(), "{HELP}")?;
        return Ok(0);
    };
    let usage = match action.as_str() {
        "list" => {
            "list [--accounts-dir <folder>]

Select a profile with the arrow keys. Tab switches Limits and Accounts.
  Enter   Profile details               E       Copy email
  L       Sign in again                 A       Add the next number
  Space   Mark profiles                 D       Preview archive, Y confirms
  Z       Open archive                  U       Restore from archive
  S       Usage and handoffs            ?       Show all shortcuts
  w       Dates / countdowns            b       Percentage bars
  r       Retry or refresh              R       Check all profiles
  Esc     Back / cancel sign-in         q       Quit

L and A use Chrome Incognito. A saved email begins with ~ on Accounts.
Piping the command shows only limits and occupancy."
        }
        "add" => {
            "add <name> [OPTIONS]

Choose the next number or a name. Sign in via Chrome Incognito by default.
  --device-auth        Use a device code
  --with-api-key       Read an API key from stdin
  --with-access-token  Read an access token from stdin"
        }
        "login" => {
            "login <name> [OPTIONS | status]

Sign in again via Chrome Incognito. Use status to check the saved sign-in without opening a browser.
  --device-auth        Use a device code
  --with-api-key       Read an API key from stdin
  --with-access-token  Read an access token from stdin"
        }
        "archive" => {
            "archive [-f | --force] <name>

Move an idle profile and its history to the local archive.
Higher numbers shift down by one. Named profiles keep their names.
Use --force to skip confirmation. Account 1 cannot be archived.
To restore a profile, open codex-relay account list, press Z, select it and press U."
        }
        "bind" => {
            "bind [[--released] <previous-account>]

Reserve a profile for this workspace. Use --released only after an explicit release."
        }
        "unbind" => "unbind\nRelease this workspace's idle profile.",
        "bindings" => "bindings\nList workspace reservations as JSON.",
        _ => invalid!("Unknown account command '{action}'. Run codex-relay account --help."),
    };
    writeln!(io::stdout(), "Usage: codex-relay account {usage}")?;
    Ok(0)
}

pub fn manage(args: &[String]) -> Result<i32> {
    let Some((action, mut rest)) = args.split_first() else {
        return help(&[]);
    };
    let action = action.as_str();
    if action == "help" {
        return help(rest);
    }
    if matches!(action, "-h" | "--help") {
        return help(&[]);
    }
    if rest.iter().any(|s| matches!(s.as_str(), "-h" | "--help"))
        || rest == ["help"]
        || rest.get(1).is_some_and(|s| s == "help")
    {
        return help(&args[..1]);
    }
    let mut base = crate::args::accounts_dir();
    if matches!(action, "bind" | "unbind" | "bindings") {
        return crate::bindings::manage(&App::new(base)?, action, rest);
    }
    if action == "list" {
        if matches!(rest.first().map(String::as_str), Some("--accounts-dir")) && rest.len() >= 2 {
            base = runtime::resolve(Path::new(&rest[1]), &std::env::current_dir()?);
            rest = &rest[2..];
        }
        if !rest.is_empty() {
            invalid!("Usage: codex-relay account list [--accounts-dir <folder>]")
        }
        return ui::accounts::show(&App::new(base)?);
    }
    if !matches!(action, "add" | "archive" | "login") {
        invalid!("Unknown account command '{action}'. Run codex-relay account --help.")
    }
    let force =
        action == "archive" && matches!(rest.first().map(String::as_str), Some("-f" | "--force"));
    if force {
        rest = &rest[1..];
    }
    if rest.is_empty() || action == "archive" && rest.len() != 1 {
        invalid!("Usage: codex-relay account {action} <name>")
    }
    let options = &rest[1..];
    let status = action == "login" && options == ["status"];
    // Native Codex login can open the default browser even with unrelated flags.
    if !status
        && !options.is_empty()
        && !options.iter().any(|s| {
            matches!(
                s.as_str(),
                "--device-auth" | "--with-api-key" | "--with-access-token"
            )
        })
    {
        invalid!("Choose a sign-in method. Run codex-relay account {action} --help.")
    }
    let app = &App::new(base)?;
    let p = app.resolve(&rest[0], action == "add")?;
    let name = p.label();
    if p.is_default && action == "add" {
        invalid!(
            "Account 1 already uses ~/.codex. Check its sign-in with codex-relay account login 1 status."
        )
    }
    if p.is_default && action == "archive" {
        invalid!(
            "Relay cannot archive ~/.codex. To hide account 1 and keep its chats, \
             set \"exclude_default\": true in ~/.config/codex-relay/config.json."
        )
    }
    // On a case-insensitive volume, a different spelling can open the same
    // directory while missing its reservation in the name-keyed busy map.
    if action != "add"
        && !p.is_default
        && p.exists()
        && !app.catalog()?.iter().any(|entry| entry.name == p.name)
    {
        invalid!("Check the spelling of account '{name}'. Run codex-relay account list.")
    }
    if status {
        if !p.exists() {
            invalid!("Account '{name}' not found.")
        }
        let _home = p.lock_home(false)?;
        let mut cmd = Command::new(&app.binary);
        p.configure(&mut cmd);
        return Ok(runtime::code(cmd.args(["login", "status"]).status()?));
    }
    if action == "archive" {
        let item = archive::Candidate::new(p.clone(), archive::Reason::Manual)?;
        if !force {
            idle(app, std::slice::from_ref(&p))?;
            if !confirm_archive(name)? {
                writeln!(io::stdout(), "Cancelled.")?;
                return Ok(0);
            }
        }
        let moved = archive::save(app, &[item], None)?;
        writeln!(
            io::stdout(),
            "Archived profile {name} at {}",
            moved[0].display()
        )?;
        if let Ok(n) = name.parse::<usize>()
            && app
                .catalog()
                .is_ok_and(|profiles| profiles.iter().any(|p| p.label() == name))
        {
            writeln!(
                io::stdout(),
                "Profile {} is now numbered {n}. Check codex-relay account list for updated numbers.",
                n + 1
            )?;
        }
        return Ok(0);
    }
    sign_in(app, &p, action == "add", options, None)
}

/// Both clients use the same lock, lease and cancellation cleanup. The panel
/// passes the snapshot that was visible when the user pressed the shortcut.
pub fn sign_in(
    app: &App,
    p: &Profile,
    adding: bool,
    options: &[String],
    panel: Option<(&probe::Inventory, &AtomicBool)>,
) -> Result<i32> {
    let action = if adding { "add" } else { "login" };
    let name = p.label();
    let lease = Lease::new(&app.locks, false);
    let cancel = panel.map(|(_, c)| c);
    let initial;
    {
        let _lock = runtime::mutex_with_cancel(&app.locks, ".select.lock", cancel)?;
        runtime::check()?;
        ensure!(!cancel.is_some_and(probe::cancelled), "Cancelled.");
        if panel.is_some_and(|(stamp, _)| stamp.changed(app)) || app.resolve(name, adding)? != *p {
            invalid!("Profile numbers changed. Check the account list and try again.")
        }
        if p.dir.is_symlink() {
            invalid!("This profile is a link. No changes were made.")
        }
        if adding && (p.is_default || p.dir.exists()) {
            invalid!("Account '{name}' already exists. Use codex-relay account login {name}.")
        }
        if !adding && !p.exists() {
            invalid!("Account '{name}' not found.")
        }
        idle(app, std::slice::from_ref(p))?;
        lease.publish(json!({"account":p.name,"profile_dir":p.dir,"cwd":"","operation":action}))?;
        probe::invalidate(app)?;
        if adding {
            fs::DirBuilder::new().mode(0o700).create(&p.dir)?;
        }
        initial = identity(p)?;
    }
    let mut signed_in = false;
    let home = p.lock_with_cancel(true, cancel);
    let result = (|| -> Result<i32> {
        let guard = home?;
        ensure!(
            identity(p)? == initial,
            "The profile changed before sign-in."
        );
        runtime::check()?;
        ensure!(!cancel.is_some_and(probe::cancelled), "Cancelled.");
        p.link_config(app)?;
        let mut cmd = Command::new(&app.binary);
        p.configure(&mut cmd);
        if options.is_empty() {
            login::incognito(&mut cmd, action, name, cancel)?;
        } else {
            let rc = runtime::code(
                cmd.arg("login")
                    .args(options)
                    .status()
                    .context("Could not launch Codex login")?,
            );
            if rc != 0 {
                eprintln!("Sign-in failed for account {name}.");
                return Ok(rc);
            }
        }
        signed_in = true;
        ensure!(
            p.same_home(&guard),
            "Profile changed during sign-in. Check the account list."
        );
        if panel.is_none() && options.is_empty() {
            eprintln!("Signed in to account {name}.");
        }
        // A different identity may now own this home. Do not reuse the
        // previous user's card if the next check cannot reach Codex.
        card::forget(&p.dir).context("Signed in, but the old card could not be cleared.")?;
        if !adding {
            let mut restart = Command::new(&app.binary);
            p.configure(&mut restart);
            let (rc, _) = runtime::capture(
                restart.args(["app-server", "daemon", "restart"]),
                Duration::from_secs(20),
            )
            .context("Signed in, but the Codex daemon could not restart.")?;
            if rc != 0 {
                if panel.is_none() {
                    eprintln!("Signed in to account {name}, but the daemon restart failed.");
                }
                return Ok(rc);
            }
        }
        Ok(0)
    })();
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    if !signed_in && adding && identity(p).ok() == Some(initial) {
        let _home = p.lock_home(true)?;
        ensure!(
            identity(p)? == initial,
            "Profile changed. Unfinished sign-in kept in place."
        );
        let backup = archive::unfinished(&app.base, p)?;
        if panel.is_none() {
            eprintln!(
                "Unfinished profile saved at {}. You can retry.",
                backup.display()
            );
        }
    }
    probe::invalidate(app)?;
    drop(lease);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_order() {
        let mut names = ["work10", "3", "21", "work2", "1"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["1", "3", "21", "work2", "work10"]);
    }
}
