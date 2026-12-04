//! Read a quoted table row that breaks at the bottom of a tier as one row.
//!
//! An amendment quotes a ruled row inline: the frame sits centered on the
//! line that carries the 「…」を「…」に改め text (its host line), with 「 at
//! the frame's top right and 」 at its bottom left. When the frame reaches the
//! bottom of the tier, its sides end at the tier rule with no closing rule,
//! and the frame continues, open at the top, at the top of the same tier on
//! the next host line. Each printed line inside the broken cell continues in
//! the line at the same offset from the frame's right side.
//!
//! The pair is proven only by the rules: an open-bottom frame abutting the
//! tier's bottom rule and an open-top frame of the same width abutting the
//! tier's top rule, nearest to each other in that tier, whose cell lines
//! continue line for line. The host lines of that tier which carry frames are
//! then read in page order: the host line's words and each frame by height,
//! the brackets with their frame, and the continuation with its first part.
use crate::lines::PageRules;
use crate::trace::{Line, Table, TableCell, Unit, Word, WordStatus};
use std::collections::{BTreeMap, BTreeSet};

/// Rule coordinates are exact source operators; this absorbs float noise.
const RULE: f32 = 1.0;

fn near(a: f32, b: f32, t: f32) -> bool {
    (a - b).abs() <= t
}

#[derive(Clone, Debug)]
struct Segment {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    /// Horizontal rules across the segment, ascending, including closed ends.
    caps: Vec<f32>,
    top: bool,
    bottom: bool,
}

impl Segment {
    fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    fn center(&self) -> f32 {
        (self.x0 + self.x1) / 2.0
    }
    fn contains(&self, w: &Word) -> bool {
        let (cx, cy) = ((w.x0 + w.x1) / 2.0, (w.y0 + w.y1) / 2.0);
        self.x0 < cx && cx < self.x1 && self.y0 < cy && cy < self.y1
    }
    /// Cell boundaries top to bottom: open ends are boundaries too.
    fn bounds(&self) -> Vec<f32> {
        let mut b = vec![self.y0];
        b.extend(self.caps.iter().copied().filter(|&y| y > self.y0 + RULE && y < self.y1 - RULE));
        b.push(self.y1);
        b
    }
}

/// Two-sided frames from the rules. A vertical that could pair with more than
/// one other vertical belongs to a wider grid, not to an inline frame.
fn segments(r: &PageRules) -> Vec<Segment> {
    let mut pairs = Vec::new();
    for (i, l) in r.vertical.iter().enumerate() {
        for (j, rt) in r.vertical.iter().enumerate() {
            if rt.x > l.x + 12.0 && near(l.y0, rt.y0, RULE) && near(l.y1, rt.y1, RULE) {
                let caps: Vec<f32> = r
                    .horizontal
                    .iter()
                    .filter(|h| near(h.x0, l.x, RULE) && near(h.x1, rt.x, RULE) && h.y >= l.y0 - RULE && h.y <= l.y1 + RULE)
                    .map(|h| h.y)
                    .collect();
                if !caps.is_empty() {
                    pairs.push((i, j, caps));
                }
            }
        }
    }
    let mut uses = BTreeMap::new();
    for (i, j, _) in &pairs {
        *uses.entry(*i).or_insert(0) += 1;
        *uses.entry(*j).or_insert(0) += 1;
    }
    let mut pieces: Vec<Segment> = pairs
        .into_iter()
        .filter(|(i, j, _)| uses[i] == 1 && uses[j] == 1)
        .map(|(i, j, caps)| {
            let (l, rt) = (&r.vertical[i], &r.vertical[j]);
            Segment { x0: l.x, x1: rt.x, y0: l.y0, y1: l.y1, top: false, bottom: false, caps }
        })
        .collect();
    // A frame's sides may be drawn per cell; pieces that meet at a shared rule
    // are one frame.
    pieces.sort_by(|a, b| a.x0.total_cmp(&b.x0).then(a.y0.total_cmp(&b.y0)));
    let mut frames: Vec<Segment> = Vec::new();
    for p in pieces {
        match frames.last_mut() {
            Some(f) if near(f.x0, p.x0, RULE) && near(f.x1, p.x1, RULE) && near(f.y1, p.y0, RULE) && p.caps.iter().any(|&y| near(y, p.y0, RULE)) => {
                f.y1 = p.y1;
                f.caps.extend(p.caps);
            }
            _ => frames.push(p),
        }
    }
    for f in &mut frames {
        f.caps.sort_by(f32::total_cmp);
        f.caps.dedup_by(|a, b| near(*a, *b, RULE));
        f.top = f.caps.iter().any(|&y| near(y, f.y0, RULE));
        f.bottom = f.caps.iter().any(|&y| near(y, f.y1, RULE));
    }
    frames
}

/// The long rule a tier edge abuts: it spans `x0..x1` and lies within `gap` of `y`
/// on the given side.
fn tier_rule(r: &PageRules, x0: f32, x1: f32, y: f32, below: bool, gap: f32) -> Option<f32> {
    let hits: Vec<f32> = r
        .horizontal
        .iter()
        .filter(|h| h.x0 <= x0 + RULE && h.x1 >= x1 - RULE)
        .map(|h| h.y)
        .filter(|&hy| if below { hy >= y - RULE && hy - y <= gap } else { hy <= y + RULE && y - hy <= gap })
        .collect();
    (hits.len() == 1).then(|| hits[0])
}

fn usable(w: &Word) -> bool {
    w.status == WordStatus::Used
        && !w.text.trim().is_empty()
        && [w.x0, w.y0, w.x1, w.y1].iter().all(|v| v.is_finite())
        && w.x0 < w.x1
        && w.y0 < w.y1
}

/// Printed lines of one cell, right to left, each top to bottom.
fn columns(ids: &[usize], words: &[Word], em: f32) -> Vec<Vec<usize>> {
    let mut sorted = ids.to_vec();
    sorted.sort_by(|&a, &b| {
        let (wa, wb) = (&words[a], &words[b]);
        (wb.x0 + wb.x1).total_cmp(&(wa.x0 + wa.x1))
    });
    let mut cols: Vec<(f32, Vec<usize>)> = Vec::new();
    for id in sorted {
        let c = (words[id].x0 + words[id].x1) / 2.0;
        match cols.last_mut() {
            Some((x, v)) if near(*x, c, em * 0.5) => v.push(id),
            _ => cols.push((c, vec![id])),
        }
    }
    cols.into_iter()
        .map(|(_, mut v)| {
            v.sort_by(|&a, &b| words[a].y0.total_cmp(&words[b].y0));
            v
        })
        .collect()
}

fn center_x(ids: &[usize], words: &[Word]) -> f32 {
    ids.iter().map(|&i| (words[i].x0 + words[i].x1) / 2.0).sum::<f32>() / ids.len() as f32
}

fn text_of(ids: &[usize], words: &[Word]) -> String {
    ids.iter().map(|&i| words[i].text.as_str()).collect()
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

struct Cell {
    y0: f32,
    y1: f32,
    lines: Vec<Vec<usize>>,
}

fn cells(s: &Segment, inside: &[usize], words: &[Word], em: f32) -> Vec<Cell> {
    s.bounds()
        .windows(2)
        .map(|b| {
            let ids: Vec<usize> = inside
                .iter()
                .copied()
                .filter(|&i| {
                    let cy = (words[i].y0 + words[i].y1) / 2.0;
                    b[0] < cy && cy < b[1]
                })
                .collect();
            Cell { y0: b[0], y1: b[1], lines: columns(&ids, words, em) }
        })
        .collect()
}

/// The broken cell's lines continue at the same offset from the frame's right
/// side; a line continues only if it reaches the bottom, and the continuation
/// starts at the top.
fn join_broken(a: &Segment, last: &Cell, b: &Segment, first: &Cell, words: &[Word], em: f32) -> Option<Vec<Vec<usize>>> {
    let reaches = |l: &[usize]| l.iter().map(|&i| words[i].y1).fold(f32::MIN, f32::max) >= a.y1 - em;
    let mut joined: Vec<Vec<usize>> = last.lines.clone();
    let mut taken = BTreeSet::new();
    for line in &first.lines {
        if line.iter().map(|&i| words[i].y0).fold(f32::MAX, f32::min) > b.y0 + em {
            return None;
        }
        let offset = b.x1 - center_x(line, words);
        let hits: Vec<usize> = last
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| near(a.x1 - center_x(l, words), offset, em * 0.25))
            .map(|(k, _)| k)
            .collect();
        let [k] = hits[..] else { return None };
        if !reaches(&last.lines[k]) || !taken.insert(k) {
            return None;
        }
        joined[k].extend(line.iter().copied());
    }
    Some(joined)
}

fn cell_of(lines: &[Vec<usize>], words: &[Word], col: usize, rect: (f32, f32, f32, f32)) -> TableCell {
    let ids: Vec<usize> = lines.iter().flatten().copied().collect();
    TableCell {
        row: 0,
        col,
        rowspan: 1,
        colspan: 1,
        x0: rect.0,
        y0: rect.1,
        x1: rect.2,
        y1: rect.3,
        text: text_of(&ids, words),
        words: ids,
    }
}

fn table_of(cells: Vec<TableCell>) -> Table {
    let f = |g: fn(&TableCell) -> f32, max: bool| {
        cells.iter().map(g).fold(if max { f32::MIN } else { f32::MAX }, |a, b| if max { a.max(b) } else { a.min(b) })
    };
    Table {
        x0: f(|c| c.x0, false),
        y0: f(|c| c.y0, false),
        x1: f(|c| c.x1, true),
        y1: f(|c| c.y1, true),
        rows: 1,
        cols: cells.len(),
        cells,
    }
}

/// An existing table line must already read the segment's cells exactly;
/// otherwise rebuilding it here could drop an upstream reading.
fn same_cells(t: &Table, cells: &[TableCell]) -> bool {
    t.rows == 1
        && t.cells.len() == cells.len()
        && t.cells.iter().zip(cells).all(|(a, b)| {
            let (mut wa, mut wb) = (a.words.clone(), b.words.clone());
            wa.sort_unstable();
            wb.sort_unstable();
            a.row == 0 && a.col == b.col && wa == wb && squeeze(&a.text) == squeeze(&b.text)
        })
}

fn line_ids(l: &Line) -> Vec<usize> {
    l.words
        .iter()
        .copied()
        .chain(l.table.iter().flat_map(|t| t.cells.iter().flat_map(|c| c.words.iter().copied())))
        .collect()
}

fn owners(units: &[Unit]) -> BTreeMap<usize, usize> {
    let mut counts = BTreeMap::new();
    let mut add = |lines: &[Line]| {
        for id in lines.iter().flat_map(line_ids) {
            *counts.entry(id).or_insert(0) += 1;
        }
    };
    for unit in units {
        match unit {
            Unit::Plain(lines) => add(lines),
            Unit::Shinkyu { preamble, after, before, outside, .. } => {
                add(preamble);
                for lines in after.iter().chain(before).chain(outside) {
                    add(lines)
                }
            }
        }
    }
    counts
}

/// One frame as it is read: its table and the brackets around it.
struct Frame {
    table: Table,
    open: Option<usize>,
    close: Option<usize>,
}

enum Item {
    Word(usize),
    Frame(usize),
    /// A continuation is read with its first part.
    Skip,
}

/// Rebuild the lines of one tier. Returns the replaced line range and the
/// lines read in page order, or `None` when any part is not uniquely proven.
fn sequence_tier(
    lines: &[Line],
    words: &[Word],
    segs: &[Segment],
    pairs: &[(usize, usize)],
    tier: (f32, f32),
    own: &BTreeMap<usize, usize>,
    em: f32,
) -> Option<(std::ops::Range<usize>, Vec<Line>)> {
    let (top, bottom) = tier;
    let in_tier = |w: &Word| {
        let cy = (w.y0 + w.y1) / 2.0;
        top < cy && cy < bottom
    };
    let tier_segs: Vec<usize> = (0..segs.len())
        .filter(|&i| segs[i].y0 >= top - RULE && segs[i].y1 <= bottom + RULE)
        .collect();
    let inside: BTreeMap<usize, Vec<usize>> = tier_segs
        .iter()
        .map(|&s| (s, words.iter().filter(|w| usable(w) && segs[s].contains(w)).map(|w| w.id).collect()))
        .collect();
    let framed: BTreeSet<usize> = inside.values().flatten().copied().collect();
    // Brackets belong to the frame whose corner they sit at.
    let mut open = BTreeMap::new();
    let mut close = BTreeMap::new();
    let mut brackets = BTreeSet::new();
    for w in words.iter().filter(|w| usable(w) && in_tier(w) && !framed.contains(&w.id)) {
        let (is_open, is_close) = (w.text == "「", w.text == "」");
        if !is_open && !is_close {
            continue;
        }
        let at: Vec<usize> = tier_segs
            .iter()
            .copied()
            .filter(|&s| {
                let g = &segs[s];
                if is_open {
                    near(w.x1, g.x1, em * 0.4) && g.y0 - w.y1 >= -em * 0.25 && g.y0 - w.y1 <= em * 0.5
                } else {
                    near(w.x0, g.x0, em * 0.4) && w.y0 - g.y1 >= -em * 0.25 && w.y0 - g.y1 <= em * 0.5
                }
            })
            .collect();
        match at[..] {
            [] => {}
            [s] => {
                let slot = if is_open { &mut open } else { &mut close };
                if slot.insert(s, w.id).is_some() {
                    return None;
                }
                brackets.insert(w.id);
            }
            _ => return None,
        }
    }
    let first_of: BTreeMap<usize, usize> = pairs.iter().map(|&(a, b)| (b, a)).collect();
    let second_of: BTreeMap<usize, usize> = pairs.iter().copied().collect();
    for (&a, &b) in &second_of {
        if close.contains_key(&a) || open.contains_key(&b) {
            return None;
        }
    }
    // Existing table lines that read a whole segment.
    let tables: Vec<&Table> = lines.iter().filter_map(|l| l.table.as_ref()).collect();
    let built = |s: usize| -> Vec<TableCell> {
        let g = &segs[s];
        cells(g, &inside[&s], words, em)
            .iter()
            .enumerate()
            .map(|(k, c)| cell_of(&c.lines, words, k, (g.x0, c.y0, g.x1, c.y1)))
            .collect()
    };
    let existing = |s: usize| -> Option<&Table> {
        let g = &segs[s];
        let hits: Vec<&Table> = tables
            .iter()
            .copied()
            .filter(|t| near(t.x0, g.x0, RULE) && near(t.x1, g.x1, RULE) && near(t.y0, g.y0, RULE) && near(t.y1, g.y1, RULE))
            .collect();
        (hits.len() == 1).then(|| hits[0])
    };
    // Every frame on a host line that is read here must be a table already or
    // a proven pair; other host lines are left as they are.
    let mut frames: BTreeMap<usize, Frame> = BTreeMap::new();
    let mut readable = BTreeSet::new();
    for &s in &tier_segs {
        if first_of.contains_key(&s) {
            continue;
        }
        if let Some(&b) = second_of.get(&s) {
            let (ga, gb) = (&segs[s], &segs[b]);
            let (a_cells, b_cells) = (cells(ga, &inside[&s], words, em), cells(gb, &inside[&b], words, em));
            let (last, first) = (a_cells.last()?, b_cells.first()?);
            let joined = join_broken(ga, last, gb, first, words, em)?;
            for part in [s, b] {
                if let Some(t) = existing(part) {
                    if !same_cells(t, &built(part)) {
                        return None;
                    }
                } else if tables.iter().any(|t| t.cells.iter().any(|c| c.words.iter().any(|id| inside[&part].contains(id)))) {
                    return None;
                }
            }
            let mut out = Vec::new();
            for (k, c) in a_cells[..a_cells.len() - 1].iter().enumerate() {
                out.push(cell_of(&c.lines, words, k, (ga.x0, c.y0, ga.x1, c.y1)));
            }
            out.push(cell_of(
                &joined,
                words,
                out.len(),
                (gb.x0.min(ga.x0), first.y0.min(last.y0), gb.x1.max(ga.x1), first.y1.max(last.y1)),
            ));
            for c in &b_cells[1..] {
                out.push(cell_of(&c.lines, words, out.len(), (gb.x0, c.y0, gb.x1, c.y1)));
            }
            frames.insert(s, Frame { table: table_of(out), open: open.get(&s).copied(), close: close.get(&b).copied() });
            readable.insert(s);
            readable.insert(b);
            continue;
        }
        if inside[&s].is_empty() {
            continue;
        }
        // Without a proven pair only closed frames quoted on their line are
        // read: both caps drawn and both brackets at the corners.
        if pairs.is_empty() && !(segs[s].top && segs[s].bottom && open.contains_key(&s) && close.contains_key(&s)) {
            continue;
        }
        if let Some(t) = existing(s) {
            if same_cells(t, &built(s)) {
                frames.insert(s, Frame { table: t.clone(), open: open.get(&s).copied(), close: close.get(&s).copied() });
                readable.insert(s);
            }
        }
    }
    // Host lines: frames centered on the same x.
    let mut hosts: Vec<(f32, Vec<usize>)> = Vec::new();
    let mut by_x: Vec<usize> = tier_segs.iter().copied().filter(|s| !inside[s].is_empty() || second_of.contains_key(s) || first_of.contains_key(s)).collect();
    by_x.sort_by(|&a, &b| segs[b].center().total_cmp(&segs[a].center()));
    for s in by_x {
        match hosts.last_mut() {
            Some((x, v)) if near(*x, segs[s].center(), em * 0.3) => v.push(s),
            _ => hosts.push((segs[s].center(), vec![s])),
        }
    }
    let read: Vec<&(f32, Vec<usize>)> = hosts.iter().filter(|(_, v)| v.iter().all(|s| readable.contains(s))).collect();
    for &(a, b) in pairs {
        let on = |s: usize| read.iter().any(|(_, v)| v.contains(&s));
        if !on(a) || !on(b) {
            return None;
        }
    }
    let bracket_owner: BTreeMap<usize, usize> = open.iter().chain(close.iter()).map(|(&s, &w)| (w, s)).collect();
    let mut affected: BTreeSet<usize> = BTreeSet::new();
    let mut out: Vec<Line> = Vec::new();
    for (x, segs_here) in &read {
        let host: Vec<usize> = words
            .iter()
            .filter(|w| usable(w) && in_tier(w) && !framed.contains(&w.id) && !brackets.contains(&w.id))
            .filter(|w| near((w.x0 + w.x1) / 2.0, *x, em * 0.3))
            .map(|w| w.id)
            .collect();
        let mut items: Vec<(f32, Item)> = host.iter().map(|&i| (words[i].y0, Item::Word(i))).collect();
        for &s in segs_here {
            affected.extend(inside[&s].iter().copied());
            let item = if first_of.contains_key(&s) { Item::Skip } else { Item::Frame(s) };
            items.push((segs[s].y0, item));
        }
        affected.extend(host.iter().copied());
        items.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut run: Vec<usize> = Vec::new();
        let mut last_y1: Option<f32> = None;
        let flush = |run: &mut Vec<usize>, out: &mut Vec<Line>| {
            if !run.is_empty() {
                out.push(Line::text(text_of(run, words), std::mem::take(run)));
            }
        };
        for (_, item) in items {
            match item {
                Item::Word(i) => {
                    // Host words between frames are set solid; a gap is not this layout.
                    if last_y1.is_some_and(|y| words[i].y0 - y > em) {
                        return None;
                    }
                    last_y1 = Some(words[i].y1);
                    run.push(i);
                }
                Item::Skip => last_y1 = None,
                Item::Frame(s) => {
                    let f = &frames[&s];
                    run.extend(f.open);
                    flush(&mut run, &mut out);
                    out.push(Line { text: f.table.render(), words: Vec::new(), table: Some(f.table.clone()) });
                    run.extend(f.close);
                    last_y1 = None;
                }
            }
        }
        flush(&mut run, &mut out);
    }
    for (w, s) in &bracket_owner {
        if read.iter().any(|(_, v)| v.contains(s)) {
            affected.insert(*w);
        }
    }
    // The lines to replace hold exactly these words and are contiguous.
    let hit: Vec<usize> = (0..lines.len()).filter(|&i| line_ids(&lines[i]).iter().any(|id| affected.contains(id))).collect();
    let (&first, &last) = (hit.first()?, hit.last()?);
    if hit.len() != last - first + 1 {
        return None;
    }
    let old: Vec<usize> = lines[first..=last].iter().flat_map(line_ids).collect();
    let new: Vec<usize> = out.iter().flat_map(line_ids).collect();
    let (mut o, mut n) = (old.clone(), new.clone());
    o.sort_unstable();
    n.sort_unstable();
    if o != n || o.windows(2).any(|p| p[0] == p[1]) || old.iter().any(|id| own.get(id) != Some(&1) || !affected.contains(id)) {
        return None;
    }
    for l in &lines[first..=last] {
        if l.table.is_none() && squeeze(&l.text) != squeeze(&text_of(&l.words, words)) {
            return None;
        }
    }
    let bag = |ls: &[Line]| {
        let mut b = BTreeMap::new();
        for c in ls.iter().flat_map(|l| l.text.chars().collect::<Vec<_>>()).filter(|c| !c.is_whitespace()) {
            *b.entry(c).or_insert(0) += 1;
        }
        b
    };
    (bag(&lines[first..=last]) == bag(&out)).then_some((first..last + 1, out))
}

/// Whether `order` reads a cell built here from a broken frame: whole printed
/// lines right to left, each optionally continued by a line that starts at the
/// cell's top left of every first part, after a first part that reaches the
/// bottom. Source-order checks use this when the joined cell's two strips make
/// a plain right-to-left order impossible.
pub(crate) fn continued_cell_order(cols: &[crate::vertical::Col], order: &[usize]) -> bool {
    let em = cols.iter().map(|c| c.x1 - c.x).fold(f32::INFINITY, f32::min);
    if cols.is_empty() || !em.is_finite() || em <= 0.0 || order.len() != cols.len() {
        return false;
    }
    let top = cols.iter().map(|c| c.y).fold(f32::INFINITY, f32::min);
    let bottom = cols.iter().map(|c| c.y1).fold(f32::NEG_INFINITY, f32::max);
    let center = |c: &crate::vertical::Col| (c.x + c.x1) / 2.0;
    // Printed lines by x; each holds its words top to bottom.
    let mut lines: Vec<(f32, Vec<usize>)> = Vec::new();
    let mut by_x: Vec<&crate::vertical::Col> = cols.iter().collect();
    by_x.sort_by(|a, b| center(b).total_cmp(&center(a)).then(a.y.total_cmp(&b.y)));
    for c in by_x {
        match lines.last_mut() {
            Some((x, v)) if near(*x, center(c), em * 0.5) => v.push(c.id),
            _ => lines.push((center(c), vec![c.id])),
        }
    }
    let of = |id: usize| cols.iter().find(|c| c.id == id);
    let mut at = 0;
    let mut used = BTreeSet::new();
    let (mut firsts, mut seconds) = (Vec::new(), Vec::new());
    // The whole printed line starting at `at`, top to bottom.
    let line_at = |at: usize| -> Option<usize> {
        let first = *order.get(at)?;
        let k = lines.iter().position(|(_, v)| v[0] == first)?;
        (order.get(at..at + lines[k].1.len())? == lines[k].1.as_slice()).then_some(k)
    };
    while at < order.len() {
        let Some(k) = line_at(at).filter(|&k| used.insert(k)) else { return false };
        at += lines[k].1.len();
        firsts.push(lines[k].0);
        let reaches = lines[k].1.iter().filter_map(|&id| of(id)).map(|c| c.y1).fold(f32::NEG_INFINITY, f32::max) >= bottom - em;
        if let Some(j) = line_at(at).filter(|&j| !used.contains(&j)) {
            let starts = lines[j].1.iter().filter_map(|&id| of(id)).map(|c| c.y).fold(f32::INFINITY, f32::min) <= top + em;
            if reaches && starts && lines[j].0 < lines[k].0 - em {
                used.insert(j);
                at += lines[j].1.len();
                seconds.push(lines[j].0);
            }
        }
    }
    let descending = |v: &[f32]| v.windows(2).all(|w| w[1] < w[0]);
    !seconds.is_empty()
        && descending(&firsts)
        && descending(&seconds)
        && seconds.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)) < firsts.iter().fold(f32::INFINITY, |a, &b| a.min(b))
}

/// Broken pairs and the tier each lies in.
fn pairs(r: &PageRules, segs: &[Segment], words: &[Word]) -> Vec<((usize, usize), (f32, f32))> {
    let widths: Vec<f32> = words.iter().filter(|w| usable(w) && segs.iter().any(|s| s.contains(w))).map(|w| w.x1 - w.x0).collect();
    if widths.is_empty() {
        return Vec::new();
    }
    let mut sorted = widths;
    sorted.sort_by(f32::total_cmp);
    let em = sorted[sorted.len() / 2];
    let edges = |a: &Segment, b: &Segment| -> Option<(f32, f32)> {
        let bottom = tier_rule(r, b.x0, a.x1, a.y1, true, em)?;
        let top = tier_rule(r, b.x0, a.x1, b.y0, false, em)?;
        let split = r.horizontal.iter().any(|h| h.x0 <= b.x0 + RULE && h.x1 >= a.x1 - RULE && h.y > top + RULE && h.y < bottom - RULE);
        (!split && top < a.y0).then_some((top, bottom))
    };
    let opens: Vec<usize> = (0..segs.len()).filter(|&i| segs[i].top && !segs[i].bottom).collect();
    let conts: Vec<usize> = (0..segs.len()).filter(|&i| !segs[i].top && segs[i].bottom).collect();
    let nearest_left = |a: usize| {
        conts
            .iter()
            .copied()
            .filter(|&b| near(segs[a].width(), segs[b].width(), RULE) && segs[b].x1 <= segs[a].x0 + RULE && edges(&segs[a], &segs[b]).is_some())
            .max_by(|&p, &q| segs[p].x1.total_cmp(&segs[q].x1))
    };
    let nearest_right = |b: usize| {
        opens
            .iter()
            .copied()
            .filter(|&a| near(segs[a].width(), segs[b].width(), RULE) && segs[b].x1 <= segs[a].x0 + RULE && edges(&segs[a], &segs[b]).is_some())
            .min_by(|&p, &q| segs[p].x0.total_cmp(&segs[q].x0))
    };
    opens
        .iter()
        .filter_map(|&a| {
            let b = nearest_left(a)?;
            (nearest_right(b) == Some(a)).then(|| ((a, b), edges(&segs[a], &segs[b]).unwrap()))
        })
        .collect()
}

pub(crate) fn restore(units: &mut [Unit], words: &[Word], rules: Option<&PageRules>) {
    let Some(rules) = rules else { return };
    let segs = segments(rules);
    let found = pairs(rules, &segs, words);
    if found.is_empty() {
        return;
    }
    let mut ems: Vec<f32> = words.iter().filter(|w| usable(w) && segs.iter().any(|s| s.contains(w))).map(|w| w.x1 - w.x0).collect();
    ems.sort_by(f32::total_cmp);
    let em = ems[ems.len() / 2];
    let mut tiers: BTreeMap<(i64, i64), Vec<(usize, usize)>> = BTreeMap::new();
    for (p, (top, bottom)) in found {
        tiers.entry(((top * 100.0) as i64, (bottom * 100.0) as i64)).or_default().push(p);
    }
    let own = owners(units);
    let mut start = 0;
    while start < units.len() {
        if !matches!(units[start], Unit::Plain(_)) {
            start += 1;
            continue;
        }
        let mut end = start;
        let mut positions = Vec::new();
        let mut lines = Vec::new();
        while end < units.len() {
            let Unit::Plain(ls) = &units[end] else { break };
            for (li, line) in ls.iter().enumerate() {
                positions.push((end, li));
                lines.push(line.clone());
            }
            end += 1;
        }
        let mut edits = Vec::new();
        for (&(top, bottom), ps) in &tiers {
            let tier = (top as f32 / 100.0, bottom as f32 / 100.0);
            // A tier whose broken pairs are not proven still reads the lines
            // that carry only closed frames.
            if let Some(edit) = sequence_tier(&lines, words, &segs, ps, tier, &own, em).or_else(|| sequence_tier(&lines, words, &segs, &[], tier, &own, em)) {
                edits.push(edit);
            }
        }
        // Later ranges first so earlier positions stay valid; overlapping edits are not proven.
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        if edits.windows(2).any(|w| w[1].0.end > w[0].0.start) {
            start = end;
            continue;
        }
        for (range, new) in edits {
            // Replace within the run: the first unit takes the new lines and the
            // other replaced lines are removed from their units.
            let (u0, l0) = positions[range.start];
            let mut removals: Vec<(usize, usize)> = positions[range.start + 1..range.end].to_vec();
            removals.sort_by(|a, b| b.cmp(a));
            for (ui, li) in removals {
                let Unit::Plain(ls) = &mut units[ui] else { unreachable!() };
                ls.remove(li);
            }
            let Unit::Plain(ls) = &mut units[u0] else { unreachable!() };
            ls.splice(l0..l0 + 1, new);
        }
        start = end;
    }
}
