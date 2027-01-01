//! Display metadata lives with the home, including while it is archived.
//! Never use a saved field to decide whether a profile can run a client.
use crate::{
    probe::{Row, State},
    runtime, ui,
};
use serde::{Deserialize, Serialize};
use std::{io::Write, os::unix::fs::MetadataExt, path::Path};

const FILE: &str = ".relay-card.json";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub email: String,
    pub plan: String,
    pub last_success: Option<i64>,
}

pub fn address(value: &str) -> bool {
    let Some((name, host)) = value.split_once('@') else {
        return false;
    };
    !name.is_empty()
        && !host.is_empty()
        && !host.contains('@')
        && value.len() <= 254
        && !value.chars().any(char::is_whitespace)
        && ui::clean(value) == value
}

fn plan(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

pub fn read(dir: &Path) -> Option<Card> {
    let path = dir.join(FILE);
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let card: Card = serde_json::from_slice(&runtime::read_small(&path, 4096).ok()?).ok()?;
    (address(&card.email)
        && plan(&card.plan)
        && card
            .last_success
            .is_none_or(|t| (1..=runtime::now() as i64).contains(&t)))
    .then_some(card)
}

pub fn forget(dir: &Path) -> std::io::Result<()> {
    runtime::remove(&dir.join(FILE))
}

fn write(dir: &Path, card: &Card) -> anyhow::Result<()> {
    // Do not create or chmod a Codex home. In particular, a late probe must
    // never recreate a directory after an archive.
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&serde_json::to_vec(card)?)?;
    temp.persist(dir.join(FILE))?;
    Ok(())
}

// Called with the home locked, before the probe releases its snapshot.
pub fn remember(row: &mut Row) {
    let dir = &row.profile.dir;
    if row.status == State::Api {
        let _ = forget(dir);
        row.email.clear();
        return;
    }
    let previous = read(dir);
    if !plan(&row.plan) {
        row.plan = "-".into();
    }
    if !address(&row.email) {
        let missing = row.email.is_empty();
        row.email.clear();
        // A response with a new, invalid address must never expose the
        // preceding user's details or copy the malformed value.
        if !missing || row.status == State::Ok || row.status.limited() {
            let _ = forget(dir);
            return;
        }
        if let Some(card) = previous {
            row.email = card.email;
            row.plan = card.plan;
            row.last_success = card.last_success;
            row.remembered = true;
        }
        return;
    }
    let same = previous
        .as_ref()
        .filter(|c| c.email.eq_ignore_ascii_case(&row.email));
    if row.plan == "-"
        && let Some(old) = same
        && old.plan != "-"
    {
        row.plan.clone_from(&old.plan);
        row.remembered = true;
    }
    row.last_success = if (row.verified() || row.status.limited())
        && (row.primary.is_some() || row.secondary.is_some())
    {
        Some(runtime::now() as i64)
    } else {
        same.and_then(|old| old.last_success)
    };
    let card = Card {
        email: row.email.clone(),
        plan: row.plan.clone(),
        last_success: row.last_success,
    };
    if previous.as_ref() != Some(&card) {
        let _ = write(dir, &card);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::sample;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn only_allowlisted_fields_follow_the_home_and_the_current_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let mut first = sample("2", 2., 3.);
        first.profile.dir = tmp.path().into();
        remember(&mut first);
        let path = tmp.path().join(FILE);
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.as_object().unwrap().len(), 3);
        assert_eq!(saved["email"], first.email);
        assert_eq!(saved["plan"], first.plan);
        assert!(saved["last_success"].is_number());

        let mut offline = Row::new(first.profile.clone(), State::Login);
        remember(&mut offline);
        assert!(offline.remembered && !offline.verified());
        assert_eq!(offline.last_success, first.last_success);
        assert_eq!(offline.email, first.email);
        assert!(
            !serde_json::to_string(&offline)
                .unwrap()
                .contains("example.org")
        );

        let mut second = Row::new(first.profile.clone(), State::Network);
        second.email = "second+tag@example.org".into();
        remember(&mut second);
        assert_eq!(second.last_success, None);
        assert_eq!(second.plan, "-");
        assert_eq!(read(tmp.path()).unwrap().email, second.email);
        remember(&mut Row::new(first.profile, State::Api));
        assert!(!path.exists());
    }

    #[test]
    fn an_untrusted_address_or_link_is_never_used_for_copy() {
        let home = tempfile::tempdir().unwrap();
        let other = home.path().join("other");
        fs::write(&other, "untouched").unwrap();
        symlink(&other, home.path().join(FILE)).unwrap();
        assert!(read(home.path()).is_none());
        let mut r = sample("1", 0., 0.);
        r.profile.dir = home.path().into();
        remember(&mut r);
        assert_eq!(fs::read_to_string(&other).unwrap(), "untouched");
        for bad in [
            "",
            "a@",
            "@b",
            "one@two@three",
            "a@b\n",
            "a b@c",
            "a\u{202e}@b",
            "a\x1b@b",
        ] {
            assert!(!address(bad));
        }
        r.email = "a\x07@b".into();
        remember(&mut r);
        assert!(r.email.is_empty() && read(home.path()).is_none());
    }
}
