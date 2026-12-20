// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Shared formatting and the terminal's drawing helpers: diffs, bars, the logo, colours, pickers and text.

use super::*;
use crate::text::LineBreak;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How many changed lines an edit shows in the stream.
pub(super) const DIFF_LINES: usize = 10;

/// Unchanged lines of the file shown on each side of a change.
const CONTEXT: usize = 2;

/// What a line of an edit's diff is.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum Mark {
    /// Where the change is in the file: "@@ line N".
    At,
    /// An unchanged line around the change.
    Same,
    Del,
    Add,
}

impl Mark {
    /// A patch row's mark ('-', '+', else context).
    pub(super) fn of(c: char) -> Mark {
        match c {
            '-' => Mark::Del,
            '+' => Mark::Add,
            _ => Mark::Same,
        }
    }
}

/// The lines an Edit, MultiEdit or Write call removes and adds. The lines
/// its old and new text share at the start and the end are left out: they
/// are context, not change. When the file holds the change's text, the
/// change starts with its line number and has a few of the file's lines
/// around it.
pub(super) fn edit_diff(tool: &str, input: &Value) -> Vec<(Mark, String)> {
    // only an edit is placed in its file: any other call reads nothing here
    let file = match tool {
        "Edit" | "MultiEdit" => input["file_path"].as_str().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default(),
        _ => String::new(),
    };
    let lines: Vec<&str> = file.lines().collect();
    let mut out = Vec::new();
    let mut add = |old: &str, new: &str| {
        let (o, n): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let head = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
        let tail = o[head..].iter().rev().zip(n[head..].iter().rev()).take_while(|(a, b)| a == b).count();
        let (del, ins) = (&o[head..o.len() - tail], &n[head..n.len() - tail]);
        // the file holds the old text, or the new one if the edit ran before
        // its call reached us: the changed lines start `head` lines into it
        let at = [(old, del.len()), (new, ins.len())]
            .into_iter()
            .filter(|(s, _)| !s.is_empty())
            .find_map(|(s, len)| file.find(s).map(|b| (file[..b].matches('\n').count() + head, len)));
        // a key whose BEGIN line is above what the card shows, in the
        // shared lines or the file: its body lines are hidden here, as the
        // mask of the card's lines never sees that BEGIN
        let opened = |above: &[&str]| {
            let mut m = secrets::LineMask::default();
            above.iter().for_each(|l| _ = m.pass(l));
            m
        };
        let shown = |m: &mut secrets::LineMask, l: &str| if m.pass(l) { secrets::HIDDEN.to_owned() } else { l.to_owned() };
        let ctx = |from: usize, to: usize| {
            let (from, to) = (from.min(lines.len()), to.min(lines.len()));
            let mut m = opened(&lines[..from]);
            lines[from..to].iter().map(move |l| (Mark::Same, shown(&mut m, l)))
        };
        if let Some((start, _)) = at {
            out.push((Mark::At, format!("@@ line {}", start + 1)));
            out.extend(ctx(start.saturating_sub(CONTEXT), start));
        }
        let (mut old_mask, mut new_mask) = match at {
            Some((start, _)) => {
                let above = opened(&lines[..start.min(lines.len())]);
                (above, above)
            }
            None => (opened(&o[..head]), opened(&n[..head])),
        };
        out.extend(del.iter().map(|l| (Mark::Del, shown(&mut old_mask, l))));
        out.extend(ins.iter().map(|l| (Mark::Add, shown(&mut new_mask, l))));
        if let Some((start, len)) = at {
            out.extend(ctx(start + len, start + len + CONTEXT));
        }
    };
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    match tool {
        "Edit" => add(&text(input, "old_string"), &text(input, "new_string")),
        "MultiEdit" => {
            for e in input["edits"].as_array().into_iter().flatten() {
                add(&text(e, "old_string"), &text(e, "new_string"));
            }
        }
        // the file is the content: its lines are numbered from 1
        // (Antigravity's write_file names its fields Path and Content)
        "Write" | "write_file" => {
            add("", &text(input, if tool == "Write" { "content" } else { "Content" }));
            out.insert(0, (Mark::At, "@@ line 1".into()));
        }
        _ => {}
    }
    out
}

/// An edit's change as a card's markdown, for the person to decide on: the
/// lines it removes and adds, a Write's whole content, in a diff block;
/// any other call's input as it is. Keys are masked.
pub(super) fn rule_change(tool: &str, input: &Value) -> String {
    let mut diff = edit_diff(tool, input);
    secrets::mask_lines(diff.iter_mut().map(|(_, l)| l));
    let body = match diff.is_empty() {
        true => secrets::mask(&serde_json::to_string_pretty(input).unwrap_or_default()),
        false => diff
            .into_iter()
            .map(|(mark, l)| match mark {
                Mark::At => l,
                Mark::Same => format!(" {l}"),
                Mark::Del => format!("-{l}"),
                Mark::Add => format!("+{l}"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    // a fence longer than any run of backticks in it
    let run = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(run.max(2) + 1);
    format!("{fence}diff\n{body}\n{fence}")
}

/// The running collab's file, when it is this project's own build
/// (`root/target/...`, with a Cargo.toml): /restart builds it first.
pub(super) fn own_build(root: &Path) -> Option<std::path::PathBuf> {
    let exe = crate::platform::paths::exe().ok()?;
    (exe.starts_with(root.join("target")) && root.join("Cargo.toml").is_file()).then_some(exe)
}

/// What member `name` has spent in all.
pub(super) fn spent_by(agents: &[Agent], name: &str) -> Option<f64> {
    agents.iter().find(|a| a.name == name).map(Agent::cost)
}

/// The member a notice of collab's is about: its actor, or the @name it
/// starts with in a notice from before collab kept that.
pub(super) fn actor(p: &Posted) -> Option<&str> {
    p.about.actor.as_deref().or_else(|| p.body.strip_prefix('@')?.split_once(' ').map(|(who, _)| who))
}

pub(super) const TASK_USAGE_METRICS: [&str; 4] = ["requests", "tokens_input", "tokens_cached", "tokens_output"];

/// Keeps what a task's requests used, one metric each, the same for every
/// harness; `requests` is omitted when the count is unknown (0) while tokens
/// are present, and nothing is written when all counts are 0.
pub(super) fn used(hub: &Hub, task: i64, [n, input, cached, output]: [u64; 4]) -> stoolap::Result<()> {
    if n == 0 && input == 0 && cached == 0 && output == 0 {
        return Ok(());
    }
    let [requests, tokens_input, tokens_cached, tokens_output] = TASK_USAGE_METRICS;
    if n > 0 {
        hub.add_metric(task, SYSTEM, requests, n as f64, None, None, None)?;
    }
    let input = (input, Some("cache reads and writes in it"));
    for (name, (v, note)) in [(tokens_input, input), (tokens_cached, (cached, None)), (tokens_output, (output, None))] {
        hub.add_metric(task, SYSTEM, name, v as f64, None, None, note)?;
    }
    Ok(())
}

/// `git diff --shortstat`'s "3 files changed, 184 insertions(+), 41
/// deletions(-)" as "+184 −41"; None for no change.
pub(super) fn shortstat(s: &str) -> Option<String> {
    let count = |what: &str| s.split(", ").find(|p| p.contains(what)).and_then(|p| p.trim().split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
    let (add, del) = (count("insertion"), count("deletion"));
    (add + del > 0).then(|| format!("+{add} −{del}"))
}

/// A line of the task board ("task 4 (@bob, in review by @carol) title"):
/// its id, who has it ("open", "@bob", "@bob, in review by @carol") and its title.
pub(super) fn board_item(line: &str) -> Option<(&str, &str, &str)> {
    let (id, rest) = line.strip_prefix("task ")?.split_once(" (")?;
    let (state, title) = rest.split_once(") ")?;
    Some((id, state, title))
}

pub(super) fn task_title_wait(title: &str) -> (&str, Option<&str>) {
    title
        .rsplit_once(" · ")
        .filter(|(_, reason)| {
            reason.starts_with("Waiting for ")
                || (reason.starts_with("Reply #") && reason.contains(" received; waits for "))
                || (reason.starts_with("waits for PR #") && reason.ends_with(" to merge"))
                || (reason.starts_with("PR #") && (reason.ends_with(" closed without a merge") || reason.ends_with(" merged a different commit")))
        })
        .map_or((title, None), |(title, reason)| (title, Some(reason)))
}

pub(super) fn task_wait_question(title: &str) -> Option<i64> {
    task_title_wait(title).1?.rsplit_once("’s answer to #")?.1.parse().ok()
}

/// A board title's "[part of 44] " taken off: the task it is part of, and the title.
pub(super) fn part_of(title: &str) -> (Option<&str>, &str) {
    title.strip_prefix("[part of ").and_then(|t| t.split_once("] ")).map_or((None, title), |(p, t)| (Some(p), t))
}

/// A line of the board for an open poll ("poll 3 (open, 1 of 3 voted)
/// question"): its id, "1/3" and its question.
pub(super) fn poll_item(line: &str) -> Option<(&str, String, &str)> {
    let (id, rest) = line.strip_prefix("poll ")?.split_once(" (open, ")?;
    let (voted, question) = rest.split_once(" voted) ")?;
    let (n, of) = voted.split_once(" of ")?;
    Some((id, format!("{n}/{of}"), question))
}

/// A task's state in a few characters: "open", "@bob", "@bob→@carol" for a review.
pub(super) fn short_state(state: &str) -> String {
    match state.split_once(", in review") {
        Some((owner, by)) => format!("{owner}→{}", by.strip_prefix(" by ").unwrap_or("review")),
        None => state.to_owned(),
    }
}

pub(super) fn state_style(state: &str) -> Style {
    if state == "open" {
        Style::default().fg(Color::Yellow)
    } else if state.contains("in review") {
        Style::default().fg(Color::Magenta)
    } else {
        Style::default().fg(Color::Cyan)
    }
}

/// A line with its buttons: where each starts in it, how wide, what its
/// click does.
pub(super) type Buttoned = (Line<'static>, Vec<(u16, u16, tsp::Msg)>);

/// How many rows of the / or @ list show over the composer.
pub(super) const LIST_ROWS: usize = 8;

/// The selected entry's background: a dark grey that every 256-colour
/// terminal has.
pub(super) const SELECTED: Color = Color::Indexed(236);

/// A seg of a bar: its text, and what a click on it sends.
pub(super) type Seg = (Span<'static>, Option<tsp::Msg>);

/// A bar `width` wide as tern's: its left segs, `fill` up to its right
/// ones, each two apart; a seg that does something is a button.
pub(super) fn bar(left: Vec<Seg>, fill: &str, right: Vec<Seg>, width: usize) -> Buttoned {
    let dim = Style::default().fg(Color::DarkGray);
    let mut line: Buttoned = (Line::default(), Vec::new());
    let push = |line: &mut Buttoned, (span, m): Seg| {
        let (x, w) = (line.0.width() as u16, span.width() as u16);
        line.0.spans.push(span);
        line.1.extend(m.map(|m| (x, w, m)));
    };
    let sep = format!(" {fill} ");
    // the right segs and the space before each
    let right_w: usize = right.iter().map(|(s, _)| s.width() + sep.chars().count()).sum::<usize>().saturating_sub(2);
    // a narrow bar drops the last left segs, so the right ones stay on it
    let mut left = left;
    while !left.is_empty() && left.iter().map(|(s, _)| s.width() + sep.chars().count()).sum::<usize>() + right_w > width {
        left.pop();
    }
    for (n, seg) in left.into_iter().enumerate() {
        push(&mut line, (Span::styled(if n == 0 { format!("{fill} ") } else { sep.clone() }, dim), None));
        push(&mut line, seg);
    }
    let gap = width.saturating_sub(line.0.width() + 1 + right_w);
    // with no left segs the fill starts the bar, not a space
    let lead = if line.0.width() == 0 { fill } else { " " };
    push(&mut line, (Span::styled(format!("{lead}{}", fill.repeat(gap)), dim), None));
    for (n, seg) in right.into_iter().enumerate() {
        push(&mut line, (Span::styled(if n == 0 { " ".to_owned() } else { sep.clone() }, dim), None));
        push(&mut line, seg);
    }
    line
}

/// The colour of a reference picked, from its tern style ("strong
/// warning"): a task yellow, a post's blue, an open pull request green, a
/// merged one magenta, a closed one red, the rest a link's cyan.
pub(super) fn ref_style(style: &str) -> Style {
    let color = match style.trim_start_matches("strong ") {
        "warning" => Color::Yellow,
        "info" => Color::Blue,
        "success" => Color::Green,
        "accent" => Color::Magenta,
        "error" => Color::Red,
        _ => Color::Cyan,
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

/// The blue tern's dark theme gives the welcome's logo (#00b4ff).
pub(super) const LOGO_BLUE: Color = Color::Rgb(0x00, 0xb4, 0xff);

/// collab's mark, the bloom of logo.svg: each of its
/// dots a filled disc as big as the svg draws it, in half blocks, so the
/// spiral reads as one shape; in blues paler at the centre, only the first
/// `shown` from the centre out, so it blooms. 14 columns by 7 rows.
pub(super) fn logo(shown: usize) -> Vec<Line<'static>> {
    logo_where(|dots, x, y| dots.iter().take(shown).position(|&d| in_dot(d, x, y)))
}

pub(super) fn logo_mask(lit: u32) -> Vec<Line<'static>> {
    logo_where(|dots, x, y| dots.iter().enumerate().position(|(i, &d)| lit & (1 << i) != 0 && in_dot(d, x, y)))
}

fn in_dot((cx, cy, r): (f64, f64, f64), x: f64, y: f64) -> bool {
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

fn logo_where(dot_at: impl Fn(&[(f64, f64, f64)], f64, f64) -> Option<usize>) -> Vec<Line<'static>> {
    // A cell is two pixels high, so the dot reads as a circle.
    let px_per_cell = 4.6;
    let num = |s: &str, key: &str| -> Option<f64> { s.split(key).nth(1)?.split('"').nth(1)?.parse().ok() };
    let dots: Vec<(f64, f64, f64)> = super::close_screen::LOGO_SVG
        .lines()
        .filter_map(|l| {
            let r = num(l, " r=")?;
            // Every disc reaches at least one pixel.
            Some((num(l, "cx=")?, num(l, "cy=")?, r.max(px_per_cell * std::f64::consts::FRAC_1_SQRT_2)))
        })
        .collect();
    let left = dots.iter().map(|d| d.0 - d.2).fold(f64::MAX, f64::min);
    let top = dots.iter().map(|d| d.1 - d.2).fold(f64::MAX, f64::min);
    let w = ((dots.iter().map(|d| d.0 + d.2).fold(0.0, f64::max) - left) / px_per_cell).ceil() as usize;
    let h = ((dots.iter().map(|d| d.1 + d.2).fold(0.0, f64::max) - top) / px_per_cell).ceil() as usize;
    let last = dots.len().saturating_sub(1).max(1) as f64;
    // the colour of the pixel at column x, row y: its disc's, if shown
    let pixel = |x: usize, y: usize| {
        let (px, py) = (left + (x as f64 + 0.5) * px_per_cell, top + (y as f64 + 0.5) * px_per_cell);
        let i = dot_at(&dots, px, py)?;
        // pale at the centre, a deeper blue at the edge
        let t = i as f64 / last;
        let mix = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
        Some(Color::Rgb(mix(0x9d, 0x1e), mix(0xe4, 0x6e), mix(0xff, 0xf0)))
    };
    (0..h.div_ceil(2))
        .map(|row| {
            let cells = (0..w).map(|x| match (pixel(x, row * 2), pixel(x, row * 2 + 1)) {
                (Some(a), Some(b)) if a == b => Span::styled("█", Style::default().fg(a)),
                (Some(a), Some(b)) => Span::styled("▀", Style::default().fg(a).bg(b)),
                (Some(a), None) => Span::styled("▀", Style::default().fg(a)),
                (None, Some(b)) => Span::styled("▄", Style::default().fg(b)),
                (None, None) => Span::raw(" "),
            });
            Line::from(cells.collect::<Vec<_>>())
        })
        .collect()
}

/// The welcome and setup header: the logo when it fits, the name, and the version.
pub(super) fn brand_lines(shown: usize, room_for_logo: usize) -> Vec<Line<'static>> {
    brand_mark(logo(shown), room_for_logo)
}

pub(super) fn brand_mark(mark: Vec<Line<'static>>, room_for_logo: usize) -> Vec<Line<'static>> {
    let mut lines = if mark.len() < room_for_logo { mark } else { Vec::new() };
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    lines.extend(big_name());
    lines.push(Line::styled(concat!("v", env!("CARGO_PKG_VERSION")), Style::default().add_modifier(Modifier::DIM)));
    lines
}

/// "collab" in letters four rows tall, under the welcome's logo: each letter eight pixels high, two to a cell in half blocks.
pub(super) fn big_name() -> Vec<Line<'static>> {
    const C: [&str; 8] = ["....", "....", "....", ".###", "#...", "#...", "#...", ".###"];
    const O: [&str; 8] = ["....", "....", "....", ".##.", "#..#", "#..#", "#..#", ".##."];
    const L: [&str; 8] = ["#"; 8];
    const A: [&str; 8] = ["....", "....", "....", ".###", "#..#", "#..#", "#..#", ".###"];
    const B: [&str; 8] = ["#...", "#...", "#...", "###.", "#..#", "#..#", "#..#", "###."];
    let word = [C, O, L, L, A, B];
    // a pixel row: the letters' rows with a pixel between them
    let row = |y: usize| -> Vec<bool> { word.iter().map(|g| g[y]).collect::<Vec<_>>().join(".").chars().map(|c| c == '#').collect() };
    (0..4)
        .map(|r| {
            let (top, bottom) = (row(r * 2), row(r * 2 + 1));
            let cells: String = top
                .iter()
                .zip(&bottom)
                .map(|p| match p {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                })
                .collect();
            Line::styled(cells, Style::default().add_modifier(Modifier::BOLD))
        })
        .collect()
}

/// How many of the logo's dots show `ms` after the welcome came: one more
/// every 34ms from the centre out, all of them by about a second.
pub(super) fn logo_shown(ms: u128) -> usize {
    (ms / 34) as usize + 1
}

/// The working spinner, as tern's: the logo's bloom on a
/// round disc of braille dots. They light one by one from the centre out in
/// the golden-angle spiral's order, then go out in the same order, a round
/// each 1.6s; each is lit 0.88s, longer than the lighting takes to reach
/// the edge, so the disc is never empty. `wide`, it is two cells across,
/// four dots by four without the corners; else one cell's eight dots, as a
/// member's mark beside the others' one-cell dots.
pub(super) fn spin(ms: u128, wide: bool) -> String {
    // each dot's bit in its cell (U+2800's order)
    const BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
    const ROUND: u128 = 1600;
    const LIT: u128 = 880;
    let cols = if wide { 4 } else { 2 };
    let (cx, cy) = ((cols - 1) as f64 / 2.0, 1.5);
    let mut free: Vec<(usize, usize)> = (0..4).flat_map(|r| (0..cols).map(move |c| (r, c))).filter(|&(r, c)| !wide || (r % 3 != 0 || c % 3 != 0)).collect();
    // the spiral's k-th point at radius √k, turning the golden angle each
    // step, takes the free dot nearest it: the order they light in
    let reach = free.iter().map(|&(r, c)| (r as f64 - cy).hypot(c as f64 - cx)).fold(0.0, f64::max);
    let n = free.len();
    let mut order = Vec::with_capacity(n);
    for k in 0..n {
        let (rad, turn) = (reach * ((k as f64 + 0.5) / n as f64).sqrt(), k as f64 * 137.508_f64.to_radians());
        let (x, y) = (cx + rad * turn.cos(), cy + rad * turn.sin());
        let near = |&(r, c): &(usize, usize)| (r as f64 - y).hypot(c as f64 - x);
        let at = (0..free.len()).min_by(|&a, &b| near(&free[a]).total_cmp(&near(&free[b]))).unwrap_or(0);
        order.push(free.swap_remove(at));
    }
    // the last lights by the time the first has been lit 0.75s, as tern's
    let step = 750 / (n as u128 - 1);
    let mut cells = vec![0x2800; cols / 2];
    for (i, (r, c)) in order.into_iter().enumerate() {
        if (ms + ROUND - i as u128 * step) % ROUND < LIT {
            cells[c / 2] += BITS[r][c % 2];
        }
    }
    cells.into_iter().filter_map(char::from_u32).collect()
}

/// A share from 0 to 1 as a bar `w` cells wide.
pub(super) fn meter(share: f64, w: usize) -> String {
    let full = ((share.clamp(0.0, 1.0) * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(full), "░".repeat(w - full))
}

/// Values as bars of block heights in `w` columns, the last that fit, a
/// full block at `top` or the highest; up to two columns a bar, apart.
pub(super) fn spark(values: &[f64], top: f64, w: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let per = (w / values.len().max(1)).clamp(1, 3);
    let values = &values[values.len().saturating_sub(w / per)..];
    let top = values.iter().copied().fold(top, f64::max);
    let mut out = String::new();
    for &v in values {
        let bar = if top > 0.0 { BARS[((v / top) * 7.0).round().clamp(0.0, 7.0) as usize] } else { BARS[0] };
        out.extend(std::iter::repeat_n(bar, per.saturating_sub(1).max(1)));
        if per > 1 {
            out.push(' ');
        }
    }
    out
}

/// The colors of a chart's series, in order, as Tern gives each the next.
pub(super) const SERIES_COLORS: [Color; 6] = [Color::Cyan, Color::Magenta, Color::Yellow, Color::Green, Color::LightRed, Color::Blue];

/// Long runs of a plot's characters, to borrow its runs from.
static DOTS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| "•".repeat(400));
static DASHES: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| "┄".repeat(400));
static SPACES: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| " ".repeat(400));

/// Series on one axis in `h` rows of `w` columns: a dot a column in the
/// series' color, x its index from the first, y from 0 to the highest
/// value or `mark`, `mark`'s row dashed where no dot is. A gutter labels
/// the top, the mark and 0 in `unit`.
pub(super) fn plot(series: &[(Color, &[f64])], mark: Option<f64>, unit: &str, w: usize, h: usize) -> Vec<Line<'static>> {
    let h = h.max(2);
    let n = series.iter().map(|s| s.1.len()).max().unwrap_or(0);
    let top = series.iter().flat_map(|s| s.1.iter().copied()).chain(mark).fold(0.0, f64::max);
    let label = |v: f64| format!("{v:.0}{unit}");
    let gutter = label(top).len().max(mark.map_or(0, |m| label(m).len())) + 1;
    let cols = w.saturating_sub(gutter).max(1);
    let row = |v: f64| if top > 0.0 { h - 1 - ((v / top) * (h - 1) as f64).round().clamp(0.0, (h - 1) as f64) as usize } else { h - 1 };
    let mut grid = vec![vec![None; cols]; h];
    for &(color, values) in series {
        let Some(last) = values.len().checked_sub(1) else { continue };
        for (c, col) in (0..cols).map(|c| (c, c as f64 * n.saturating_sub(1) as f64 / cols.saturating_sub(1).max(1) as f64)) {
            // one sample is one dot, not a history across the chart
            if col > last as f64 || (n == 1 && c > 0) {
                break;
            }
            let (i, f) = (col as usize, col.fract());
            let v = if i < last { values[i] * (1.0 - f) + values[i + 1] * f } else { values[i] };
            grid[row(v)][c] = Some(color);
        }
    }
    let dim = Style::default().fg(Color::DarkGray);
    let mark_row = mark.map(row);
    grid.into_iter()
        .enumerate()
        .map(|(r, cells)| {
            let name = match r {
                0 => label(top),
                _ if Some(r) == mark_row => label(mark.unwrap_or_default()),
                _ if r == h - 1 => label(0.0),
                _ => String::new(),
            };
            let mut spans = vec![Span::styled(format!("{name:>0$} ", gutter - 1), dim)];
            // a span a run of cells alike, borrowed from a long run of its
            // character: no string a run
            let gap = if Some(r) == mark_row { "┄" } else { " " };
            let mut push = |cell: Option<Color>, count: usize| {
                let ch = if cell.is_some() { "•" } else { gap };
                let all: &'static str = match ch {
                    "•" => &DOTS,
                    "┄" => &DASHES,
                    _ => &SPACES,
                };
                let text: std::borrow::Cow<'static, str> = all.get(..count * ch.len()).map_or_else(|| ch.repeat(count).into(), std::borrow::Cow::Borrowed);
                spans.push(Span::styled(text, cell.map_or(dim, |c| Style::default().fg(c))));
            };
            let mut run = (cells[0], 0);
            for cell in cells {
                if cell != run.0 {
                    push(run.0, run.1);
                    run = (cell, 0);
                }
                run.1 += 1;
            }
            push(run.0, run.1);
            Line::from(spans)
        })
        .collect()
}

/// A panel's title or key hint, " a · b · c ", on a border `w` cells wide:
/// its last parts go whole till it fits between the corners, so it is not
/// cut mid-word nor run into one.
pub(super) fn hint(s: &str, w: u16) -> String {
    let mut s = s.trim().to_owned();
    while Span::raw(&s).width() + 4 > w as usize
        && let Some(i) = s.rfind(" · ")
    {
        s.truncate(i);
    }
    format!(" {s} ")
}

/// Each member's branch against the main checkout's HEAD: commits ahead
/// and behind. A member without a branch is left out.
pub(super) fn branches(root: &Path, names: &[String]) -> HashMap<String, (u32, u32)> {
    let mut out = HashMap::new();
    for name in names {
        let range = format!("HEAD...collab/{name}");
        let Ok(o) = std::process::Command::new("git").arg("-C").arg(root).args(["rev-list", "--left-right", "--count", &range]).output() else { continue };
        let text = String::from_utf8_lossy(&o.stdout);
        if let (true, Some((behind, ahead))) = (o.status.success(), text.trim().split_once('\t'))
            && let (Ok(behind), Ok(ahead)) = (behind.parse(), ahead.parse())
        {
            out.insert(name.clone(), (ahead, behind));
        }
    }
    out
}

/// "2 ahead, 1 behind"; "even" when neither.
pub(super) fn ahead_behind(ahead: u32, behind: u32) -> String {
    match (ahead, behind) {
        (0, 0) => "even with the main checkout".into(),
        (a, 0) => format!("{a} ahead"),
        (0, b) => format!("{b} behind"),
        (a, b) => format!("{a} ahead, {b} behind"),
    }
}

/// Whether there is a newer collab to restart into: the running file was
/// replaced by a new build or release (Linux says it is deleted; macOS
/// does not, the file is newer than when collab first looked), or this
/// project's code changed after it was built.
pub(super) fn stale(root: &Path) -> Option<&'static str> {
    stale_with(root, |args| server::git(root, args)).flatten()
}

/// Outer None means the build on disk cannot be compared with this checkout.
pub(super) fn stale_with(root: &Path, git: impl FnOnce(&[&str]) -> Option<String>) -> Option<Option<&'static str>> {
    static FIRST: std::sync::OnceLock<Option<std::time::SystemTime>> = std::sync::OnceLock::new();
    let running = std::env::current_exe().ok()?;
    let modified = std::fs::metadata(crate::platform::paths::exe().ok()?).and_then(|m| m.modified()).ok();
    let replaced = matches!((*FIRST.get_or_init(|| modified), modified), (Some(first), Some(now)) if first < now);
    if running.to_string_lossy().ends_with(" (deleted)") || replaced {
        // a release the update installed says which
        static RELEASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Some(Some(match crate::cli::update::INSTALLED.get() {
            Some(&v) => RELEASE.get_or_init(|| format!("collab {} installed: /restart", crate::cli::update::shown(v))),
            None => "New build: /restart",
        }));
    }
    let built = std::fs::metadata(own_build(root)?).ok()?.modified().ok()?;
    let changed: u64 = git(&["log", "-1", "--format=%ct", "--", "src", "Cargo.toml", "Cargo.lock"])?.parse().ok()?;
    let built = built.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some((changed > built).then_some("Code is newer: /restart builds it"))
}

/// The first `n` lines of `text`.
pub(super) fn head_lines(text: &str, n: usize) -> &str {
    match text.match_indices('\n').nth(n.saturating_sub(1)) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// A member's mark: a spinner while it works, else a dot colored by its state.
pub(super) fn dot(a: &Agent) -> (String, Color) {
    let (mark, color) = match a.status {
        Status::NotStarted => ("◌", Color::DarkGray),
        Status::Idle => ("●", Color::Green),
        Status::Working => match a.since {
            Some(t) => return (spin(t.elapsed().as_millis(), false), Color::Yellow),
            None => ("●", Color::Yellow),
        },
        Status::Asking => ("●", Color::Magenta),
        Status::Exited if a.crashed => ("○", Color::Red),
        Status::Exited => ("○", Color::DarkGray),
    };
    (mark.to_owned(), color)
}

/// What a member is doing, in a few words.
pub(super) fn activity(a: &Agent) -> String {
    match a.status {
        Status::NotStarted | Status::Idle | Status::Exited if a.signed_out => "signed out".to_owned(),
        Status::NotStarted => "not started".to_owned(),
        // a compaction before its turn's first request too
        Status::Idle | Status::Working if a.doing_since.is_some() => a.doing.clone().unwrap_or_default(),
        Status::Idle => "idle".to_owned(),
        Status::Working => a.doing.clone().unwrap_or_else(|| "thinking".into()),
        Status::Asking => "asks you".to_owned(),
        Status::Exited if a.crashed => "crashed".to_owned(),
        Status::Exited => "stopped".to_owned(),
    }
}

const STALL: Duration = Duration::from_secs(20);

fn screen_wait(a: &Agent) -> Option<(Instant, agents::RequestState)> {
    if a.status != Status::Working || a.stopped || a.removed || a.signed_out || !a.calls.is_empty() || a.doing.is_some() {
        return None;
    }
    a.request_state.or_else(|| Some((a.since?, agents::RequestState::Progress)))
}

/// A local label. Do not publish it as the member's activity.
pub(super) fn screen_activity(a: &Agent) -> String {
    use agents::RequestState;
    if let Some((since, state)) = screen_wait(a) {
        let now = Instant::now();
        if let RequestState::Retry { status, next, limit, until } = state
            && until > now
        {
            let seconds = (until - now).as_millis().div_ceil(1000).max(1);
            return match status {
                Some(code) => format!("{code} · retry {next}/{limit} in {seconds}s"),
                None => format!("Retry {next}/{limit} in {seconds}s"),
            };
        }
        let since = match state {
            RequestState::Retry { until, .. } => until,
            _ => since,
        };
        if now.saturating_duration_since(since) >= STALL {
            return match state {
                RequestState::Response => "Waiting for response".into(),
                RequestState::FirstEvent => "Waiting for first event".into(),
                _ => format!("No progress for {}s", (now - since).as_secs()),
            };
        }
    }
    if let Some((_, _, text)) = &a.api_wait
        && !a.stopped
    {
        return text.clone();
    }
    activity(a)
}

/// First change that would not already be drawn by input. Do not start a
/// periodic clock for a static label or before the stall threshold.
pub(super) fn wait_redraw(agents: &[Agent], now: Instant, last_draw: Instant) -> Option<Duration> {
    use agents::RequestState;
    let second = Duration::from_secs(1);
    agents
        .iter()
        .filter_map(screen_wait)
        .filter_map(|(since, state)| match state {
            RequestState::Retry { until, .. } if until > last_draw => Some(last_draw + second),
            RequestState::Retry { until, .. } => Some((until + STALL).max(last_draw + second)),
            _ if since + STALL > last_draw => Some(since + STALL),
            RequestState::Progress => Some(last_draw + second),
            _ => None,
        })
        .min()
        .map(|at| at.max(last_draw + second).saturating_duration_since(now))
}

/// Tokens as Claude Code's /context writes them, "823", "14.6k", "1m": the
/// Context list, a card and a /context table say a size alike.
pub(crate) fn k(n: u64) -> String {
    // in tenths of its unit, rounded: one string, no float
    let (tenths, unit) = match n {
        0..1000 => return n.to_string(),
        1000..1_000_000 => ((n + 50) / 100, 'k'),
        _ => ((n + 50_000) / 100_000, 'm'),
    };
    match tenths % 10 {
        0 => format!("{}{unit}", tenths / 10),
        d => format!("{}.{d}{unit}", tenths / 10),
    }
}

/// A diff's line `l` as Claude Code draws it: a removed or added one its
/// sign in red or green and on a red or green ground `w` wide (the
/// sign's two columns in it), the text in the normal colour, or in a
/// language collab knows (`lang`) in its colours; a line around the change
/// grey.
pub(super) fn diff_line(mark: Mark, l: String, w: usize, lang: Option<crate::text::syntax::Lang>) -> Line<'static> {
    diff_line_for(mark, l, w, lang, LIGHT.load(std::sync::atomic::Ordering::Relaxed))
}

pub(super) fn diff_line_for(mark: Mark, l: String, w: usize, lang: Option<crate::text::syntax::Lang>, light: bool) -> Line<'static> {
    let (sign, bg, sign_fg) = match mark {
        Mark::At => return Line::styled(l, Style::default().fg(Color::Cyan)),
        // a context line of known code in its colours, as Claude Code's, on no ground
        Mark::Same => {
            let mut spans = vec![Span::raw("  ")];
            match lang {
                Some(lang) => spans.extend(crate::text::syntax::highlight(lang, &l, Style::default())),
                None => spans.push(Span::styled(l, Style::default().fg(Color::Gray))),
            }
            return Line::from(spans);
        }
        Mark::Del => ("- ", grounds_for(light).1, if light { Color::Rgb(141, 21, 31) } else { Color::Rgb(255, 158, 164) }),
        Mark::Add => ("+ ", grounds_for(light).0, if light { Color::Rgb(20, 90, 44) } else { Color::Rgb(135, 224, 158) }),
    };
    // The default terminal foreground can be dark even when OSC 11 gives no answer.
    let text = if light { Color::Rgb(31, 35, 40) } else { Color::Rgb(235, 240, 246) };
    let ground = Style::default().bg(bg).fg(text);
    let mut spans = vec![Span::styled(sign, ground.fg(sign_fg))];
    match lang {
        Some(lang) => spans.extend(crate::text::syntax::highlight(lang, &l, ground).into_iter().map(|mut span| {
            span.style.fg = Some(match (span.style.fg, light) {
                (Some(Color::LightMagenta), true) => Color::Rgb(100, 35, 150),
                (Some(Color::LightGreen), true) => Color::Rgb(23, 95, 47),
                (Some(Color::LightYellow), true) => Color::Rgb(113, 74, 12),
                (Some(Color::LightBlue), true) => Color::Rgb(15, 74, 132),
                (Some(Color::Gray), true) => Color::Rgb(79, 87, 97),
                (Some(Color::LightMagenta), false) => Color::Rgb(229, 176, 255),
                (Some(Color::LightGreen), false) => Color::Rgb(158, 224, 170),
                (Some(Color::LightYellow), false) => Color::Rgb(251, 214, 130),
                (Some(Color::LightBlue), false) => Color::Rgb(156, 204, 255),
                (Some(Color::Gray), false) => Color::Rgb(183, 196, 210),
                _ => text,
            });
            span
        })),
        None => spans.push(Span::styled(l, ground)),
    }
    // padded by cells, not chars: a wide character takes two
    let pad = w.saturating_sub(spans.iter().map(Span::width).sum());
    spans.push(Span::styled(" ".repeat(pad), ground));
    Line::from(spans)
}

/// A hunk's "@@ -10,6 +10,7 @@ fn lex()" as Claude Code marks a gap: a dim
/// "⋯ fn lex()", the numbers beside the lines saying where they are.
pub(super) fn hunk_head(text: &str) -> Line<'static> {
    let at = text.strip_prefix("@@").and_then(|r| r.split_once("@@")).map_or(text, |(_, c)| c).trim();
    Line::styled(if at.is_empty() { "⋯".to_owned() } else { format!("⋯ {at}") }, Style::default().fg(Color::DarkGray))
}

/// A file's "+3 −0" as its green and red counts, a side with none left out.
pub(super) fn stat_spans(stat: &str) -> Vec<Span<'static>> {
    stat.split_whitespace()
        .filter(|s| s.get(s.chars().next().map_or(0, char::len_utf8)..) != Some("0"))
        .map(|s| Span::styled(format!(" {s}"), Style::default().fg(if s.starts_with('+') { Color::Green } else { Color::Red })))
        .collect()
}

/// The grounds of a diff's added and removed lines, under their colours.
pub(super) const ADD_BG: Color = Color::Rgb(22, 62, 34);
pub(super) const DEL_BG: Color = Color::Rgb(72, 24, 28);
/// The same on a light terminal, where the text is dark.
pub(super) const LIGHT_ADD_BG: Color = Color::Rgb(214, 244, 220);
pub(super) const LIGHT_DEL_BG: Color = Color::Rgb(252, 222, 224);

/// Whether the terminal's background is light, asked as the screen starts.
pub(super) static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn grounds_for(light: bool) -> (Color, Color) {
    if light { (LIGHT_ADD_BG, LIGHT_DEL_BG) } else { (ADD_BG, DEL_BG) }
}

/// Whether the terminal's background is light: asks it with OSC 11 and
/// waits up to 200 ms for its answer; dark when it gives none.
#[cfg(unix)]
pub(super) fn light_ground() -> bool {
    use std::io::IsTerminal;
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || crossterm::terminal::enable_raw_mode().is_err() {
        return false;
    }
    let mut out = io::stdout();
    let _ = out.write_all(b"\x1b]11;?\x07").and_then(|()| out.flush());
    let (mut got, end) = (Vec::new(), Instant::now() + Duration::from_millis(200));
    while !got.ends_with(b"\x07") && !got.ends_with(b"\x1b\\") {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd for stdin, a buffer it reads into within its length
        if left == 0 || unsafe { libc::poll(&mut fd, 1, left) } <= 0 {
            break;
        }
        let mut buf = [0u8; 64];
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        got.extend_from_slice(&buf[..n as usize]);
    }
    let _ = crossterm::terminal::disable_raw_mode();
    is_light(&String::from_utf8_lossy(&got))
}

/// On Windows the terminal is not asked: its answer would come in as keys.
#[cfg(windows)]
pub(super) fn light_ground() -> bool {
    false
}

/// Whether an OSC 11 answer ("…rgb:ffff/ffff/ffff…") names a light colour.
#[cfg(any(unix, test))]
pub(super) fn is_light(answer: &str) -> bool {
    let Some(rgb) = answer.split("rgb:").nth(1) else { return false };
    let parts: Vec<f64> = rgb
        .split('/')
        .take(3)
        .filter_map(|p| {
            let hex: String = p.chars().take_while(char::is_ascii_hexdigit).take(4).collect();
            let v = u32::from_str_radix(&hex, 16).ok()?;
            Some(v as f64 / ((1u64 << (4 * hex.len())) - 1) as f64)
        })
        .collect();
    matches!(parts[..], [r, g, b] if 0.299 * r + 0.587 * g + 0.114 * b > 0.5)
}

/// How long a call took, for its line: none under a second.
pub(super) fn took(d: std::time::Duration) -> Option<String> {
    let s = d.as_secs_f64();
    match s {
        s if s < 1.0 => None,
        s if s < 60.0 => Some(format!("{s:.1}s")),
        s => Some(format!("{}m{:02}s", s as u64 / 60, s as u64 % 60)),
    }
}

/// A shell call's output, in its entry's detail, for the screen to read
/// as a test run or a diff.
pub(super) fn shell_output<'a>(text: &str, detail: &'a str) -> Option<&'a str> {
    let (_, out) = detail.split_once("\n\n── result ──\n")?;
    text.starts_with("Bash ").then_some(out)
}

/// The address of the pull request `gh pr create` printed, as
/// https://github.com/owner/repo/pull/12.
pub(super) fn pr_url(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") && w.rsplit_once("/pull/").is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// What a failed call's line says after its summary: a Bash call's exit
/// code and the line of its output that most looks like the error, any
/// other call's first line.
pub(super) fn failure(text: &str) -> String {
    let first = |t: &str| t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned();
    let Some((code, rest)) = text.strip_prefix("Exit code ").and_then(|t| t.split_once('\n').or(Some((t, "")))) else {
        return first(text);
    };
    let mut lines = rest.lines().map(str::trim).filter(|l| !l.is_empty());
    let errorish = |l: &&str| {
        let l = l.to_lowercase();
        ["error", "failed", "panicked", "not found", "no such"].iter().any(|w| l.contains(w))
    };
    let line = lines.clone().find(errorish).or_else(|| lines.next_back()).unwrap_or_default();
    if line.is_empty() { format!("exit {code}") } else { format!("exit {code}: {line}") }
}

/// A steady color per name.
pub(super) fn name_color(name: &str) -> Color {
    const COLORS: [Color; 6] = [Color::Green, Color::Blue, Color::Magenta, Color::Cyan, Color::LightRed, Color::LightGreen];
    if name == SYSTEM {
        return Color::DarkGray;
    }
    let h = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    COLORS[h % COLORS.len()]
}

/// A permission ask's answers over the composer, in order: each its
/// label, and whether it allows and allows always.
pub(super) const ANSWERS: [(&str, bool, bool); 3] = [("Allow", true, false), ("Always allow, every member", true, true), ("Deny", false, false)];
const COMMAND_TITLE: &str = "Run a command";
pub(super) static AGY_COMMAND_ANSWERS: std::sync::LazyLock<[(&str, bool, bool); 3]> = std::sync::LazyLock::new(|| {
    static ALWAYS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("Always allow “{COMMAND_TITLE}” (rule-approved Antigravity, this group)"));
    [("Allow once", true, false), (ALWAYS.as_str(), true, true), ("Deny", false, false)]
});
pub(super) const AGY_COMMAND_WARNING: &str = "Scripts can write to paths that collab cannot check.";
pub(super) const MCP_ANSWERS: [(&str, bool, bool); 3] = [("Allow once", true, false), ("Always Allow", true, true), ("Deny", false, false)];

/// The title and the previous target summary, separated when the ask arrives.
/// Keep the wire key out of the title of known actions, but show unknown keys.
pub(super) fn approval_text(tool: &str, input: &Value, dir: &std::path::Path) -> String {
    use std::borrow::Cow;

    let summary = super::agents::summary(tool, input, dir);
    // Built-in Collab tools already describe the specific action and arguments.
    if tool.starts_with("mcp__collab__") && summary != "Use collab tool" {
        return super::secrets::mask(&summary);
    }
    let title = match tool {
        "Bash" | "run_command" => COMMAND_TITLE,
        "Read" | "read_file" | "view_file" | "view_image" => "Read a file",
        "Write" | "write_file" => "Write a file",
        "Edit" | "edit_file" => "Edit a file",
        "MultiEdit" => "Edit a file in several places",
        "NotebookEdit" => "Edit a notebook",
        "Grep" | "grep_search" => "Search file contents",
        "Glob" | "find_by_name" | "glob_search" => "Find files",
        "list_directory" => "List a directory",
        "WebFetch" | "read_url_content" => "Fetch a web page",
        "WebSearch" | "search_web" => "Search the web",
        "Task" | "Agent" => "Start a subagent",
        "TodoWrite" | "update_steps" => "Update the task list",
        "call_mcp_tool" => "Call an MCP tool",
        "list_resources" => "List MCP resources",
        "read_resource" => "Read an MCP resource",
        _ => "",
    };
    let title = if title.is_empty() { Cow::Owned(format!("{tool:?}")) } else { Cow::Borrowed(title) };
    let target = match summary.strip_prefix(if tool == "view_image" { "Read" } else { tool }) {
        Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
        None if summary == "Use collab tool" => "",
        None => &summary,
    };
    approval_line(&title, target)
}

pub(super) fn approval_line(title: &str, target: &str) -> String {
    super::secrets::mask(&format!("{title}\n{}", target.replace('\r', "\\r").replace('\n', "\\n")))
}

/// A rule's ask's answers (`rules::asked`): a yes allows that one call
/// only, so it offers no always.
pub(super) const RULE_ANSWERS: [(&str, bool, bool); 2] = [("Allow once", true, false), ("Deny", false, false)];

/// A question's card as Claude Code's, a poll's or a permission ask's: a
/// rule, its head, its text, each option numbered and written
/// whole, wrapped under its number, ❯ on the one at `at`, and its keys;
/// each row with the option it is of (from 1), for its click.
pub(super) fn picker(head: Line<'static>, text: &str, options: &[impl AsRef<str>], at: usize, keys: String, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
    let dim = Style::default().fg(Color::DarkGray);
    let width = (width as usize).max(12);
    // a rule over it, in the composer's room, and blank rows setting the
    // options apart, as Claude Code's
    let mut lines = vec![(Line::styled("─".repeat(width), dim), None), (head, None)];
    for row in wrap(text, width - 2) {
        lines.push((Line::styled(format!(" {row}"), Style::default().add_modifier(Modifier::BOLD)), None));
    }
    lines.push((Line::default(), None));
    for (n, o) in options.iter().map(AsRef::as_ref).enumerate() {
        let style = if n == at {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if o == crate::runtime::hub::NONE {
            dim
        } else {
            Style::default()
        };
        // as Claude Code's: the ❯ in the accent, the number dim
        let mark = Span::styled(if n == at { " ❯ " } else { "   " }, Style::default().fg(Color::Cyan));
        for (r, row) in wrap(o, width - 6).into_iter().enumerate() {
            let head = if r == 0 { vec![mark.clone(), Span::styled(format!("{}. ", n + 1), dim)] } else { vec![Span::raw("      ")] };
            lines.push((Line::from([head, vec![Span::styled(row, style)]].concat()), Some(n + 1)));
        }
    }
    lines.push((Line::default(), None));
    lines.push((Line::styled(keys, dim), None));
    lines
}

/// A picker's lines in `h` rows: past them, the options' rows are cut to
/// those around the ❯ and a "… N more" row, so its head and its keys stay
/// (on a short terminal the keys were cut). Its blank rows go
/// first, and where even one option and its "… more" do not fit, the
/// question's later rows, a row saying so in their place, then the rule.
pub(super) fn fit(mut lines: Vec<(Line<'static>, Option<usize>)>, h: usize) -> Vec<(Line<'static>, Option<usize>)> {
    while lines.len() > h
        && let Some(b) = lines.iter().rposition(|l| l.1.is_none() && l.0.width() == 0)
    {
        lines.remove(b);
    }
    let (Some(mut first), Some(mut last)) = (lines.iter().position(|l| l.1.is_some()), lines.iter().rposition(|l| l.1.is_some())) else { return lines };
    let opts = last + 1 - first;
    // the head stays, the first of the question's rows under it, the ❯'s
    // option, its "… more" and the keys
    let mut cut = 0;
    while lines.len() > h && lines.len() - opts + 2 > h && first > 2 {
        cut += usize::from(first > 3);
        lines.remove(if first > 3 { first - 1 } else { 0 });
        first -= 1;
        last -= 1;
    }
    // the question's last row left says its rows are cut, before an answer
    // (a long Write's on a rule's ask)
    if cut > 0 {
        let note = format!("   … {} more rows of it not shown: a taller terminal shows them", cut + 1);
        lines[first - 1] = (Line::styled(note, Style::default().fg(Color::DarkGray)), None);
    }
    // the rows the options may have, one of them the "… N more"
    let room = h.saturating_sub(lines.len() - opts + 1);
    if lines.len() <= h || room == 0 {
        return lines;
    }
    let at = lines[first..=last].iter().position(|l| l.0.spans.first().is_some_and(|s| s.content.contains('❯'))).unwrap_or(0);
    // from the ❯'s option, or as far up as the room lets, at an option's
    // first row
    let mut start = at.min(opts - room);
    while start < at && lines[first + start].1 == lines[first + start - 1].1 {
        start += 1;
    }
    let rest: Vec<_> = lines.split_off(last + 1);
    let shown: Vec<_> = lines.drain(first..).skip(start).take(room).collect();
    // the row says where the cut rows are, and stands above the window when
    // they all are (alice's nit on 636)
    let below = opts - start - shown.len();
    let more = match (start, below) {
        (0, b) => format!("   … {b} more rows below, ↑↓ to see them"),
        (a, 0) => format!("   … {a} more rows above, ↑↓ to see them"),
        (a, b) => format!("   … {a} more rows above, {b} below, ↑↓ to see them"),
    };
    let more = (Line::styled(more, Style::default().fg(Color::DarkGray)), None);
    if below == 0 {
        lines.push(more);
        lines.extend(shown);
    } else {
        lines.extend(shown);
        lines.push(more);
    }
    lines.extend(rest);
    lines
}

/// Splits `text` into lines at most `width` columns wide, breaking at
/// spaces where it can.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_mapped(text, width, |_, _| {})
}

pub(super) fn wrap_mapped(text: &str, width: usize, mut row_start: impl FnMut(usize, LineBreak)) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.lines() {
        row_start(out.len(), LineBreak::Hard);
        // a line's room at once, not grown a char at a time
        let mut line = String::with_capacity(width);
        let mut w = 0;
        let mut rest = para;
        while !rest.is_empty() {
            let content = rest.trim_start_matches(' ');
            let spaces = rest.len() - content.len();
            let end = content.find(' ').unwrap_or(content.len());
            let word = &content[..end];
            rest = &content[end..];
            let ww = word.width();
            if !line.is_empty() && !word.is_empty() && w + spaces + ww > width {
                out.push(std::mem::replace(&mut line, String::with_capacity(width)));
                row_start(out.len(), LineBreak::Soft(spaces));
                w = 0;
            } else {
                let mut spaces = spaces;
                while spaces > width.saturating_sub(w) {
                    let fit = width.saturating_sub(w);
                    line.extend(std::iter::repeat_n(' ', fit));
                    out.push(std::mem::replace(&mut line, String::with_capacity(width)));
                    row_start(out.len(), LineBreak::Soft(0));
                    spaces -= fit;
                    w = 0;
                }
                line.extend(std::iter::repeat_n(' ', spaces));
                w += spaces;
            }
            if w + ww <= width {
                line.push_str(word);
                w += ww;
                continue;
            }
            for g in word.graphemes(true) {
                let gw = g.width();
                if !line.is_empty() && w + gw > width {
                    out.push(std::mem::replace(&mut line, String::with_capacity(width)));
                    row_start(out.len(), LineBreak::Soft(0));
                    w = 0;
                }
                line.push_str(g);
                w += gw;
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
#[test]
fn plain_wrap_preserves_indentation_and_reports_soft_joins() {
    let mut breaks = Vec::new();
    let rows = wrap_mapped("  Türk  👩‍💻界\nabcdef", 7, |row, join| breaks.push((row, join)));
    assert_eq!(rows, ["  Türk", "👩‍💻界", "abcdef"]);
    assert_eq!(breaks, [(0, LineBreak::Hard), (1, LineBreak::Soft(2)), (2, LineBreak::Hard)]);

    breaks.clear();
    let rows = wrap_mapped("xx👩‍💻界", 3, |row, join| breaks.push((row, join)));
    assert_eq!(rows, ["xx", "👩‍💻", "界"]);
    assert_eq!(breaks, [(0, LineBreak::Hard), (1, LineBreak::Soft(0)), (2, LineBreak::Soft(0))]);
}

/// The image file a paste names, if it is one: a terminal pastes a dropped or
/// saved screenshot as its path, often quoted.
pub(super) fn image_path(paste: &str) -> Option<String> {
    let p = paste.trim();
    let p = p.strip_prefix('\'').and_then(|p| p.strip_suffix('\'')).or_else(|| p.strip_prefix('"').and_then(|p| p.strip_suffix('"'))).unwrap_or(p);
    let ext = Path::new(p).extension()?.to_str()?.to_ascii_lowercase();
    let image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    (image && !p.contains('\n') && Path::new(p).is_file()).then(|| p.to_owned())
}

/// Whether `body` names task `id`: "task 12" or task://12, not "task 123".
pub(super) fn names_task(body: &str, id: i64) -> bool {
    let lower = body.to_lowercase();
    ["task ", "task://"].iter().any(|p| {
        let at = format!("{p}{id}");
        lower
            .match_indices(&at)
            .any(|(i, m)| !lower[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()) && !lower[..i].ends_with(|c: char| c.is_alphanumeric()))
    })
}

/// The markdown /export writes: a head, then each message (of task
/// `task`'s thread only, when given) with its number, author, kind and
/// time; and how many messages it holds.
pub(super) fn export_md(all: &[crate::store::Recent], task: Option<(i64, &str)>, root: &str, now: &str) -> (String, usize) {
    let mut md = match task {
        Some((id, title)) => format!("# Task {id}: {title}\n\ncollab for {root}, exported {now}\n"),
        None => format!("# collab for {root}\n\nexported {now}\n"),
    };
    let mut n = 0;
    for m in all.iter().filter(|m| task.is_none_or(|(id, _)| m.about.task == Some(id) || names_task(&m.body, id))) {
        let at = m.at.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        md.push_str(&format!("\n## #{} · {} · {} · {at}\n\n{}\n", m.id, m.author, m.kind, m.body.trim_end()));
        n += 1;
    }
    // an export is for sharing: no key in it
    (secrets::mask(&md), n)
}

/// `text` with each image path in it (tern's attachment, its spaces
/// escaped as `\ `) as an image a member opens with Read.
pub(super) fn attachments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('/') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        // a path starts a word and runs to a space that is not escaped
        let mut end = from.len();
        let mut it = from.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            if c == '\\' && it.peek().is_some_and(|&(_, n)| n == ' ') {
                it.next();
            } else if c.is_whitespace() {
                end = i;
                break;
            }
        }
        let word = &from[..end];
        match image_path(&word.replace("\\ ", " ")) {
            Some(path) if before.is_empty() || before.ends_with(char::is_whitespace) => out.push_str(&format!("[image: {path} (open it with Read)]")),
            _ => out.push_str(word),
        }
        rest = &from[end..];
    }
    out.push_str(rest);
    out
}
