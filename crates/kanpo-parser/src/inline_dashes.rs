//! Return an original no-value dash to the plain line or the table cell that
//! prints it between two of its words.
//!
//! A dash set alone (「7,894,751　—　9,533,850」, 「〒（　—　）」) is a word of
//! its own and is left out of the layout, so that it does not close the gutter
//! between tables set side by side. After the layout it goes back where the
//! source decides the place uniquely: one plain line (inside a table, one
//! cell) holds every one of its words on the dash's baseline, the words before
//! the dash in reading order end left of it and the words after it start right
//! of it, and no word of another line or cell stands in that gap. A dash
//! before the first or after the last word, alone in a cell, in a cell of
//! several lines, or on a baseline shared by two lines is left as it was.
//!
//! The dash itself is certified by the source, as for the amount columns of
//! `native_amount_marks`: the glyph's own outline is a rectangle wider than
//! tall, bound to this occurrence of the word, and the page's scene shows
//! nothing painted over it. Without that evidence nothing changes.
use crate::lines::PageRules;
use crate::native_word_axes::NativeAxis;
use crate::trace::{Line, Unit, Word, WordStatus};
use std::ops::Range;

const DASH: &str = "\u{E61C}";

fn lines_of(unit: &Unit) -> Vec<&Line> {
    match unit {
        Unit::Plain(lines) => lines.iter().collect(),
        Unit::Shinkyu { preamble, after, before, outside, .. } => preamble
            .iter()
            .chain(after.iter().flatten())
            .chain(before.iter().flatten())
            .chain(outside.iter().flatten())
            .collect(),
    }
}

fn lines_of_mut(unit: &mut Unit) -> Vec<&mut Line> {
    match unit {
        Unit::Plain(lines) => lines.iter_mut().collect(),
        Unit::Shinkyu { preamble, after, before, outside, .. } => preamble
            .iter_mut()
            .chain(after.iter_mut().flatten())
            .chain(before.iter_mut().flatten())
            .chain(outside.iter_mut().flatten())
            .collect(),
    }
}

/// The share of the shorter of two extents that the other covers.
fn overlap(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.1.min(b.1) - a.0.max(b.0)) / (a.1 - a.0).min(b.1 - b.0).max(0.1)
}

/// The bytes of `text` between the words `at` and `at + 1` of `ids` (the
/// space between them on one line, and nothing else), if the words in order
/// spell the text. A 「△」 the layout put before a word's first letter belongs
/// to that word.
fn seam(text: &str, ids: &[usize], words: &[Word], at: usize) -> Option<Range<usize>> {
    let mut chars = text.char_indices().filter(|(_, c)| !c.is_whitespace());
    let (mut end, mut start) = (None, None);
    for (k, &id) in ids.iter().enumerate() {
        let mut first = true;
        for c in words.get(id)?.text.chars().filter(|c| !c.is_whitespace()) {
            let (mut i, mut t) = chars.next()?;
            let from = i;
            if first && t == '△' && c != '△' {
                (i, t) = chars.next()?;
            }
            if t != c {
                return None;
            }
            if k <= at {
                end = Some(i + t.len_utf8());
            } else if k == at + 1 && first {
                start = Some(from);
            }
            first = false;
        }
    }
    if chars.next().is_some() {
        return None;
    }
    let (end, start) = (end?, start?);
    (end <= start && text[end..start].chars().all(|c| c.is_whitespace() && c != '\n')).then_some(end..start)
}

/// Where dash `d` stands among the words `ids` of a line or a cell: the index
/// of the word before it.
fn place(ids: &[usize], d: &Word, words: &[Word], axes: &[NativeAxis]) -> Option<usize> {
    if ids.len() < 2 {
        return None;
    }
    let ws = ids.iter().map(|&id| words.get(id)).collect::<Option<Vec<_>>>()?;
    let mid = (d.y0 + d.y1) / 2.;
    if ws.iter().any(|w| {
        axes.get(w.id) != Some(&NativeAxis::Right)
            || w.text.trim().is_empty()
            || overlap((w.y0, w.y1), (d.y0, d.y1)) < 0.8
            || !(w.y0..=w.y1).contains(&mid)
    }) {
        return None;
    }
    let at = ws.iter().rposition(|w| w.x1 <= d.x0 + 0.5)?;
    (ws[..=at].iter().all(|w| w.x1 <= d.x0 + 0.5) && at + 1 < ws.len() && ws[at + 1..].iter().all(|w| w.x0 >= d.x1 - 0.5)).then_some(at)
}

pub(crate) fn restore(units: &mut [Unit], words: &mut [Word], axes: &[NativeAxis], page: scraper::ElementRef<'_>, rules: &PageRules) {
    let dash = |w: &Word| w.status == WordStatus::Empty && w.raw == DASH && w.text.is_empty();
    if !words.iter().any(dash) {
        return;
    }
    let terminals = crate::native_terminal_glyph::for_words(page, words);
    let outlines = crate::native_word_outlines::for_words(page, words, &terminals);
    let bar = |w: &Word| dash(w) && outlines[w.id].is_some_and(|b| b[2] - b[0] > b[3] - b[1]);
    if !words.iter().any(bar) {
        return;
    }
    let Some(scene) = crate::native_source_scene::for_page(page, rules).filter(|s| s.matches(words)) else {
        return;
    };
    let bars: Vec<bool> = words.iter().map(|w| bar(w) && outlines[w.id].is_some_and(|b| scene.unobstructed(b.map(|v| v as f32)))).collect();
    restore_bars(units, words, axes, &bars);
}

/// [`restore`] for the dashes the source certifies (`bars`, by word ID).
fn restore_bars(units: &mut [Unit], words: &mut [Word], axes: &[NativeAxis], bars: &[bool]) {
    let mut owned = vec![false; words.len()];
    let mut tables = Vec::new();
    for line in units.iter().flat_map(lines_of) {
        for &id in line.words.iter().chain(line.table.iter().flat_map(|t| t.cells.iter().flat_map(|c| &c.words))) {
            if let Some(o) = owned.get_mut(id) {
                *o = true;
            }
        }
        if let Some(t) = &line.table {
            tables.push([t.x0, t.y0, t.x1, t.y1]);
        }
    }
    // (unit, line, cell, word before the dash) -> dashes, left to right
    let mut plans: std::collections::BTreeMap<(usize, usize, Option<usize>, usize), Vec<usize>> = Default::default();
    let read: &[Word] = words;
    for d in read.iter().filter(|w| bars[w.id] && !owned[w.id]) {
        let em = d.y1 - d.y0;
        if axes.get(d.id) != Some(&NativeAxis::Right) || !(3.0..=20.0).contains(&em) || !(em * 0.7..=em * 1.3).contains(&(d.x1 - d.x0)) {
            continue;
        }
        // Inside a table the dash belongs to a cell, outside to a plain line.
        let in_table = tables.iter().any(|t| t[0] < d.x1 && d.x0 < t[2] && t[1] < d.y1 && d.y0 < t[3]);
        let mut found = units.iter().enumerate().flat_map(|(u, unit)| {
            lines_of(unit).into_iter().enumerate().flat_map(move |(l, line)| {
                let slots: Vec<(Option<usize>, &[usize])> = match &line.table {
                    Some(t) if in_table => t.cells.iter().enumerate().map(|(c, cell)| (Some(c), cell.words.as_slice())).collect(),
                    None if !in_table => vec![(None, line.words.as_slice())],
                    _ => Vec::new(),
                };
                slots.into_iter().filter_map(move |(c, ids)| place(ids, d, read, axes).map(|at| (u, l, c, at, ids)))
            })
        });
        let (Some((u, l, c, at, ids)), None) = (found.next(), found.next()) else {
            continue;
        };
        let (a, b) = (&read[ids[at]], &read[ids[at + 1]]);
        // Text of another line or cell in the gap: the reading order around
        // the dash is not this line's alone.
        let foreign = read.iter().any(|w| owned[w.id] && !ids.contains(&w.id) && w.x0 < b.x0 && a.x1 < w.x1 && overlap((w.y0, w.y1), (d.y0, d.y1)) >= 0.5);
        if !foreign {
            plans.entry((u, l, c, at)).or_default().push(d.id);
        }
    }
    // Later seams first, so that the word indexes of earlier ones stay.
    for ((u, l, c, at), mut dashes) in plans.into_iter().rev() {
        dashes.sort_by(|&a, &b| words[a].x0.total_cmp(&words[b].x0));
        let Some(line) = lines_of_mut(&mut units[u]).into_iter().nth(l) else {
            continue;
        };
        let (text, ids) = match (c, line.table.as_mut()) {
            (Some(c), Some(t)) => {
                let cell = &mut t.cells[c];
                (&mut cell.text, &mut cell.words)
            }
            (None, None) => (&mut line.text, &mut line.words),
            _ => continue,
        };
        let Some(range) = seam(text, ids, words, at) else {
            continue;
        };
        text.replace_range(range, &format!("\u{3000}{}", "－\u{3000}".repeat(dashes.len())));
        for (k, &id) in dashes.iter().enumerate() {
            ids.insert(at + 1 + k, id);
            words[id].text = "－".into();
            words[id].status = WordStatus::Used;
        }
        if let Some(t) = &line.table {
            line.text = t.render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{Table, TableCell};

    fn word(id: usize, x0: f32, x1: f32, y0: f32, raw: &str, text: &str) -> Word {
        let status = if text.is_empty() { WordStatus::Empty } else { WordStatus::Used };
        Word { id, x0, y0, x1, y1: y0 + 8., source_box: [x0, y0, x1, y0 + 8.], raw: raw.into(), text: text.into(), status }
    }

    fn page() -> (Vec<Unit>, Vec<Word>, Vec<NativeAxis>) {
        let words = vec![
            word(0, 77., 93., 143., "歳入", "歳入"),
            word(1, 133., 173., 143., "7,894,751", "7,894,751"),
            word(2, 221., 229., 143., DASH, ""),
            word(3, 249., 289., 143., "9,533,850", "9,533,850"),
            word(4, 300., 308., 143., DASH, ""),
            word(5, 77., 93., 157., "歳出", "歳出"),
            word(6, 249., 289., 157., "4,519,411", "4,519,411"),
        ];
        let units = vec![Unit::Plain(vec![
            Line::text("歳入7,894,751　△9,533,850".into(), vec![0, 1, 3]),
            Line::text("歳出　4,519,411".into(), vec![5, 6]),
        ])];
        let axes = vec![NativeAxis::Right; words.len()];
        (units, words, axes)
    }

    fn restore(units: &mut [Unit], words: &mut [Word], axes: &[NativeAxis]) {
        let bars: Vec<bool> = words.iter().map(|w| w.raw == DASH).collect();
        restore_bars(units, words, axes, &bars);
    }

    fn texts(units: &[Unit]) -> Vec<String> {
        units.iter().flat_map(lines_of).map(|l| l.text.clone()).collect()
    }

    #[test]
    fn a_dash_between_two_words_of_its_line_is_read_there() {
        let (mut units, mut words, axes) = page();
        restore(&mut units, &mut words, &axes);
        // Before the 「△」 of the amount after it; the dash after the line's last word stays out.
        assert_eq!(texts(&units), ["歳入7,894,751　－　△9,533,850", "歳出　4,519,411"]);
        let Unit::Plain(lines) = &units[0] else { unreachable!() };
        assert_eq!(lines[0].words, [0, 1, 2, 3]);
        assert_eq!((words[2].text.as_str(), words[2].status), ("－", WordStatus::Used));
        assert_eq!((words[4].text.as_str(), words[4].status), ("", WordStatus::Empty));
    }

    #[test]
    fn a_dash_between_two_words_of_a_cell_is_read_in_the_cell() {
        let mut words = vec![word(0, 183., 199., 283., "〒（", "〒（"), word(1, 215., 223., 283., DASH, ""), word(2, 239., 247., 283., "）", "）"), word(3, 215., 223., 320., DASH, "")];
        let cell = |row: usize, y0: f32, text: &str, ids: Vec<usize>| TableCell { row, col: 0, rowspan: 1, colspan: 1, x0: 170., y0, x1: 260., y1: y0 + 30., text: text.into(), words: ids };
        let table = Table { x0: 170., y0: 270., x1: 260., y1: 330., rows: 2, cols: 1, cells: vec![cell(0, 270., "〒（　）", vec![0, 2]), cell(1, 300., "", vec![])] };
        let mut units = vec![Unit::Plain(vec![Line { text: table.render(), words: vec![], table: Some(table) }])];
        let axes = vec![NativeAxis::Right; words.len()];
        restore(&mut units, &mut words, &axes);
        let Unit::Plain(lines) = &units[0] else { unreachable!() };
        let table = lines[0].table.as_ref().unwrap();
        assert_eq!((table.cells[0].text.as_str(), table.cells[0].words.as_slice()), ("〒（　－　）", [0, 1, 2].as_slice()));
        assert_eq!(lines[0].text, table.render());
        // A dash alone in its cell is not this rule's.
        assert_eq!((table.cells[1].text.as_str(), words[3].status), ("", WordStatus::Empty));
    }

    #[test]
    fn dashes_in_one_gap_keep_their_order() {
        let (mut units, mut words, mut axes) = page();
        words.push(word(7, 190., 198., 143., DASH, ""));
        axes.push(NativeAxis::Right);
        restore(&mut units, &mut words, &axes);
        assert_eq!(texts(&units)[0], "歳入7,894,751　－　－　△9,533,850");
        let Unit::Plain(lines) = &units[0] else { unreachable!() };
        assert_eq!(lines[0].words, [0, 1, 7, 2, 3]);
    }

    #[test]
    fn a_dash_whose_place_is_not_unique_stays_out() {
        // Another line's word in the gap.
        let (mut units, mut words, axes) = page();
        words[6].y0 = 143.;
        words[6].y1 = 151.;
        words[6].x0 = 180.;
        words[6].x1 = 215.;
        restore(&mut units, &mut words, &axes);
        assert_eq!(texts(&units)[0], "歳入7,894,751　△9,533,850");
        // A second line on the dash's baseline around it.
        let (mut units, mut words, axes) = page();
        for id in [5, 6] {
            words[id].y0 = 143.;
            words[id].y1 = 151.;
        }
        words[5].x0 = 200.;
        words[5].x1 = 216.;
        words[6].x0 = 232.;
        words[6].x1 = 246.;
        restore(&mut units, &mut words, &axes);
        assert_eq!(texts(&units), ["歳入7,894,751　△9,533,850", "歳出　4,519,411"]);
        // A line whose words do not spell its text.
        let (mut units, mut words, axes) = page();
        let Unit::Plain(lines) = &mut units[0] else { unreachable!() };
        lines[0].text = "歳入7,894,751　計9,533,850".into();
        restore(&mut units, &mut words, &axes);
        assert_eq!(texts(&units)[0], "歳入7,894,751　計9,533,850");
        assert_eq!(words[2].status, WordStatus::Empty);
        // A dash set down the page, or one whose direction the source does not give.
        for axis in [NativeAxis::Down, NativeAxis::Compatibility] {
            let (mut units, mut words, mut axes) = page();
            axes[2] = axis;
            restore(&mut units, &mut words, &axes);
            assert_eq!(texts(&units)[0], "歳入7,894,751　△9,533,850");
        }
        // A dash the source does not certify.
        let (mut units, mut words, axes) = page();
        restore_bars(&mut units, &mut words, &axes, &[false; 7]);
        assert_eq!(texts(&units)[0], "歳入7,894,751　△9,533,850");
    }
}
