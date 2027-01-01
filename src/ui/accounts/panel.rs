//! Measure terminal cells before styling. The layout includes off-screen rows
//! so that selecting a profile never moves the columns.
use super::{Account, Cursor, Instant, View, clip};
use crate::ui;
use codex_relay::cinder::{
    ease,
    screen::{caption_light, mix},
};
use unicode_width::UnicodeWidthStr;

const PAPER: u32 = 0xffffff;
const WHITE: u32 = 0xf7f7ff;
pub(super) const TEXT: u32 = 0xd8dde5;
pub(super) const DIM: u32 = 0x979ead;
const FAINT: u32 = 0x6c7483;
const RULE: u32 = 0x303641;
pub(super) const GREEN: u32 = 0xb8ea56;
pub(super) const YELLOW: u32 = 0xffc14d;
pub(super) const RED: u32 = 0xff636b;
pub(super) const SILVER: u32 = 0xb2bac6;
const BRAND: &str = "codex-relay";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Palette {
    Plain,
    Basic,
    Rgb,
}

impl Palette {
    pub fn detect() -> Self {
        if !ui::color() {
            Self::Plain
        } else if ui::truecolor() {
            Self::Rgb
        } else {
            Self::Basic
        }
    }
    pub fn paint(self, s: &str, rgb: u32, bold: bool) -> String {
        if self == Self::Plain || s.is_empty() {
            return s.to_owned();
        }
        let style = if self == Self::Rgb {
            format!("38;2;{};{};{}", rgb >> 16, (rgb >> 8) & 255, rgb & 255)
        } else {
            match rgb {
                RED => "31",
                YELLOW => "33",
                GREEN => "32",
                DIM | FAINT | RULE | SILVER => "2",
                _ => "39",
            }
            .into()
        };
        let weight = if bold { "1;" } else { "" };
        format!("\x1b[{weight}{style}m{s}\x1b[0m")
    }
    fn tab(self, s: &str, active: bool) -> String {
        if !active {
            self.paint(s, DIM, false)
        } else if self == Self::Plain {
            format!("[{s}]")
        } else {
            format!("\x1b[4m{}", self.paint(s, PAPER, true))
        }
    }
}

#[derive(Default)]
pub(super) struct Wave {
    start: Option<Instant>,
    slots: Vec<String>,
}

impl Wave {
    pub fn update(&mut self, view: &View) {
        let mut active = false;
        if view.ink == Palette::Rgb {
            for row in view.rows.iter().filter(|r| r.status == "RETRYING") {
                active = true;
                if !self.slots.contains(&row.profile.name) {
                    self.slots.push(row.profile.name.clone());
                }
            }
        }
        if active {
            self.start.get_or_insert_with(Instant::now);
        } else {
            self.start = None;
            self.slots.clear();
        }
    }
    pub fn active(&self) -> bool {
        self.start.is_some()
    }
    fn caption(&self, id: &str, s: &str, visible: usize, bold: bool) -> String {
        let age = self.start.unwrap().elapsed().as_secs_f32();
        let slot = self.slots.iter().position(|n| n == id).unwrap_or(0);
        let phase = (age - slot as f32 * 0.085).rem_euclid(4.);
        let soft = (visible.saturating_sub(1) as f32 / 6.).min(1.);
        let fade = ease(0., 0.18, age);
        let mut out = String::new();
        for (i, letter) in s.char_indices() {
            let light = caption_light(phase, s.len(), i, soft);
            out += &Palette::Rgb.paint(&letter.to_string(), mix(0, light, fade), bold);
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Id,
    Status,
    Project,
    Plan,
    Email,
    Paid,
    Short,
    ShortReset,
    Week,
    WeekReset,
}
use Col::*;

impl Col {
    fn label(self, c: &Cursor, compact: bool) -> &'static str {
        match self {
            Id => "ID",
            Status => "STATUS",
            Project => "PROJECT",
            Plan => "PLAN",
            Email => "EMAIL",
            Paid if c.days => "DAYS LEFT",
            Paid => "PAID UNTIL",
            Short if compact => "5H",
            Week if compact => "WEEK",
            ShortReset | WeekReset if compact => "RESET",
            Short => "5H LEFT",
            Week => "WEEK LEFT",
            ShortReset | WeekReset if c.dates => "RESET AT",
            ShortReset | WeekReset => "RESET IN",
        }
    }
    fn value<'a>(self, a: &'a Account, c: &Cursor) -> &'a str {
        match self {
            Id => &a.id,
            Status => a.status,
            Project => &a.project,
            Plan => &a.plan,
            Email => &a.email,
            Paid => a
                .paid
                .as_ref()
                .map_or("—", |p| if c.days { &p.left } else { &p.date }),
            Short => &a.short.left,
            Week => &a.week.left,
            ShortReset => a.short.reset(c.dates),
            WeekReset => a.week.reset(c.dates),
        }
    }
    fn style(self, a: &Account, chosen: bool) -> (u32, bool) {
        match self {
            Id => (if chosen { PAPER } else { TEXT }, chosen),
            Status => (a.tint, chosen),
            Paid if a.paid.is_none() => (FAINT, false),
            Paid if a.paid.as_ref().is_some_and(|p| p.soon) => (YELLOW, chosen),
            ShortReset | WeekReset => (if chosen { TEXT } else { DIM }, false),
            Short | Week => {
                let period = if self == Short { &a.short } else { &a.week };
                (period.tint, chosen || matches!(period.tint, RED | YELLOW))
            }
            _ => (
                if chosen || self == Project {
                    WHITE
                } else {
                    TEXT
                },
                self == Paid && chosen,
            ),
        }
    }
}

struct Layout<'a> {
    cursor: &'a Cursor,
    ink: Palette,
    fields: Vec<(Col, usize)>,
    width: usize,
    gap: usize,
    bars: usize,
    interactive: bool,
    compact: bool,
}

impl<'a> Layout<'a> {
    fn new(v: &View, c: &'a Cursor, space: usize, interactive: bool) -> Self {
        let marker = if interactive { 2 } else { 0 };
        let bars = if c.bars && !c.accounts && !c.dates && space >= 65 {
            if space >= 77 { 6 } else { 4 }
        } else {
            0
        };
        let layouts: &[(&[Col], bool)] = if c.accounts {
            &[
                (&[Id, Status, Plan, Email, Paid], false),
                (&[Id, Status, Email, Paid], false),
                (&[Id, Status, Plan, Paid], false),
                (&[Id, Status, Paid], false),
                (&[Id, Status], false),
            ]
        } else {
            &[
                (
                    &[Id, Status, Project, Short, ShortReset, Week, WeekReset],
                    false,
                ),
                (&[Id, Status, Short, ShortReset, Week, WeekReset], false),
                (&[Id, Status, Short, ShortReset, Week, WeekReset], true),
                (&[Id, Status, Project, Short, Week], false),
                (&[Id, Status, Short, Week], false),
                (&[Id, Status, Short, Week], true),
                (&[Id, Status], false),
            ]
        };
        let project = v.rows.iter().any(|a| !a.project.is_empty());
        for &(layout, compact) in layouts {
            let mut fields = Vec::new();
            for &col in layout {
                if !project && col == Project {
                    continue;
                }
                let mut width = v
                    .rows
                    .iter()
                    .map(|r| col.value(r, c).width() + usize::from(col == Email && r.remembered))
                    .fold(col.label(c, compact).len(), usize::max);
                match col {
                    Id => width = width.min((space / 4).clamp(3, 18)),
                    Paid => width = width.max(11),
                    Short | Week if bars > 0 => width = width.max(6 + bars),
                    _ => {}
                }
                fields.push((col, width));
            }
            let mut body = marker + fields.iter().map(|f| f.1).sum::<usize>();
            let gaps = fields.len() - 1;
            // Only shorten wide text fields when doing so saves the column.
            for (key, min) in [(Email, 14), (Project, 7)] {
                if let Some((_, w)) = fields.iter_mut().find(|f| f.0 == key) {
                    let trim = (body + gaps)
                        .saturating_sub(space)
                        .min(w.saturating_sub(min));
                    *w -= trim;
                    body -= trim;
                }
            }
            if body + gaps > space {
                if layout.len() > 2 {
                    continue;
                }
                let room = space.saturating_sub(marker);
                fields[0].1 = fields[0].1.min(room);
                let remaining = room.saturating_sub(fields[0].1 + 1);
                if remaining == 0 {
                    fields.truncate(1);
                } else {
                    fields[1].1 = remaining;
                }
            }
            let fit = space.saturating_sub(body) / gaps;
            let gap = if interactive && fit >= 5 {
                3
            } else {
                fit.clamp(1, 2)
            };
            return Self {
                cursor: c,
                ink: v.ink,
                fields,
                width: (body + gaps * gap).min(space),
                gap,
                bars,
                interactive,
                compact,
            };
        }
        unreachable!()
    }

    fn line(&self, row: Option<&Account>, chosen: bool, wave: &Wave, visible: usize) -> String {
        let mut out = String::new();
        if self.interactive {
            if row.is_some_and(|a| self.cursor.marked.contains(&a.profile.name)) {
                out += &self
                    .ink
                    .paint(if chosen { ">+" } else { " +" }, YELLOW, true);
            } else if !chosen {
                out += "  ";
            } else if self.ink == Palette::Plain {
                out += "> ";
            } else {
                out += &self.ink.paint("› ", PAPER, true);
            }
        }
        for (i, &(col, w)) in self.fields.iter().enumerate() {
            if i > 0 {
                out += &" ".repeat(self.gap);
            }
            let raw = row.map_or_else(
                || col.label(self.cursor, self.compact),
                |a| col.value(a, self.cursor),
            );
            let saved;
            let raw = if col == Email && row.is_some_and(|a| a.remembered) && raw != "-" {
                saved = format!("~{raw}");
                &saved
            } else {
                raw
            };
            let value = clip(
                if self.interactive && raw == "-" {
                    "—"
                } else {
                    raw
                },
                w,
            );
            let (mut tone, bold) = row.map_or((DIM, true), |a| col.style(a, chosen));
            let space = w.saturating_sub(value.width());
            let right = matches!(col, Id | Paid);
            if right {
                out += &" ".repeat(space);
            }
            if let Some(a) = row
                && col == Status
                && a.status == "RETRYING"
                && wave.active()
            {
                out += &wave.caption(&a.profile.name, &value, visible, bold);
            } else {
                if matches!(col, Short | Week) && value == "100%" && self.ink == Palette::Rgb {
                    tone = mix(GREEN, WHITE, 0.18);
                }
                out += &self.ink.paint(&value, tone, bold);
            }
            if right {
                continue;
            }
            if self.bars > 0
                && matches!(col, Short | Week)
                && let Some(n) = value
                    .strip_suffix('%')
                    .and_then(|n| n.parse::<usize>().ok())
            {
                out += &" ".repeat(space - self.bars);
                let fill = (n * self.bars + 50) / 100;
                for k in 1..=fill {
                    let color = if self.ink == Palette::Rgb {
                        mix(RULE, tone, 0.38 + 0.56 * k as f32 / fill as f32)
                    } else {
                        tone
                    };
                    out += &self.ink.paint("━", color, false);
                }
                out += &self.ink.paint(&"─".repeat(self.bars - fill), RULE, false);
            } else {
                out += &" ".repeat(space);
            }
        }
        out.trim_end().to_owned()
    }
}

impl View {
    pub(super) fn plain(&self, width: usize) -> Vec<String> {
        let cursor = Cursor::default();
        let layout = Layout::new(self, &cursor, width, false);
        let wave = Wave::default();
        std::iter::once(None)
            .chain(self.rows.iter().map(Some))
            .map(|row| layout.line(row, false, &wave, 0))
            .collect()
    }

    fn title(&self, c: &Cursor, width: usize, age: u64) -> String {
        let (mut out, used) = if c.detail {
            let text = clip(
                &format!("Account {}", self.rows[c.index].id.trim_start_matches('*')),
                width,
            );
            (self.ink.paint(&text, PAPER, true), text.width())
        } else {
            let used = 18 + usize::from(self.ink == Palette::Plain) * 2;
            if width < used {
                return self.ink.paint(
                    &clip(if c.accounts { "Accounts" } else { "Limits" }, width),
                    PAPER,
                    true,
                );
            }
            (
                self.ink.tab("Limits", !c.accounts)
                    + "    "
                    + &self.ink.tab("Accounts", c.accounts),
                used,
            )
        };
        let n = self.rows.len().to_string();
        let time = if age < 60 {
            format!("{age}s")
        } else {
            format!("{}m", age / 60)
        };
        let checked = format!("Checked {time} ago   ·   ");
        let suffix = if self.rows.len() == 1 {
            " profile"
        } else {
            " profiles"
        };
        let mut room = width.saturating_sub(used + n.len() + suffix.len());
        if room >= 2 {
            if !self.pending && room >= checked.width() + 3 {
                room -= checked.width();
                out += &" ".repeat(room);
                out += &self.ink.paint(&checked, DIM, false);
            } else {
                out += &" ".repeat(room);
            }
            out += &self.ink.paint(&n, WHITE, true);
            out += &self.ink.paint(suffix, DIM, false);
        }
        out
    }

    fn summary_line(&self, width: usize) -> String {
        let brand = width >= BRAND.len() + 2 + self.summary.width();
        let room = if brand {
            width - BRAND.len() - 2
        } else {
            width
        };
        let label = clip(&self.summary, room);
        let mut used = label.width();
        let mut line = self.ink.paint(&label, PAPER, true);
        let needed = self
            .counts
            .iter()
            .map(|(s, _)| s.width() + 3)
            .sum::<usize>();
        let wide = needed + used <= room;
        for (i, (s, tone)) in self.counts.iter().enumerate() {
            let sep = if !wide {
                "  "
            } else if i == 0 {
                "   "
            } else {
                " · "
            };
            used += sep.width() + s.width();
            if used > room {
                used -= sep.width() + s.width();
                break;
            }
            line += &self.ink.paint(sep, FAINT, false);
            line += &self.ink.paint(s, *tone, false);
        }
        if brand {
            line += &" ".repeat(width - used - BRAND.len());
            line += &self.ink.paint(BRAND, PAPER, true);
        }
        line
    }

    fn help(&self, c: &Cursor, width: usize, bars: bool) -> String {
        let enter = if self.ink == Palette::Plain {
            "Enter"
        } else {
            "↵"
        };
        let mut keys = vec![
            ("Tab", "view"),
            ("↑↓", "select"),
            (enter, if c.detail { "back" } else { "info" }),
        ];
        if !c.detail {
            let toggle = match (c.accounts, c.days, c.dates) {
                (true, false, _) => "days",
                (false, _, true) => "timers",
                _ => "dates",
            };
            keys.push(("w", toggle));
            if bars {
                keys.push(("b", "bars"));
            }
        }
        if self.unresolved {
            keys.extend([("r", "retry"), ("R", "all")]);
        } else {
            keys.push(("r", "refresh"));
        }
        keys.push(("?", "keys"));
        keys.push(("q", "quit"));
        for hide in ["↑↓", "b", enter, "Tab", "R", "r", "w", "?"] {
            let len = keys
                .iter()
                .map(|(key, desc)| key.width() + desc.len() + 3)
                .sum::<usize>()
                - 2;
            if len <= width {
                break;
            }
            keys.retain(|(key, _)| *key != hide);
        }
        if width < 6 {
            return clip("q quit", width);
        }
        keys.iter()
            .map(|(key, desc)| {
                self.ink.paint(key, WHITE, true) + " " + &self.ink.paint(desc, DIM, false)
            })
            .collect::<Vec<_>>()
            .join("  ")
    }

    pub(super) fn frame(
        &self,
        width: usize,
        height: usize,
        c: &Cursor,
        age: u64,
        wave: &Wave,
    ) -> Vec<String> {
        let available = width.saturating_sub(1).min(94);
        if height < 4 || available < 8 {
            return [BRAND, "Enlarge window", "q quit"]
                .iter()
                .take(height)
                .map(|s| clip(s, width))
                .collect();
        }
        let table = Layout::new(self, c, available, true);
        let w = if c.detail {
            74.min(available)
        } else {
            table.width.max(62).min(available)
        };
        let rule = self.ink.paint(&"─".repeat(w), RULE, false);
        let mut lines = vec![self.title(c, w, age)];
        let mut tail = Vec::new();
        if height >= 7 {
            tail.push(rule.clone());
            tail.push(self.summary_line(w));
        }
        if !c.flash.is_empty() || !c.marked.is_empty() {
            let message = if !c.flash.is_empty() {
                c.flash.clone()
            } else {
                format!(
                    "{} marked   ·   D archive marked   ·   Esc clear",
                    c.marked.len()
                )
            };
            if (7..10).contains(&height) {
                tail.pop();
            }
            tail.push(self.ink.paint(&clip(&message, w), YELLOW, true));
        } else if height >= 9 && (!self.notice.is_empty() || self.previous.is_some()) {
            let mut msg = self.notice.clone();
            if let Some(time) = &self.previous {
                let hint = format!("~ last known at {time}");
                if msg.is_empty() || msg.width() + hint.width() + 5 > w {
                    msg = hint;
                } else {
                    msg += "  ·  ";
                    msg += &hint;
                }
            }
            tail.push(self.ink.paint(
                &clip(&msg, w),
                if self.pending { SILVER } else { YELLOW },
                false,
            ));
        }
        if height >= 12 && (height >= self.rows.len() + tail.len() + 5 || c.detail || c.accounts) {
            let mut keys = vec![
                ("L", "login"),
                ("A", "add"),
                ("D", "archive"),
                ("Z", "archive list"),
                ("E", "copy"),
                ("S", "stats"),
            ];
            while keys
                .iter()
                .map(|(k, v)| k.len() + v.len() + 3)
                .sum::<usize>()
                > w + 2
            {
                keys.pop();
            }
            if !keys.is_empty() {
                tail.push(
                    keys.iter()
                        .map(|(k, v)| {
                            self.ink.paint(k, WHITE, true) + " " + &self.ink.paint(v, DIM, false)
                        })
                        .collect::<Vec<_>>()
                        .join("  "),
                );
            }
        }
        let bars = !c.accounts && !c.dates && available >= 65;
        tail.push(self.help(c, w, bars));
        let room = height.saturating_sub(tail.len());
        if c.detail {
            let details = self.rows[c.index].details(w, self.ink, c.accounts);
            if room >= details.len() + 2 {
                lines.push(String::new());
            }
            let n = room.saturating_sub(lines.len());
            let top = c.scroll.min(details.len().saturating_sub(n));
            if n < details.len()
                && let Some(help) = tail.last_mut()
            {
                let hint = if w >= 40 {
                    format!(
                        "PgUp/PgDn scroll   {}–{} / {}   Esc back",
                        top + 1,
                        top + n,
                        details.len()
                    )
                } else {
                    "PgUp/PgDn scroll   Esc back".into()
                };
                *help = self.ink.paint(&clip(&hint, w), TEXT, true);
            }
            lines.extend(details.into_iter().skip(top).take(n));
        } else if self.rows.is_empty() {
            lines.push(self.ink.paint(
                &clip("No profiles   ·   A add   ·   Z archive", w),
                DIM,
                false,
            ));
        } else {
            if room >= self.rows.len() + 4 || room >= 10 {
                lines.push(String::new());
            }
            lines.push(table.line(None, false, wave, 0));
            if room > lines.len() + 1 {
                lines.push(rule);
            }
            let count = room.saturating_sub(lines.len()).min(self.rows.len());
            let top = c
                .index
                .saturating_sub(count / 2)
                .min(self.rows.len() - count);
            let rows = &self.rows[top..top + count];
            let visible = rows.iter().filter(|a| a.status == "RETRYING").count();
            for (i, row) in rows.iter().enumerate() {
                lines.push(table.line(Some(row), i + top == c.index, wave, visible));
            }
        }
        if height >= 16 && lines.len() < room && tail.len() == 3 {
            tail.insert(2, String::new());
        }
        lines.truncate(room);
        lines.extend(tail);
        let indent = " ".repeat((width + 1 - w) / 2);
        let top = (height - lines.len()) / 2;
        std::iter::repeat_n(String::new(), top)
            .chain(lines.into_iter().map(|s| indent.clone() + &s))
            .collect()
    }
}
