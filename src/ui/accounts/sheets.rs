//! Overlay views share the table's colors and have their own scroll position.
use super::{DIM, GREEN, Palette, TEXT, YELLOW, added, archive, clip, timestamp};
use crate::profiles::card;
use unicode_width::UnicodeWidthStr;

pub const KEYS: &[&str] = &[
    "↑ ↓ / j k    Select a profile",
    "Tab / ← →    Limits and Accounts",
    "Enter        Account details / back",
    "L            Sign in again in Chrome Incognito",
    "A            Add the next numbered profile",
    "E            Copy email to the macOS clipboard",
    "Space        Mark / unmark for group archive",
    "D            Review and archive marked profiles or current row",
    "Z            Open the local archive",
    "U            Restore a profile from the archive",
    "S            Usage and handoffs",
    "w            Reset dates / days until renewal",
    "b            Percentage bars on Limits",
    "r / R        Retry unresolved checks / refresh all",
    "PgUp PgDn    Scroll details and help",
    "Esc          Back, clear marks or cancel sign-in",
    "q            Quit",
];

pub struct Sheet {
    pub title: String,
    pub rows: Vec<String>,
    pub hint: String,
    pub selected: Option<usize>,
}
impl Sheet {
    pub fn new(title: impl Into<String>, rows: Vec<String>, hint: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            rows,
            hint: hint.into(),
            selected: None,
        }
    }

    pub fn frame(self, width: usize, height: usize, ink: Palette, scroll: usize) -> Vec<String> {
        let w = width.saturating_sub(1).min(76);
        if height < 3 || w < 8 {
            return ["Enlarge window", "Esc back"]
                .iter()
                .take(height)
                .map(|s| clip(s, width))
                .collect();
        }
        let rows = if self.selected.is_some() {
            self.rows
        } else {
            self.rows.into_iter().flat_map(|s| wrap(s, w)).collect()
        };
        let rule = ink.paint(&"─".repeat(w), DIM, false);
        let rails = height >= 7;
        let body = height - 2 - usize::from(rails) * 2;
        let start = self
            .selected
            .map_or(scroll, |i| i.saturating_sub(body / 2))
            .min(rows.len().saturating_sub(body));
        let end = (start + body).min(rows.len());
        let pos = if rows.len() > body {
            format!("  {}–{end}/{}", start + 1, rows.len())
        } else {
            String::new()
        };
        let title = if pos.width() + 10 <= w {
            clip(&self.title, w - pos.width()) + &pos
        } else {
            clip(&self.title, w)
        };
        let mut lines = vec![ink.paint(&title, TEXT, true)];
        if rails {
            lines.push(rule.clone());
        }
        for (i, line) in rows.iter().enumerate().take(end).skip(start) {
            let chosen = self.selected == Some(i);
            let prefix = if chosen {
                "> "
            } else if self.selected.is_some() {
                "  "
            } else {
                ""
            };
            let text = clip(&(prefix.to_owned() + line), w);
            lines.push(ink.paint(&text, if chosen { GREEN } else { TEXT }, chosen));
        }
        if rails {
            lines.push(rule);
        }
        lines.push(ink.paint(&clip(&self.hint, w), YELLOW, true));
        let indent = " ".repeat((width + 1 - w) / 2);
        std::iter::repeat_n(String::new(), (height - lines.len()) / 2)
            .chain(lines.into_iter().map(|line| indent.clone() + &line))
            .collect()
    }
}

fn wrap(s: String, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut remaining = s.as_str();
    while remaining.width() > width {
        let mut end = 0;
        for (i, c) in remaining.char_indices() {
            let next = i + c.len_utf8();
            if remaining[..next].width() > width {
                break;
            }
            end = next;
        }
        if let Some(space) = remaining[..end].rfind(' ')
            && space > width / 2
        {
            end = space;
        }
        lines.push(remaining[..end].to_owned());
        remaining = remaining[end..].trim_start();
    }
    lines.push(remaining.to_owned());
    lines
}

#[derive(Default)]
pub struct Archive {
    pub items: Vec<archive::Entry>,
    pub index: usize,
    pub detail: bool,
}

impl Archive {
    pub fn sheet(&self, app: &crate::App, width: usize) -> Sheet {
        let Some(item) = self.items.get(self.index) else {
            return Sheet::new(
                "Archive",
                vec!["No archived profiles.".into()],
                "Esc back   r refresh",
            );
        };
        let restore = if item.reason == archive::Reason::Unfinished {
            "Incomplete · cannot restore"
        } else {
            "U restore"
        };
        if self.detail {
            if item.validate(app).is_err() {
                return Sheet::new(
                    "Archive changed",
                    vec!["Refresh before inspecting or restoring this profile.".into()],
                    "r refresh   Esc back",
                );
            }
            let mut rows = vec![
                format!("Archived    {}", item.at.format("%d %b %Y %H:%M:%S")),
                format!("Reason      {}", item.reason.label()),
                format!("Added       {}", added(&item.home)),
            ];
            if item.legacy && crate::config::digits(&item.label) {
                rows.push(
                    "Only the folder key is known. The old list number was not saved.".into(),
                );
            }
            if let Some(card) = card::read(&item.home.dir) {
                rows.push(format!("Saved email {}", card.email));
                rows.push(format!("Saved plan  {}", card.plan));
                rows.push(format!("Last OK     {}", timestamp(card.last_success)));
            }
            rows.push(format!("Folder      {}", item.bucket));
            if item.reason != archive::Reason::Unfinished {
                rows.push(
                    "Restore returns the original folder and chats. Numbers may shift.".into(),
                );
            }
            return Sheet::new(
                format!("Archived profile {}", item.display_label()),
                rows,
                format!("Esc back   {restore}   PgUp/PgDn scroll"),
            );
        }
        let unfinished = self
            .items
            .iter()
            .filter(|e| e.reason == archive::Reason::Unfinished)
            .count();
        let rows = self
            .items
            .iter()
            .map(|e| {
                let label = clip(&e.display_label(), if width < 48 { 7 } else { 16 });
                let date = if width >= 49 {
                    "%d %b %Y %H:%M"
                } else {
                    "%d %b"
                };
                format!("{label:>7}   {}   {}", e.at.format(date), e.reason.label())
            })
            .collect();
        let mut sheet = Sheet::new(
            format!(
                "Archive   ·   {} {}   ·   {unfinished} unfinished",
                self.items.len() - unfinished,
                if self.items.len() - unfinished == 1 {
                    "profile"
                } else {
                    "profiles"
                }
            ),
            rows,
            format!("{restore}   Esc back   Enter info   r refresh"),
        );
        sheet.selected = Some(self.index);
        sheet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sheets_fit_short_panes_and_multibyte_values() {
        for w in 0..90 {
            for h in [0, 1, 2, 3, 5, 7, 11, 27] {
                let lines = Sheet::new(
                    "Keys",
                    vec!["東京".repeat(32), "".into(), "A".repeat(120)],
                    "Esc back",
                )
                .frame(w, h, Palette::Plain, usize::MAX);
                assert!(lines.len() <= h && lines.iter().all(|line| line.width() <= w));
            }
        }
    }
}
