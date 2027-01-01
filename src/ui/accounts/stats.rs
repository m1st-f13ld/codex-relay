//! Aggregates use fresh quota windows only. Plans can have different absolute
//! allowances, so percentages describe profiles, never tokens or messages.
use super::{Availability, Period, Row, State, duration, timestamp};

#[derive(Default)]
struct Quota {
    points: f64,
    count: usize,
}
impl Quota {
    fn value(&self) -> String {
        if self.count == 0 {
            return "—".to_owned();
        }
        format!(
            "{:.2} of {} {}   ·   {:.0}% avg",
            self.points / 100.,
            self.count,
            if self.count == 1 { "window" } else { "windows" },
            self.points / self.count as f64
        )
    }
}

#[derive(Default)]
pub(super) struct Stats {
    total: usize,
    ready: usize,
    busy: usize,
    reserved: usize,
    limited: usize,
    sign_in: usize,
    deactivated: usize,
    left: [Quota; 2],
    next: Option<(f64, String, &'static str)>,
}

impl Stats {
    pub fn calculate(rows: &[Row], live: &Availability, ts: f64) -> Self {
        let mut result = Self {
            total: rows.len(),
            ..Default::default()
        };
        for row in rows {
            let ready = row.verified()
                && live.ready.iter().any(|k| k == row.name())
                && !live.busy.contains_key(row.name())
                && !live.reserved.contains(row.name());
            if ready {
                result.ready += 1;
            } else if live.busy.contains_key(row.name()) {
                result.busy += 1;
            } else if live.reserved.contains(row.name()) {
                result.reserved += 1;
            } else if row.status.limited() {
                result.limited += 1;
            } else if row.status == State::Login {
                result.sign_in += 1;
            } else if row.status == State::Deactivated {
                result.deactivated += 1;
            }
            if !row.verified() && !row.status.limited() {
                continue;
            }
            for (i, window) in [row.primary, row.secondary].into_iter().enumerate() {
                let Some(w) = window else { continue };
                if w.reset().is_some_and(|r| r <= ts) {
                    continue;
                }
                if ready {
                    result.left[i].points += 100. - w.used_percent;
                    result.left[i].count += 1;
                }
                if let Some(at) = w.reset()
                    && result.next.as_ref().is_none_or(|(old, ..)| at < *old)
                    && !Period::new(window, i == 1, ts).local.is_empty()
                {
                    result.next = Some((at, row.profile.label().to_owned(), ["5h", "week"][i]));
                }
            }
        }
        result
    }

    pub fn lines(&self, ts: f64, switches: Option<usize>) -> Vec<String> {
        let next = self.next.as_ref().map_or_else(
            || "—".to_owned(),
            |(time, label, window)| {
                format!(
                    "{}  ·  {}  ·  account {label} ({window})",
                    duration(time - ts),
                    timestamp(Some(*time as i64))
                )
            },
        );
        let other = self.total
            - self.ready
            - self.busy
            - self.reserved
            - self.limited
            - self.sign_in
            - self.deactivated;
        vec![
            format!(
                "{} ready of {}   ·   {} busy   ·   {} reserved   ·   {} limited",
                self.ready, self.total, self.busy, self.reserved, self.limited
            ),
            format!(
                "Sign-in required {}   ·   Deactivated {}   ·   Other {}",
                self.sign_in, self.deactivated, other
            ),
            String::new(),
            "Ready profiles only".into(),
            format!("5h left      {}", self.left[0].value()),
            format!("Week left    {}", self.left[1].value()),
            "One full window per checked profile. Plans can differ.".into(),
            String::new(),
            format!("Next reset   {next}"),
            format!(
                "Handoffs in 24h   {}",
                switches.map_or_else(|| "—".into(), |n| n.to_string())
            ),
            "Only continuations observed by Relay 1.7 or later count.".into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{State, sample};
    #[test]
    fn excludes_busy_unverified_and_expired_windows_without_inventing_missing_ones() {
        let mut rows = [
            sample("1", 20., 40.),
            sample("2", 10., 90.),
            sample("3", 0., 0.),
            sample("4", 90., 10.),
            sample("5", 100., 3.),
            sample("6", 0., 20.),
        ];
        rows[0].primary.as_mut().unwrap().resets_at = Some(140.);
        rows[1].secondary = None;
        rows[3].status = State::Network;
        rows[3].primary.as_mut().unwrap().resets_at = Some(101.);
        rows[4].primary.as_mut().unwrap().resets_at = Some(109.);
        rows[5].primary.as_mut().unwrap().resets_at = Some(99.);
        let mut live = Availability {
            ready: ["1", "2", "6"].map(str::to_owned).into(),
            ..Default::default()
        };
        live.busy.insert("3".into(), "web".into());
        let stats = Stats::calculate(&rows, &live, 100.);
        assert_eq!(stats.left[0].points, 170.);
        assert_eq!(stats.left[1].points, 140.);
        assert_eq!(stats.left[1].count, 2);
        assert_eq!(stats.next.unwrap(), (109., "5".into(), "5h"));
    }
}
