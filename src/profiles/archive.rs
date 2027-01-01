//! An archive bucket contains exactly one Codex home. Old buckets have only
//! the timestamp and key in their name. New ones add a small optional receipt.
use super::{Profile, daemon, identity, idle};
use crate::{
    App, config,
    probe::{self, SignInIssue, State},
    runtime,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const RECEIPT: &str = ".relay-archive.json";
const DATE: &str = "%Y%m%d-%H%M%S";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Manual,
    Revoked,
    Expired,
    Reused,
    SignIn,
    Deactivated,
    Unfinished,
    Unknown,
}

impl Reason {
    pub fn from_status(status: State, issue: Option<SignInIssue>) -> Self {
        match (status, issue) {
            (State::Deactivated, _) => Self::Deactivated,
            (State::Login, Some(SignInIssue::Revoked)) => Self::Revoked,
            (State::Login, Some(SignInIssue::Expired)) => Self::Expired,
            (State::Login, Some(SignInIssue::Reused)) => Self::Reused,
            (State::Login, _) => Self::SignIn,
            _ => Self::Manual,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Revoked => "Session revoked",
            Self::Expired => "Session expired",
            Self::Reused => "Refresh token already used",
            Self::SignIn => "Sign-in required",
            Self::Deactivated => "Deactivated",
            Self::Unfinished => "Unfinished sign-in",
            Self::Unknown => "No reason saved",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    label: String,
    reason: Reason,
}

#[derive(Clone)]
pub struct Candidate {
    pub profile: Profile,
    original: (u64, u64),
    pub reason: Reason,
}

impl Candidate {
    pub fn new(profile: Profile, reason: Reason) -> Result<Self> {
        if profile.is_default {
            invalid!("Account 1 is protected. Relay cannot archive ~/.codex.")
        }
        if profile.dir.is_symlink() {
            invalid!("This profile is a link. No changes were made.")
        }
        if !profile.exists() {
            invalid!("Account '{}' not found.", profile.label())
        }
        Ok(Self {
            original: identity(&profile)?,
            profile,
            reason,
        })
    }

    fn validate(&self, catalog: &[Profile]) -> Result<()> {
        if !catalog.contains(&self.profile) || identity(&self.profile).ok() != Some(self.original) {
            invalid!("Profile or number changed during confirmation. Check the list and try again.")
        }
        Ok(())
    }
}

fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    // fs::rename may silently replace an empty destination directory.
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both strings are NUL-terminated and outlive this call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn prepare(base: &Path, p: &Profile, reason: Reason) -> Result<tempfile::TempDir> {
    let dir = base.join(".archive");
    runtime::private_dir(&dir)?;
    let tag = if reason == Reason::Unfinished {
        "unfinished-"
    } else {
        ""
    };
    let prefix = format!("{tag}{}-{}-", p.name, Local::now().format(DATE));
    let bucket = tempfile::Builder::new().prefix(&prefix).tempdir_in(dir)?;
    let meta = Receipt {
        label: p.label().to_owned(),
        reason,
    };
    runtime::write_private(&bucket.path().join(RECEIPT), serde_json::to_vec(&meta)?)?;
    Ok(bucket)
}

// Never give a TempDir destructor ownership of user data. If a rollback is
// obstructed, keep that entire bucket available in the archive.
fn move_into(bucket: tempfile::TempDir, p: &Profile) -> Result<PathBuf> {
    let dest = bucket.keep().join(p.dir.file_name().unwrap());
    if let Err(e) = rename_new(&p.dir, &dest) {
        retire(&dest);
        return Err(e.into());
    }
    Ok(dest)
}

fn retire(home: &Path) {
    let bucket = home.parent().unwrap();
    let _ = runtime::remove(&bucket.join(RECEIPT));
    let _ = fs::remove_dir(bucket);
}

pub(super) fn unfinished(base: &Path, p: &Profile) -> Result<PathBuf> {
    move_into(prepare(base, p, Reason::Unfinished)?, p)
}

pub fn save(
    app: &App,
    items: &[Candidate],
    expected: Option<&probe::Inventory>,
) -> Result<Vec<PathBuf>> {
    ensure!(!items.is_empty(), "No profiles selected.");
    let profiles: Vec<_> = items.iter().map(|c| c.profile.clone()).collect();
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    let check = || -> Result<()> {
        runtime::check()?;
        if expected.is_some_and(|s| s.changed(app)) {
            invalid!("Accounts changed. Check the selection and try again.")
        }
        let catalog = app.catalog()?;
        for (i, item) in items.iter().enumerate() {
            ensure!(!profiles[..i].contains(&item.profile), "Duplicate profile.");
            item.validate(&catalog)?;
        }
        idle(app, &profiles)
    };
    check()?;
    let _homes = profiles
        .iter()
        .map(|p| p.lock_home(true))
        .collect::<Result<Vec<_>>>()?;
    for item in items {
        runtime::check()?;
        ensure!(
            identity(&item.profile)? == item.original,
            "The profile changed. No folders moved."
        );
        daemon::stop(app, &item.profile)?;
    }
    check()?;
    let buckets = items
        .iter()
        .map(|c| prepare(&app.base, &c.profile, c.reason))
        .collect::<Result<Vec<_>>>()?;
    probe::invalidate(app)?;
    commit(items, buckets)
}

fn commit(items: &[Candidate], buckets: Vec<tempfile::TempDir>) -> Result<Vec<PathBuf>> {
    ensure!(
        items.len() == buckets.len(),
        "Archive preparation incomplete."
    );
    let mut moved = Vec::new();
    for (item, bucket) in items.iter().zip(buckets) {
        let step = (|| {
            runtime::check()?;
            ensure!(
                identity(&item.profile)? == item.original,
                "The profile changed."
            );
            move_into(bucket, &item.profile)
        })();
        match step {
            Ok(path) => moved.push(path),
            Err(e) => {
                let mut kept = 0;
                for (home, original) in moved.iter().zip(items).rev() {
                    if rename_new(home, &original.profile.dir).is_ok() {
                        retire(home);
                    } else {
                        kept += 1;
                    }
                }
                if kept > 0 {
                    bail!(
                        "Archive interrupted. {kept} profile(s) remain in the archive. Check both lists."
                    )
                }
                return Err(e.context("Archive interrupted. Profiles kept in the active list."));
            }
        }
    }
    Ok(moved)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub bucket: String,
    pub legacy: bool,
    pub label: String,
    pub reason: Reason,
    pub at: NaiveDateTime,
    pub home: Profile,
    bucket_id: (u64, u64),
    home_id: (u64, u64),
}

fn parse(app: &App, bucket: &Path) -> Option<Entry> {
    let m = bucket.symlink_metadata().ok()?;
    if !m.is_dir() || m.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let name = bucket.file_name()?.to_str()?;
    let (prefix, suffix) = name.rsplit_once('-')?;
    if suffix.len() != 6 || !suffix.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let (prefix, time) = prefix.rsplit_once('-')?;
    let (tag, date) = prefix.rsplit_once('-')?;
    let at = NaiveDateTime::parse_from_str(&format!("{date}-{time}"), DATE).ok()?;
    // Resolve only an exact stable key. Never treat a user supplied path or a
    // number from the current table as the directory to restore.
    let find = |key: &str| {
        let mut p = app.by_key(key).ok()?;
        if p.is_default {
            return None;
        }
        p.dir = bucket.join(p.dir.file_name()?);
        let id = identity(&p).ok()?;
        Some((p, id))
    };
    let (home, home_id, unfinished) =
        match (find(tag), tag.strip_prefix("unfinished-").and_then(find)) {
            (Some((p, id)), None) => (p, id, false),
            (None, Some((p, id))) => (p, id, true),
            _ => return None,
        };
    let receipt = runtime::read_small(&bucket.join(RECEIPT), 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok())
        .filter(|r| {
            r.label == home.name
                || (config::digits(&home.name)
                    && r.label
                        .parse::<u64>()
                        .is_ok_and(|n| n >= 2 && n.to_string() == r.label))
        });
    let legacy = receipt.is_none();
    let label = receipt
        .as_ref()
        .map_or_else(|| home.name.clone(), |r| r.label.clone());
    let reason = if unfinished {
        Reason::Unfinished
    } else {
        receipt.map_or(Reason::Unknown, |r| r.reason)
    };
    Some(Entry {
        bucket: name.to_owned(),
        legacy,
        at,
        label,
        reason,
        home,
        bucket_id: (m.dev(), m.ino()),
        home_id,
    })
}

fn check_root(dir: &Path) -> Result<bool> {
    match dir.symlink_metadata() {
        Ok(m) => {
            ensure!(
                m.is_dir() && m.uid() == unsafe { libc::getuid() },
                "Invalid archive directory."
            );
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub fn list(app: &App) -> Result<Vec<Entry>> {
    let dir = app.base.join(".archive");
    if !check_root(&dir)? {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if item.file_type()?.is_dir()
            && let Some(e) = parse(app, &item.path())
        {
            entries.push(e);
        }
    }
    entries.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then_with(|| super::natural(&a.label, &b.label))
            .then_with(|| a.bucket.cmp(&b.bucket))
    });
    Ok(entries)
}

impl Entry {
    // A pre-1.7 bucket records only a stable key. A compact list number
    // cannot be reconstructed from it once other profiles have moved.
    pub fn display_label(&self) -> String {
        if self.legacy && config::digits(&self.label) {
            format!("Key {}", self.label)
        } else {
            self.label.clone()
        }
    }

    pub fn validate(&self, app: &App) -> Result<()> {
        let root = app.base.join(".archive");
        ensure!(
            check_root(&root)? && parse(app, &root.join(&self.bucket)).as_ref() == Some(self),
            "Archive changed. Refresh and try again."
        );
        Ok(())
    }
}

pub fn restore(app: &App, entry: &Entry) -> Result<Profile> {
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    runtime::check()?;
    ensure!(
        entry.reason != Reason::Unfinished,
        "Unfinished sign-in. Use A to add a new profile."
    );
    entry.validate(app)?;
    let dest = app.by_key(&entry.home.name)?;
    ensure!(
        !dest.is_default && !dest.dir.is_symlink() && !dest.dir.try_exists()?,
        "Original folder is occupied. Nothing was replaced."
    );
    let _home = entry.home.lock_home(true)?;
    idle(app, std::slice::from_ref(&dest))?;
    entry.validate(app)?;
    runtime::check()?;
    probe::invalidate(app)?;
    rename_new(&entry.home.dir, &dest.dir).context("Restore failed. The archive was kept.")?;
    retire(&entry.home.dir);
    app.catalog()?
        .into_iter()
        .find(|p| p.name == dest.name)
        .context("Restored. Refresh the account list.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn later_collision_rolls_back_earlier_moves_and_preserves_both_original_homes() {
        let base = tempfile::tempdir().unwrap();
        let items = ["work", "home"].map(|name| {
            let dir = base.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("chat"), name).unwrap();
            Candidate::new(
                Profile {
                    name: name.into(),
                    dir,
                    is_default: false,
                    number: None,
                },
                Reason::Manual,
            )
            .unwrap()
        });
        let buckets: Vec<_> = items
            .iter()
            .map(|c| prepare(base.path(), &c.profile, c.reason).unwrap())
            .collect();
        // Even an empty directory that appeared after preparation belongs to someone else.
        let occupied = buckets[1].path().join("home");
        fs::create_dir(&occupied).unwrap();
        let before = occupied.metadata().unwrap().ino();
        assert!(commit(&items, buckets).is_err());
        assert_eq!(occupied.metadata().unwrap().ino(), before);
        for item in items {
            assert_eq!(identity(&item.profile).unwrap(), item.original);
            assert_eq!(
                fs::read_to_string(item.profile.dir.join("chat")).unwrap(),
                item.profile.name
            );
        }
    }
}
