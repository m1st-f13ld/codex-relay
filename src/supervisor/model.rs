//! Codex records the running turn and the settings for the next turn separately.
use crate::{
    args::Client,
    runtime,
    sessions::{self, Conversation},
};
use serde_json::{Value, json};
use std::{
    fs::Metadata,
    io::{BufRead, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choice {
    model: String,
    effort: Option<String>,
}

fn token(value: &Value) -> Option<String> {
    checked_token(value.as_str()?).map(str::to_owned)
}

fn checked_token(s: &str) -> Option<&str> {
    (s.len() <= 160
        && s.as_bytes().first()?.is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:/+".contains(&b)))
    .then_some(s)
}

// Keep settings across polls. Compaction can repeat the old turn_context
// long after /model changed the thread, even just before a limit.
#[derive(Debug, Default)]
pub(super) struct Selection {
    applied: Option<Choice>,
    turn: Option<Choice>,
    turn_id: Option<String>,
    first: Option<Choice>,
    first_turn: Option<Choice>,
    changed: bool,
}

impl Selection {
    pub(super) fn observe(&mut self, record: &Value, id: &str) {
        let p = &record["payload"];
        let (context, applied) = match record["type"].as_str() {
            Some("turn_context") => {
                self.turn_id = token(&p["turn_id"]);
                (p, false)
            }
            Some("event_msg")
                if p["type"] == "thread_settings_applied"
                    && p["thread_id"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(id)) =>
            {
                (&p["thread_settings"], true)
            }
            Some("event_msg") if p["type"] == "task_started" => {
                self.turn_id = token(&p["turn_id"]);
                return;
            }
            _ => return,
        };
        let Some(choice) = Choice::parse(context, applied) else {
            return;
        };
        if applied || self.applied.is_none() {
            let first = self.first.get_or_insert_with(|| choice.clone());
            self.changed |= first != &choice;
        }
        if applied {
            self.applied = Some(choice);
        } else {
            self.first_turn.get_or_insert_with(|| choice.clone());
            self.turn = Some(choice);
        }
    }

    pub(super) fn current(self) -> Option<Choice> {
        self.applied.or(self.turn)
    }

    // A receiving client can fall back to its own defaults. Don't propagate
    // that fallback to the next account. A later in-chat change still wins.
    pub(super) fn verify(&mut self, request: Requested<'_>, item: Option<&Conversation>) -> bool {
        let actual = self.first_turn.as_ref().or(self.first.as_ref());
        // An old log may lack a model while the user specified just an
        // effort. In that case accept the model the client actually chose.
        let Some(model) = request.model.or_else(|| actual.map(|c| c.model.as_str())) else {
            return true;
        };
        let expected = Choice {
            model: model.to_owned(),
            effort: request.effort.map(str::to_owned),
        };
        let mismatch = actual.is_some_and(|c| !expected.matches(c));
        if let Some(first) = actual.filter(|_| mismatch) {
            eprintln!(
                "Codex started the continuation with {} ({}). Relay requested {} ({}).",
                first.model,
                first.effort.as_deref().unwrap_or("default"),
                expected.model,
                expected.effort.as_deref().unwrap_or("default"),
            );
        }
        if !self.changed && self.first.as_ref().is_none_or(|c| !expected.matches(c)) {
            if let Some(item) = item
                && expected.remember(item).is_err()
            {
                eprintln!("Relay could not save the requested settings for a later resume.");
            }
            // With no recorded settings the launcher can reuse the original
            // flags verbatim. Only replace a recorded fallback here.
            if self.first.is_some() {
                self.applied = Some(expected);
            }
        }
        !mismatch
    }
}

impl Choice {
    fn parse(context: &Value, applied: bool) -> Option<Self> {
        let nested = &context["collaboration_mode"]["settings"];
        let model = token(&context["model"]).or_else(|| token(&nested["model"]))?;
        let effort = if applied {
            // A partial or malformed update must not erase a known choice.
            let value = context
                .get("reasoning_effort")
                .or_else(|| nested.get("reasoning_effort"))?;
            if value.is_null() {
                None
            } else {
                Some(token(value)?)
            }
        } else {
            token(&context["effort"])
                .or_else(|| token(&context["reasoning_effort"]))
                .or_else(|| token(&nested["reasoning_effort"]))
        };
        Some(Self { model, effort })
    }

    fn matches(&self, actual: &Self) -> bool {
        self.model == actual.model && (self.effort.is_none() || self.effort == actual.effort)
    }

    // Only needed when a continuation failed to record the requested choice.
    // A new turn, /model, or a replacement log invalidates the recovery entry.
    fn recovery(id: &str) -> PathBuf {
        runtime::home()
            .join(".config/codex-relay/restore")
            .join(format!("{id}.json"))
    }

    fn stamp(meta: &Metadata) -> Value {
        json!([
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        ])
    }

    fn remember(&self, item: &Conversation) -> anyhow::Result<()> {
        let meta = sessions::open_log(&item.path)?.get_ref().metadata()?;
        let data =
            json!({"stamp":Self::stamp(&meta),"model":self.model,"reasoning_effort":self.effort});
        runtime::write_private(&Self::recovery(&item.id), serde_json::to_vec(&data)?)
    }

    pub(super) fn has_effort(&self) -> bool {
        self.effort.is_some()
    }

    pub(super) fn saved(item: &Conversation) -> Option<Self> {
        let mut log = sessions::open_log(&item.path).ok()?;
        let (id, cwd, _) = sessions::read_meta(&mut log, false)?;
        if id != item.id || cwd != item.original || !sessions::matches_file(&item.path, &id) {
            return None;
        }
        let next = runtime::home()
            .join(".config/codex-relay/next")
            .join(format!("{id}.json"));
        let next = runtime::read_small(&next, 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let meta = log.get_ref().metadata().ok()?;
        let recovery = runtime::read_small(&Self::recovery(&id), 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|obj| obj["stamp"] == Self::stamp(&meta))
            .and_then(|obj| Self::parse(&obj, true));
        if recovery.is_some() && next.is_none() {
            return recovery;
        }
        // Search backwards in windows. Keep the newest entry of each kind
        // even when a long tool result separates settings from the last turn.
        let mut end = meta.len();
        let mut buf = Vec::new();
        let mut latest = Selection::default();
        while end > 0 {
            let start = end.saturating_sub(256 * 1024);
            log.seek(SeekFrom::Start(start.saturating_sub(1))).ok()?;
            if start > 0 {
                log.by_ref().take(end - start + 1).skip_until(b'\n').ok()?;
            }
            let mut offset = log.stream_position().ok()?;
            let mut window = Selection::default();
            while offset < end {
                let n = sessions::line(&mut log, &mut buf, sessions::RECORD_LIMIT).ok()?;
                if n == 0 {
                    break;
                }
                offset += n as u64;
                if std::str::from_utf8(&buf).ok().is_some_and(|s| {
                    s.contains("\"turn_context\"")
                        || s.contains("\"thread_settings_applied\"")
                        || next.is_some() && s.contains("\"task_started\"")
                }) && let Ok(record) = serde_json::from_slice(&buf)
                {
                    window.observe(&record, &id);
                }
            }
            latest.applied = latest.applied.or(window.applied);
            latest.turn = latest.turn.or(window.turn);
            latest.turn_id = latest.turn_id.or(window.turn_id);
            if latest.applied.is_some() && (next.is_none() || latest.turn_id.is_some()) {
                break;
            }
            end = start;
        }
        let mut choice = recovery.or(latest.applied).or(latest.turn)?;
        if let (Some(next), Some(turn)) = (next, latest.turn_id)
            && next["turn_id"] == turn
            && let Some(effort) = token(&next["effort"])
        {
            choice.effort = Some(effort);
        }
        Some(choice)
    }
}

// Keep the settings actually requested, including explicit CLI overrides.
// A caller can specify either field independently of the saved conversation.
pub(super) struct Requested<'a> {
    model: Option<&'a str>,
    effort: Option<&'a str>,
}

impl<'a> Requested<'a> {
    pub(super) fn configure(
        saved: Option<&'a Choice>,
        argv: &mut Vec<String>,
        cli: &'a Client,
        live: bool,
    ) -> Option<Self> {
        if !live && cli.has_any(&["-p", "--profile", "--ignore-user-config"]) {
            return None;
        }
        let mut prefix = vec![];
        let mut model = cli.model_override.as_deref();
        let mut effort = cli.effort_override.as_deref();
        if let Some(choice) = saved
            && (live || !cli.has_any(&["-m", "--model", "config:model"]))
        {
            model = Some(&choice.model);
            prefix.extend(["-m".to_owned(), choice.model.clone()]);
        }
        if let Some(level) = saved.and_then(|c| c.effort.as_deref())
            && (live || !cli.has_any(&["config:model_reasoning_effort"]))
        {
            effort = Some(level);
            prefix.extend([
                "-c".to_owned(),
                format!("model_reasoning_effort={}", serde_json::json!(level)),
            ]);
        }
        argv.splice(..0, prefix);
        // Preserve complex config values for Codex without trying to
        // interpret them or writing a guessed recovery entry.
        let model = match model {
            Some(value) => Some(checked_token(value)?),
            None => None,
        };
        let effort = match effort {
            Some(value) => Some(checked_token(value)?),
            None => None,
        };
        (model.is_some() || effort.is_some()).then_some(Self { model, effort })
    }
}
