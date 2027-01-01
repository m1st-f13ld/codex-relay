//! Match new events to the active, root CLI conversation in this directory.
//! Never use a message string, an old limit, or a background task as a signal.
use super::model::Selection;
use crate::{
    App,
    activity::{self, Lease},
    folders, history, operations,
    profiles::{self, Profile},
    runtime::{self, now},
    sessions::{self, Conversation},
};
use anyhow::{Result, ensure};
use chrono::DateTime;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process,
};

fn timestamp(v: &Value) -> Option<f64> {
    let dt = DateTime::parse_from_rfc3339(v.as_str()?.trim()).ok()?;
    Some(dt.timestamp_millis() as f64 / 1000.)
}
fn owners(locks: &Path) -> HashMap<String, Value> {
    runtime::read_small(&locks.join(".session-owners"), 4 * 1024 * 1024)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn remember(locks: &Path, id: &str) -> Result<()> {
    let _guard = runtime::mutex(locks, ".owners.lock")?;
    let mut recent = owners(locks);
    let ts = now();
    recent.retain(|_, v| v["ts"].as_f64().is_some_and(|n| ts - n < 86400.));
    recent.insert(id.into(), json!({"pid":process::id(),"ts":ts}));
    runtime::write_private(&locks.join(".session-owners"), serde_json::to_vec(&recent)?)
}

#[derive(Default, Debug)]
pub struct Events {
    pub limit: bool,
    pub user: bool,
    parent: Option<String>,
    pub turn: bool,
    pub resumed: bool,
}
impl Events {
    fn add(&mut self, record: &Value, work: &mut operations::Operations) {
        work.observe(record);
        if let Some((text, _)) = history::user_input(record) {
            if !self.user {
                self.parent = sessions::parent(&text);
            }
            self.user = true;
            self.turn = true;
            self.limit = false;
        } else if record["type"] == "event_msg" && record["payload"]["type"] == "task_started" {
            self.turn = true;
            self.limit = false;
        } else if operations::limit(record) {
            self.limit = true;
        } else if operations::resumed(record) {
            self.resumed = true;
        }
    }
    fn read(
        path: &Path,
        offset: &mut u64,
        start: f64,
        finished: bool,
        work: &mut operations::Operations,
        mut observe: impl FnMut(&Value),
    ) -> io::Result<Self> {
        let mut log = sessions::open_log(path)?;
        log.seek(SeekFrom::Start(*offset))?;
        let mut result = Events::default();
        let mut buf = vec![];
        loop {
            let n = sessions::line(&mut log, &mut buf, sessions::RECORD_LIMIT)?;
            if n == 0 {
                break;
            }
            // Keep the start of an unfinished record for the next read.
            if !finished && !buf.is_empty() && buf.last() != Some(&b'\n') {
                break;
            }
            *offset += n as u64;
            if let Ok(record) = serde_json::from_slice::<Value>(&buf)
                && (record["timestamp"].is_null()
                    || timestamp(&record["timestamp"]).is_some_and(|n| n >= start - 2.))
            {
                observe(&record);
                result.add(&record, work);
            }
        }
        Ok(result)
    }
}

struct FileState {
    ino: u64,
    initial: (u64, i64, i64),
    len: u64,
    offset: u64,
}
impl FileState {
    fn snapshot(m: &fs::Metadata) -> Self {
        Self {
            ino: m.ino(),
            initial: (m.len(), m.mtime(), m.mtime_nsec()),
            len: m.len(),
            offset: m.len(),
        }
    }
    fn unchanged(&self, m: &fs::Metadata) -> bool {
        m.is_file() && self.ino == m.ino() && self.initial == (m.len(), m.mtime(), m.mtime_nsec())
    }
}

pub struct Watch<'a> {
    profile: &'a Profile,
    home: Option<(u64, u64)>,
    cwd: &'a Path,
    locks: &'a Path,
    folders: Option<folders::Index>,
    source: Option<&'a str>,
    original: Option<(&'a Path, Option<FileState>)>,
    lease: &'a Lease,
    start: f64,
    files: HashMap<PathBuf, FileState>,
    ignored: HashSet<String>,
    interactive: bool,
    writer: bool,
    pub tracked: Option<Conversation>,
    pub switched: bool,
    pub saw_user: bool,
    count_handoff: bool,
    pub selection: Selection,
    fresh: bool,
    pub work: operations::Operations,
}

impl<'a> Watch<'a> {
    // An empty user-message field isn't proof that startup failed. Even
    // metadata, a partial record or a write to a native resume rules out
    // replay. Recheck the original snapshot after the reconnect countdown.
    pub(super) fn check_retry(&self) -> Result<()> {
        ensure!(
            self.untouched(),
            "Local history or profile changed. Stopped reconnecting to avoid repeating work."
        );
        Ok(())
    }

    fn untouched(&self) -> bool {
        if self.fresh
            || self.switched
            || self.saw_user
            || self.work.active()
            || !self
                .home
                .is_some_and(|home| profiles::identity(self.profile).ok() == Some(home))
        {
            return false;
        }
        if let Some((path, original)) = &self.original
            && !original
                .as_ref()
                .is_some_and(|old| path.symlink_metadata().is_ok_and(|m| old.unchanged(&m)))
        {
            return false;
        }
        let files = sessions::rollouts(&self.profile.dir, None, 0.);
        files.len() == self.files.len()
            && files
                .iter()
                .all(|(path, m)| self.files.get(path).is_some_and(|old| old.unchanged(m)))
    }

    pub fn continuation(&self) -> Option<&Conversation> {
        let item = self.tracked.as_ref()?;
        (self.fresh && !self.switched && item.parent.as_deref() == Some(self.source?))
            .then_some(item)
    }

    pub fn begin(
        profile: &'a Profile,
        cwd: &'a Path,
        app: &'a App,
        lease: &'a Lease,
        source: Option<&'a Conversation>,
        native: bool,
        interactive: bool,
    ) -> Result<Self> {
        let files: HashMap<_, _> = sessions::rollouts(&profile.dir, None, 0.)
            .into_iter()
            .map(|(path, m)| (path, FileState::snapshot(&m)))
            .collect();
        let start = now();
        let mut tracked = source.filter(|_| native).cloned();
        if let Some(item) = &mut tracked {
            let mut file = sessions::open_log(&item.path)?;
            if !files.contains_key(&item.path)
                || !sessions::read_meta(&mut file, false).is_some_and(|(id, dir, _)| {
                    id == item.id && dir == item.original && item.cwd == cwd
                })
            {
                invalid!("The conversation changed before it could be opened.")
            }
            item.modified = start;
        }
        let ignored = activity::open(&activity::entries(&app.locks, false));
        let watch = Self {
            profile,
            home: profiles::identity(profile).ok(),
            cwd,
            locks: &app.locks,
            folders: folders::Index::load(app).ok(),
            source: source.map(|item| item.id.as_str()),
            original: source.filter(|_| !native).map(|item| {
                let state = item
                    .path
                    .symlink_metadata()
                    .ok()
                    .map(|m| FileState::snapshot(&m));
                (item.path.as_path(), state)
            }),
            lease,
            start,
            files,
            ignored,
            interactive,
            tracked,
            writer: false,
            switched: false,
            saw_user: false,
            count_handoff: !native && source.is_some_and(|s| s.account != profile.name),
            selection: Selection::default(),
            fresh: false,
            work: operations::Operations::default(),
        };
        watch.publish()?;
        Ok(watch)
    }
    fn publish(&self) -> Result<()> {
        let session = self.tracked.as_ref();
        self.lease.publish(json!({"account":self.profile.name,"profile_dir":self.profile.dir,
            "cwd":self.cwd,"session_id":session.map(|r|&r.id),"rollout_path":session.map(|r|&r.path),"source_session_id":self.source}))?;
        if let Some(item) = session {
            let _ = remember(self.locks, &item.id);
        }
        Ok(())
    }
    fn writer(&self, id: &str) -> bool {
        self.profile
            .dir
            .join("thread-writer-locks")
            .join(format!("{id}.lock"))
            .is_file()
    }
    fn discover(&mut self, finished: bool) -> Result<()> {
        if let Some(row) = &self.tracked {
            self.writer |= self.writer(&row.id);
            if let Ok(m) = row.path.symlink_metadata()
                && let Some(old) = self.files.get_mut(&row.path)
            {
                row_check(old, &m)?;
                let modified = sessions::modified(&m);
                old.len = m.len();
                let item = self.tracked.as_mut().unwrap();
                item.modified = item.modified.max(modified);
            }
        }
        let mut candidate = None;
        let mut newest = self
            .tracked
            .as_ref()
            .map_or(self.start - 2., |r| r.modified);
        let mut blocked = None;
        for (path, m) in sessions::rollouts(&self.profile.dir, None, self.start - 2.) {
            if self.tracked.as_ref().is_some_and(|r| r.path == path) {
                continue;
            }
            let previous = self.files.get(&path);
            let old = previous.is_some();
            let mut offset = previous.map_or(0, |s| s.len);
            if m.len() <= offset || previous.is_some_and(|s| s.ino != m.ino()) {
                continue;
            }
            let Some((id, original, meta)) = sessions::open_log(&path)
                .ok()
                .and_then(|mut f| sessions::metadata(&mut f, true))
            else {
                continue;
            };
            let dir = if old {
                // A native /resume may have selected a pre-rename rollout.
                let Some(dir) = self.folders.as_ref().and_then(|f| f.lookup(&id, &original)) else {
                    continue;
                };
                dir
            } else {
                runtime::resolve(&original, Path::new("/"))
            };
            if dir != self.cwd || !sessions::matches_file(&path, &id) {
                continue;
            }
            // A separate exec can have the newest log and a writer lock in
            // this same project. An explicitly resumed exec is read directly.
            if self.interactive && meta["source"] == "exec" {
                continue;
            }
            let locked = blocked.get_or_insert_with(|| {
                let entries = activity::entries(self.locks, false);
                self.ignored.extend(activity::open(&entries));
                self.ignored
                    .extend(owners(self.locks).into_iter().filter_map(|(key, value)| {
                        let pid = value["pid"].as_u64()?;
                        (pid > 0
                            && pid != process::id() as u64
                            && value["ts"].as_f64()? >= self.start - 2.)
                            .then_some(key)
                    }));
                entries
            });
            if self.ignored.contains(&id) || locked.iter().any(|e| e.rollout == path) {
                continue;
            }
            let modified = sessions::modified(&m);
            if modified <= newest {
                continue;
            }
            if old {
                let events = Events::read(
                    &path,
                    &mut offset,
                    self.start.max(newest - 0.5),
                    finished,
                    &mut operations::Operations::default(),
                    |_| {},
                )?;
                if !events.turn {
                    continue;
                }
            } else if timestamp(&meta["timestamp"]).is_some_and(|n| n < self.start - 2.) {
                continue;
            }
            if !finished && self.writer && !self.writer(&id) {
                continue;
            }
            newest = modified;
            self.files.entry(path.clone()).or_insert_with(|| FileState {
                offset: 0,
                ..FileState::snapshot(&m)
            });
            self.fresh = !old;
            candidate = Some(Conversation {
                id,
                account: self.profile.name.clone(),
                account_label: self.profile.label().to_owned(),
                original,
                cwd: dir,
                path,
                title: String::new(),
                chain: Default::default(),
                modified,
                non_interactive: meta["source"] == "exec",
                parent: None,
            });
        }
        if let Some(row) = candidate {
            self.writer |= self.writer(&row.id);
            self.switched |= self.tracked.is_some();
            self.tracked = Some(row);
            self.work = operations::Operations::default();
            self.saw_user = false;
            self.selection = Selection::default();
            self.publish()?;
        }
        Ok(())
    }
    pub fn poll(&mut self, finished: bool) -> Result<Events> {
        self.discover(finished)?;
        self.read(finished)
    }
    pub fn read(&mut self, finished: bool) -> Result<Events> {
        let Some(item) = &self.tracked else {
            return Ok(Events::default());
        };
        let state = self.files.get_mut(&item.path).unwrap();
        let m = item.path.symlink_metadata()?;
        row_check(state, &m)?;
        if m.len() == state.offset {
            return Ok(Events::default());
        }
        let events = Events::read(
            &item.path,
            &mut state.offset,
            self.start,
            finished,
            &mut self.work,
            |record| self.selection.observe(record, &item.id),
        )?;
        if events.user && !self.saw_user && self.fresh {
            self.tracked.as_mut().unwrap().parent = events.parent.clone();
        }
        self.saw_user |= events.user;
        if self.count_handoff && self.continuation().is_some() {
            self.count_handoff = false;
            let _ = activity::handoffs::record(self.locks);
        }
        Ok(events)
    }
}
fn row_check(old: &FileState, m: &fs::Metadata) -> Result<()> {
    anyhow::ensure!(
        m.is_file() && old.ino == m.ino() && m.len() >= old.offset,
        "Local conversation changed."
    );
    Ok(())
}
