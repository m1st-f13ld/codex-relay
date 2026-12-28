//! Local, optional display metadata. The Codex account RPC gives us a plan
//! and an email, but a quota reset is not a subscription end date.
use crate::runtime;
use chrono::NaiveDate;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Subscriptions(HashMap<String, NaiveDate>);

impl Subscriptions {
    pub fn read() -> Self {
        let file = runtime::home().join(".config/codex-relay/paid-until.json");
        runtime::read_small(&file, 128 * 1024)
            .map(|bytes| Self::parse(&bytes))
            .unwrap_or_default()
    }

    fn parse(bytes: &[u8]) -> Self {
        let Ok(serde_json::Value::Object(entries)) = serde_json::from_slice(bytes) else {
            return Self::default();
        };
        Self(
            entries
                .into_iter()
                .filter_map(|(email, value)| {
                    let value = value.as_str()?;
                    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
                    (email.contains('@') && date.to_string() == value && value.len() == 10)
                        .then(|| (email.trim().to_ascii_lowercase(), date))
                })
                .collect(),
        )
    }

    pub fn lookup(&self, email: &str, today: NaiveDate) -> Option<Term> {
        let date = self.0.get(&email.trim().to_ascii_lowercase())?;
        let days = (*date - today).num_days();
        Some(Term {
            date: date.format("%d %b %Y").to_string(),
            left: match days {
                ..0 => "past".into(),
                0 => "today".into(),
                1 => "1 day".into(),
                _ => format!("{days} days"),
            },
            soon: days <= 3,
        })
    }
}

pub(super) struct Term {
    pub date: String,
    pub left: String,
    pub soon: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_identity_and_counts_local_calendar_days() {
        let dates = Subscriptions::parse(
            br#"{
            "Alice@example.org": "2028-02-29", "1": "2028-03-01",
            "bad@example.org": "2027-02-29", "also@example.org": 123
        }"#,
        );
        let today = NaiveDate::from_ymd_opt(2028, 2, 28).unwrap();
        for key in [
            "1",
            "",
            "other@example.org",
            "bad@example.org",
            "also@example.org",
        ] {
            assert!(dates.lookup(key, today).is_none());
        }
        let lookup = |d| dates.lookup("alice@example.org", d).unwrap();
        assert_eq!(lookup(today).date, "29 Feb 2028");
        assert_eq!(lookup(today).left, "1 day");
        assert!(lookup(today).soon);
        assert_eq!(lookup(today.succ_opt().unwrap()).left, "today");
        assert_eq!(lookup(today + chrono::Days::new(2)).left, "past");
        assert!(!lookup(today - chrono::Days::new(3)).soon);
    }
}
