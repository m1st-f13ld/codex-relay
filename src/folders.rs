//! Reconnect existing conversations to a renamed directory. Keep the original
//! rollout (including byte offsets for forks) and Codex's own database intact.
use crate::{App, args, runtime, sessions};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const FOLDER: &str = ".relay-folders";
const INDEX: &str = "index-v1.json";
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const USAGE: &str = "Usage: codex-relay --relocate OLD NEW";

pub fn help() -> Result<i32> {
    println!(
        "{USAGE}\n\nRun after moving a project. OLD must be absent and NEW must be a directory.\nOnly the local Relay index changes. No files are moved and no chat is started."
    );
    Ok(0)
}

pub fn command(args: &[String]) -> Result<i32> {
    if matches!(args, [flag] if matches!(flag.as_str(), "-h" | "--help")) {
        return help();
    }
    let [old, new] = args else {
        invalid!("{USAGE}")
    };
    if [old, new]
        .iter()
        .any(|s| s.is_empty() || s.starts_with('-'))
    {
        invalid!("{USAGE}")
    }
    let base = env::current_dir()?;
    let old = runtime::resolve(Path::new(old), &base);
    let new = runtime::resolve(Path::new(new), &base);
    let app = App::new(args::accounts_dir())?;
    let count = record(&app, &old, &new)?;
    if count == 0 {
        invalid!("No matching conversations to reconnect. Check both folder names.")
    }
    println!(
        "Local conversations reconnected in {} — {count}.",
        crate::ui::clean(&new.to_string_lossy())
    );
    Ok(0)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}
impl From<&fs::Metadata> for Identity {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Move {
    original: PathBuf,
    current: PathBuf,
    identity: Identity,
}

// Scope each move to existing IDs. A different project can later reuse the
// old name, and new conversations there must stay separate.
#[derive(Default, Serialize, Deserialize)]
pub struct Index(BTreeMap<String, Move>);

impl Index {
    pub fn load(app: &App) -> Result<Self> {
        let dir = app.base.join(FOLDER);
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_dir(), "Unexpected Relay folder index directory."),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        }
        match runtime::read_small(&dir.join(INDEX), MAX_BYTES) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Invalid Relay folder index"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("Could not read the Relay folder index"),
        }
    }

    pub fn lookup(&self, id: &str, original: &Path) -> Option<PathBuf> {
        let Some(entry) = self.0.get(id).filter(|e| e.original == original) else {
            return Some(runtime::resolve(original, Path::new("/")));
        };
        let path = &entry.current;
        if !path.is_absolute() {
            return None;
        }
        // Keep missing entries visible in the picker and eligible for another
        // move. Never send a chat to a replacement directory or symlink.
        match path.symlink_metadata() {
            Ok(m) if m.is_dir() && Identity::from(&m) == entry.identity => Some(path.clone()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(path.clone()),
            _ => None,
        }
    }

    // Headers contain the canonical working directory at the time of handoff.
    // Only a registered move allows a different folder in a saved header.
    pub fn snapshot_folder<'a>(&self, item: &'a sessions::Conversation) -> &'a Path {
        if self
            .0
            .get(&item.id)
            .is_some_and(|entry| entry.original == item.original && entry.current == item.cwd)
        {
            &item.original
        } else {
            &item.cwd
        }
    }
}

fn record(app: &App, old: &Path, new: &Path) -> Result<usize> {
    if !matches!(old.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        invalid!("The old folder must be absent. Check its previous path.")
    }
    if !new.is_dir() || new.parent().is_none() {
        invalid!("Choose an existing project folder as the destination.")
    }
    let _guard = runtime::mutex(&app.locks, ".folders.lock")?;
    let mut index = Index::load(app)?;
    let mut count = 0;
    for profile in app.catalog()? {
        for (path, _) in sessions::rollouts(&profile.dir, None, 0.) {
            let Some((id, original, _)) = sessions::open_log(&path)
                .ok()
                .and_then(|mut f| sessions::read_meta(&mut f, false))
            else {
                continue;
            };
            if !sessions::matches_file(&path, &id) {
                continue;
            }
            let Some(current) = index.lookup(&id, &original) else {
                continue;
            };
            let Ok(suffix) = current.strip_prefix(old) else {
                continue;
            };
            let target = new.join(suffix);
            // A symlink inside a project must not redirect a nested chat.
            let Ok(current) = target.canonicalize() else {
                continue;
            };
            if current != target || !current.is_dir() {
                continue;
            }
            let identity = Identity::from(&current.metadata()?);
            index.0.insert(
                id,
                Move {
                    original,
                    current,
                    identity,
                },
            );
            count += 1;
        }
    }
    runtime::check()?;
    if count > 0 {
        let data = serde_json::to_vec(&index)?;
        ensure!(
            data.len() as u64 <= MAX_BYTES,
            "Relay folder index is too large."
        );
        runtime::write_private(&app.base.join(FOLDER).join(INDEX), data)?;
    }
    Ok(count)
}

// Keep the directory itself open while Codex runs. The process's current
// directory can be a different one when using -C or the project picker.
pub struct Directory(File);

impl Directory {
    pub fn open(cwd: &Path) -> io::Result<Self> {
        File::open(cwd).map(Self)
    }

    pub fn matches(&self, path: &Path) -> bool {
        self.0.metadata().is_ok_and(|original| {
            path.symlink_metadata()
                .is_ok_and(|m| m.is_dir() && Identity::from(&m) == Identity::from(&original))
        })
    }

    pub fn moved(&self, app: &App, cwd: &Path) -> Result<Option<PathBuf>> {
        if self.matches(cwd) {
            return Ok(None);
        }
        let new = self.path().and_then(|path| path.canonicalize()).context(
            "Project unavailable. Use codex-relay --relocate OLD NEW after restoring it.",
        )?;
        ensure!(self.matches(&new), "The project changed during the move.");
        record(app, cwd, &new)?;
        Ok(Some(new))
    }

    #[cfg(target_os = "macos")]
    fn path(&self) -> io::Result<PathBuf> {
        use std::os::{fd::AsRawFd, unix::ffi::OsStringExt};
        let mut bytes = vec![0u8; libc::PATH_MAX as usize];
        // F_GETPATH writes a NUL-terminated path into a PATH_MAX-byte buffer.
        if unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_GETPATH, bytes.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        bytes.truncate(bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len()));
        Ok(std::ffi::OsString::from_vec(bytes).into())
    }

    #[cfg(not(target_os = "macos"))]
    fn path(&self) -> io::Result<PathBuf> {
        use std::os::fd::AsRawFd;
        fs::read_link(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }
}
