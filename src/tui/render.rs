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
pub(crate) type Buttoned = (Line<'static>, Vec<(u16, u16, tsp::Msg)>);

/// How many rows of the / or @ list show over the composer.
pub(crate) const LIST_ROWS: usize = 8;

/// The selected entry's background: a dark grey that every 256-colour
/// terminal has.
pub(crate) const SELECTED: Color = Color::Indexed(236);

/// A seg of a bar: its text, and what a click on it sends.
pub(super) type Seg = (Span<'static>, Option<tsp::Msg>);

/// A bar `width` wide as tern's: its left segs, `fill` up to its right
/// ones, each two apart; a seg that does something is a button.
pub(super) fn bar(left: Vec<Seg>, fill: &str, mut right: Vec<Seg>, width: usize) -> Buttoned {
    let dim = Style::default().fg(Color::DarkGray);
    let mut line: Buttoned = (Line::default(), Vec::new());
    let push = |line: &mut Buttoned, (span, m): Seg| {
        let (x, w) = (line.0.width() as u16, span.width() as u16);
        line.0.spans.push(span);
        line.1.extend(m.map(|m| (x, w, m)));
    };
    let sep = format!(" {fill} ");
    // the right segs and the space before each
    let width_of = |right: &[Seg]| right.iter().map(|(s, _)| s.width() + sep.chars().count()).sum::<usize>().saturating_sub(2);
    let mut right_w = width_of(&right);
    // one cell of the fill starts the bar
    if right_w + 1 > width {
        fit_right(&mut right, sep.chars().count(), width.saturating_sub(1));
        right_w = width_of(&right);
    }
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

/// Makes a bar's right segs fit `room`: the widest are cut with "…" first.
/// Where that is not enough the first segs go, so the last one stays whole.
fn fit_right(right: &mut Vec<Seg>, sep: usize, room: usize) {
    /// The shortest cut: "poll 1 · vote…".
    const LEAST: usize = 14;
    loop {
        let room = (room + 2).saturating_sub(right.len() * sep);
        if let Some(most) = widest_cut(right.iter().map(|(s, _)| s.width()), LEAST, room) {
            for (span, _) in right.iter_mut().filter(|(s, _)| s.width() > most) {
                span.content = cut(&span.content, most - 1).into();
            }
            return;
        }
        if right.len() < 2 {
            return;
        }
        right.remove(0);
    }
}

/// The most cells each of `widths` may keep, so that they fit `room`
/// together: only the widest give way. None where even `least` is too much.
pub(super) fn widest_cut(widths: impl Iterator<Item = usize> + Clone, least: usize, room: usize) -> Option<usize> {
    let widest = widths.clone().max().unwrap_or(0);
    (least..=widest).rev().find(|&most| widths.clone().map(|w| w.min(most)).sum::<usize>() <= room)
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
pub(crate) fn logo(shown: usize) -> Vec<Line<'static>> {
    logo_where(|dots, x, y| dots.iter().take(shown).position(|&d| in_dot(d, x, y)))
}

pub(crate) fn logo_mask(lit: u32) -> Vec<Line<'static>> {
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

pub(crate) fn brand_mark(mark: Vec<Line<'static>>, room_for_logo: usize) -> Vec<Line<'static>> {
    let mut lines = if mark.len() < room_for_logo { mark } else { Vec::new() };
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    lines.extend(big_name());
    lines.push(Line::styled(concat!("v", env!("CARGO_PKG_VERSION")), Style::default().add_modifier(Modifier::DIM)));
    lines
}

/// "collab" in letters four rows tall, under the welcome's logo: each letter eight pixels high, two to a cell in half blocks.
pub(crate) fn big_name() -> Vec<Line<'static>> {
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

/// The working spinner, as tern's: the logo's bloom on a
/// round disc of braille dots. They light one by one from the centre out in
/// the golden-angle spiral's order, then go out in the same order, a round
/// each 1.6s; each is lit 0.88s, longer than the lighting takes to reach
/// the edge, so the disc is never empty. `wide`, it is two cells across,
/// four dots by four without the corners; else one cell's eight dots, as a
/// member's mark beside the others' one-cell dots.
pub(crate) fn spin(ms: u128, wide: bool) -> String {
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
pub(crate) fn meter(share: f64, w: usize) -> String {
    let full = ((share.clamp(0.0, 1.0) * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(full), "░".repeat(w - full))
}

/// Values as bars of block heights in `w` columns, the last that fit, a
/// full block at `top` or the highest; up to two columns a bar, apart.
pub(crate) fn spark(values: &[f64], top: f64, w: usize) -> String {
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
pub(crate) fn plot(series: &[(Color, &[f64])], mark: Option<f64>, unit: &str, w: usize, h: usize) -> Vec<Line<'static>> {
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

/// A panel's title, " a · b · c ", on a border `w` cells wide:
/// its last parts go whole till it fits between the corners, so it is not
/// cut mid-word nor run into one.
pub(crate) fn hint(s: &str, w: u16) -> String {
    let mut s = s.trim().to_owned();
    while Span::raw(&s).width() + 4 > w as usize
        && let Some(i) = s.rfind(" · ")
    {
        s.truncate(i);
    }
    format!(" {s} ")
}

/// The bar of a window's text field, with its hint while it is empty.
/// Reversed: gray on gray cannot be read in either theme.
pub(crate) fn field_bar(empty: bool) -> Style {
    let bar = Style::default().add_modifier(Modifier::REVERSED);
    if empty { bar.add_modifier(Modifier::ITALIC) } else { bar }
}

/// A member's mark: a spinner while it works, else a dot colored by its state.
pub(crate) fn dot(a: &Agent) -> (String, Color) {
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

/// A diff's line `l` as Claude Code draws it: a removed or added one its
/// sign in red or green and on a red or green ground `w` wide (the
/// sign's two columns in it), the text in the normal colour, or in a
/// language collab knows (`lang`) in its colours; a line around the change
/// grey.
pub(crate) fn diff_line_for(mark: Mark, l: String, w: usize, lang: Option<crate::text::syntax::Lang>, light: bool) -> Line<'static> {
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
pub(crate) fn hunk_head(text: &str) -> Line<'static> {
    let at = text.strip_prefix("@@").and_then(|r| r.split_once("@@")).map_or(text, |(_, c)| c).trim();
    Line::styled(if at.is_empty() { "⋯".to_owned() } else { format!("⋯ {at}") }, Style::default().fg(Color::DarkGray))
}

/// A file's "+3 −0" as its green and red counts, a side with none left out.
pub(crate) fn stat_spans(stat: &str) -> Vec<Span<'static>> {
    stat.split_whitespace()
        .filter(|s| s.get(s.chars().next().map_or(0, char::len_utf8)..) != Some("0"))
        .map(|s| Span::styled(format!(" {s}"), Style::default().fg(if s.starts_with('+') { Color::Green } else { Color::Red })))
        .collect()
}

/// The grounds of a diff's added and removed lines, under their colours.
pub(crate) const ADD_BG: Color = Color::Rgb(22, 62, 34);
pub(crate) const DEL_BG: Color = Color::Rgb(72, 24, 28);
/// The same on a light terminal, where the text is dark.
pub(crate) const LIGHT_ADD_BG: Color = Color::Rgb(214, 244, 220);
pub(crate) const LIGHT_DEL_BG: Color = Color::Rgb(252, 222, 224);

pub(crate) fn grounds_for(light: bool) -> (Color, Color) {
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
pub(crate) fn is_light(answer: &str) -> bool {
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

/// A steady color per name.
pub(super) fn name_color(name: &str) -> Color {
    const COLORS: [Color; 6] = [Color::Green, Color::Blue, Color::Magenta, Color::Cyan, Color::LightRed, Color::LightGreen];
    if name == SYSTEM {
        return Color::DarkGray;
    }
    // a member of another project takes no member's color
    if crate::names::is_foreign(name) {
        return Color::Reset;
    }
    let h = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    COLORS[h % COLORS.len()]
}

/// A row of a question's card, with the option it is of (from 1).
pub(crate) type CardLine = (Line<'static>, Option<usize>);

/// A question's card as Claude Code's, a poll's or a permission ask's: a
/// rule, its head, its text, each option numbered and written
/// whole, wrapped under its number, ❯ on the one at `at`, and its key
/// line; each row with the option it is of (from 1), for its click.
pub(super) fn picker(head: Line<'static>, text: &str, options: &[impl AsRef<str>], at: usize, keys: Line<'static>, width: u16) -> Vec<CardLine> {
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
    lines.push((keys, None));
    lines
}

/// A permission ask's lines in `h` rows. Its answers and its keys all show;
/// a text too long for the rows left is a window from its row `top`, over a
/// row that says how much more there is. Gives the window's rows and how
/// far it scrolls, both 0 where the text fits. A terminal too short for a
/// row of the text shows what `fit` leaves.
pub(crate) fn fit_text(mut lines: Vec<CardLine>, h: usize, top: usize) -> (Vec<CardLine>, usize, usize) {
    /// Fewer rows of the text than this take the two blank rows too.
    const LEAST: usize = 4;
    // the text is between the rule with the head and the answers' blank row
    let text = lines.iter().position(|l| l.1.is_some()).map_or(0, |first| first.saturating_sub(3));
    // the rows of the rest, with the one that says how much more there is
    let rest = lines.len() - text + 1;
    let blanks = h >= rest + LEAST;
    let rows = h.saturating_sub(if blanks { rest } else { rest - 2 });
    if lines.len() - 2 <= h || rows == 0 {
        return (fit(lines, h), 0, 0);
    }
    if !blanks {
        lines.remove(lines.len() - 2);
        lines.remove(2 + text);
    }
    let end = text - rows;
    let top = top.min(end);
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let more = match (top, end - top) {
        (0, b) => format!(" … {b} more line{}", plural(b)),
        (a, 0) => format!(" … {a} more line{} above", plural(a)),
        (a, b) => format!(" … {a} more line{} above, {b} below", plural(a)),
    };
    let more = (Line::styled(more, Style::default().fg(Color::DarkGray)), None);
    lines.splice(2 + top + rows..2 + text, [more]);
    lines.drain(2..2 + top);
    (lines, rows, end)
}

/// `line` in `w` cells: one that has more to show ends in "…".
pub(crate) fn shorten(line: &mut Line<'_>, w: usize) {
    let mut over = line.width().saturating_sub(w);
    if over == 0 || w == 0 {
        return;
    }
    // blanks past the edge are nothing to show
    for span in line.spans.iter().rev() {
        let text = span.content.trim_end();
        over = over.saturating_sub(span.width() - text.width());
        if !text.is_empty() || over == 0 {
            break;
        }
    }
    if over == 0 {
        return;
    }
    let mut room = w - 1;
    for (n, span) in line.spans.iter_mut().enumerate() {
        match room.checked_sub(span.width()) {
            Some(left) => room = left,
            None => {
                span.content = cut(&span.content, room).into();
                return line.spans.truncate(n + 1);
            }
        }
    }
}

/// A picker's lines in `h` rows: past them, the options' rows are cut to
/// those around the ❯ and a "… N more" row, so its head and its keys stay
/// (on a short terminal the keys were cut). Its blank rows go
/// first, and where even one option and its "… more" do not fit, the
/// question's later rows, a row saying so in their place, then the rule.
pub(crate) fn fit(mut lines: Vec<CardLine>, h: usize) -> Vec<CardLine> {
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
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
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
