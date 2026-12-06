//! 字下げ: each Word paragraph takes the indentation of its original lines.
//!
//! The original sets every line of a provision on an em grid below the top of
//! its column (or right of its left edge in horizontal text): 条 and 項 start
//! at the top and continue one em lower, 号 start one em lower and continue two
//! em lower, and so on. A paragraph's first line gives the first-line indent,
//! its later original lines the indent of the following lines when they agree
//! on one; when they do not (the parser joined a heading, a signature or a
//! line of another region into the paragraph), only the first line is
//! indented.
//!
//! Lines bind to Word paragraphs by scalar position in the field, as in
//! `paragraph_gaps`: when the original lines do not spell the start of the
//! field text, nothing in that field is indented.
use crate::paragraph_gaps::compact;
use kanpo_parser::{
    media::{Block, Document, Field, Inline},
    trace::{Line, PageTrace, Role, WordStatus},
    Analysis,
};
use kanpo_pdf::rules::HRule;
use std::collections::BTreeMap;

/// Indents deeper than this are layout (forms, signatures set at the foot),
/// not provision structure.
const MAX_LEVEL: i32 = 10;

#[derive(Default, Debug)]
pub(crate) struct Indents {
    /// Per field (Paragraph, After, Before): start position of every bound
    /// original line → its indent level in em (deeper than [`MAX_LEVEL`]
    /// too), or `None` when the line is off the em grid or not made of
    /// measured glyphs.
    lines: [BTreeMap<usize, Option<i32>>; 3],
    /// Per field: start position of every bound original line → how many em
    /// before the end of its column it ends, when that is on the em grid.
    ends: [BTreeMap<usize, (i32, usize)>; 3],
    /// Per field: start positions of the lines of one square glyph, measured
    /// only along their region's axis.
    squares: [std::collections::BTreeSet<usize>; 3],
    /// Per field: positions where a line's second part, set apart at the
    /// foot of its column, starts a Word paragraph of its own.
    splits: [std::collections::BTreeSet<usize>; 3],
    /// Per field: start position of an original line whose second part is
    /// set at the foot of its column ([`parts`], or a line or region of its
    /// own the page sets in that line) → that part's position, how many em
    /// before the end of the column it ends, the em the line needs in a Word
    /// line (indent, characters, one em for the tab and that end) and its
    /// type size in points.
    pairs: [BTreeMap<usize, (usize, i32, usize, f32)>; 3],
    /// Per field: start position of a line written as one Word paragraph,
    /// its second part after a tab ([`Indents::split`]) → that part's
    /// position and how many em before the end it ends.
    tabbed: [BTreeMap<usize, (usize, i32)>; 3],
    /// Per field: start position of every bound measured line → its page,
    /// axis, center across the reading axis, and its column's top.
    origins: [BTreeMap<usize, (usize, usize, f32, f32)>; 3],
    /// Every column of a bound region: field, axis, top and its certified
    /// end.
    frames: Vec<(usize, usize, f32, Option<f32>)>,
    /// Per field: start positions of the lines of a run set against the end
    /// of their column ([`Indents::end_indent`]) though some of them start no
    /// deeper than a provision.
    flush: [std::collections::BTreeSet<usize>; 3],
    /// Per field: start positions of the lines that start deeper than any
    /// provision below the top of a column the region's tables show
    /// ([`columns_beside`]), on the em grid or off it: a horizontal line is
    /// measured in the height of its glyphs, a little more than its pitch,
    /// so far down a column it may stand off the grid from one top and on
    /// it from another.
    deep: [std::collections::BTreeSet<usize>; 3],
    /// Per field: start position of every line whose level counts
    /// characters of the type size of its glyphs ([`type_sizes`]) → that
    /// size in half-points. It may differ from the size of a paragraph
    /// joined from lines of several sizes (a signer in 8pt and the 9pt
    /// heading after it).
    typed: [BTreeMap<usize, usize>; 3],
    /// Per field: start positions of the lines set in the middle of their
    /// column ([`Indents::centred`]).
    centred: [std::collections::BTreeSet<usize>; 3],
    /// Per field: start position of a heading in larger type ([`LARGER`])
    /// that stands off the em grid, on a half em step below the top of its
    /// column, where a line of the same type and another length stands as
    /// deep in that column or in a column of the field certified as long,
    /// or where another heading of the page is shown to stand so → its
    /// depth in half ems (an odd number, at most twice [`MAX_LEVEL`]).
    halves: [BTreeMap<usize, i32>; 3],
    /// Per field: start position of a line of one glyph set deeper than any
    /// provision, within four em of the end of its column ([`Unit`]).
    units: [BTreeMap<usize, Unit>; 3],
    /// The paragraph asked about before the latest one, and the latest
    /// ([`Indents::written`]).
    written: std::cell::Cell<[Option<Written>; 2]>,
}

/// A line of one glyph set toward the end of its column (the unit 「円」
/// under the last heading of a list set without rules).
#[derive(Clone, Copy, Debug)]
struct Unit {
    /// How many em before the certified end of its column the glyph stops.
    gap: f32,
    /// The start position of the line before it, when that line is a Word
    /// paragraph of its own that reaches the end of the column: the glyph
    /// stands under the end of that line.
    under: Option<usize>,
}

/// A paragraph the writer asked about.
#[derive(Clone, Copy, Debug)]
struct Written {
    field: usize,
    position: usize,
    /// Where its text ends in Word, in twips from the edge of its column:
    /// known for one original line set from that edge whose characters are
    /// all one em wide.
    end: Option<i32>,
}

/// A column of a field on one page: the page, axis, the center across the
/// reading axis of the line that starts there, and the column's top and end
/// along it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Column {
    pub page: usize,
    pub axis: usize,
    pub cross: f32,
    pub top: f32,
    pub end: f32,
}

/// A measured line in its column.
#[derive(Clone, Copy)]
struct Placed {
    field: usize,
    axis: usize,
    page: usize,
    /// The bound region and the column number in it.
    column: (usize, usize),
    /// The column's length from its top to its certified end.
    measure: Option<f32>,
    position: usize,
    /// How many em below the top of its column the line starts.
    depth: f32,
    length: f32,
    em: f32,
}

/// The original lines after the first line of a Word paragraph.
#[derive(Debug, PartialEq)]
enum Rest {
    /// The paragraph is one original line.
    None,
    /// Every measured later line starts at this level: the continuation.
    Measured(i32),
    /// The later lines do not give one continuation: none is measured, they
    /// start at different levels, or they start where no provision continues
    /// (two em or more above the first line, or more than three em below
    /// it). The parser joined other material into the paragraph (a heading,
    /// a signature, a line of another region).
    Unknown,
}

pub(crate) fn index(f: Field) -> usize {
    match f {
        Field::Paragraph => 0,
        Field::After => 1,
        Field::Before => 2,
    }
}

fn field_of(role: Role) -> Option<Field> {
    match role {
        Role::Body | Role::Preamble => Some(Field::Paragraph),
        Role::After => Some(Field::After),
        Role::Before => Some(Field::Before),
        Role::Outside => None,
    }
}

/// A measured line: start and end along the reading axis, em, and its span
/// across the reading axis.
type Extent = (f32, f32, f32, [f32; 2]);

/// The [`Extent`] and axis of a line made of bound original glyphs: axis 1
/// for vertical lines, 0 for horizontal ones. A line of one square glyph
/// (the 「等」 a provision wraps onto) shows no axis of its own; it is
/// measured along `axis`, its region's, when that is given.
fn start(page: &PageTrace, line: &Line, axis: Option<usize>) -> Option<(Extent, usize)> {
    if line.table.is_some() {
        return None;
    }
    extent(page, &line.words, axis)
}

/// The [`Extent`] and axis of the Words `ids`, as [`start`] measures a line.
fn extent(page: &PageTrace, ids: &[usize], axis: Option<usize>) -> Option<(Extent, usize)> {
    if ids.is_empty() {
        return None;
    }
    let mut u: Option<[f32; 4]> = None;
    let mut sizes = vec![];
    for &id in ids {
        let w = page.words.get(id)?;
        if w.status != WordStatus::Used {
            return None;
        }
        let b = page.original_glyph_bounds(id)?;
        sizes.push((b[2] - b[0], b[3] - b[1]));
        u = Some(u.map_or(b, |u| [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])]));
    }
    let u = u?;
    let (w, h) = (u[2] - u[0], u[3] - u[1]);
    let square = (w / h - 1.).abs() <= 0.1 && sizes.len() == 1;
    if h > 1.5 * w || (square && axis == Some(1)) {
        let em = body_em(sizes.iter().map(|s| (s.0, s.1)))?;
        (em > 0.).then_some(((u[1], u[3], em, [u[0], u[2]]), 1))
    } else if w > 1.5 * h || (square && axis == Some(0)) {
        let em = body_em(sizes.iter().map(|s| (s.1, s.0)))?;
        (em > 0.).then_some(((u[0], u[2], em, [u[1], u[3]]), 0))
    } else {
        None
    }
}

/// The em of a line from its Words' (size across the line, length along it):
/// the size that sets most of the line's length. A super- or subscript
/// (「10⁻⁶」, 「I₂」) is set smaller over a short run and does not change the
/// grid the line's body text stands on.
pub(crate) fn body_em(words: impl Iterator<Item = (f32, f32)>) -> Option<f32> {
    let words = words.collect::<Vec<_>>();
    let like = |a: f32, b: f32| (a - b).abs() <= 0.1 * a.max(b);
    let weight = |s: f32| words.iter().filter(|w| like(w.0, s)).map(|w| w.1).sum::<f32>();
    let size = words
        .iter()
        .map(|w| w.0)
        .max_by(|a, b| weight(*a).total_cmp(&weight(*b)).then(a.total_cmp(b)))?;
    words.iter().map(|w| w.0).filter(|s| like(*s, size)).reduce(f32::min)
}

/// The original lines inside the cells of a table line, as (scalar offset in
/// the line's compact text, level in em below the top of its cell). The text
/// follows the order [`kanpo_parser::trace::Table::render`] writes the cells
/// in. The cells of a table column set their text one inset from the cell's
/// edge; the inset is the least any cell of the column keeps before its
/// highest line (a label set at the top of its cell), so a cell continued
/// from the page before, whose lines all continue an item, is measured from
/// its own edge too. Columns keep their own inset: a table drawn without
/// rules has edges the parser places, not the original's. A line off
/// the em grid has no level. Nothing is measured in a table whose cells do
/// not spell the line, nor in a cell whose Words do not spell the cell or are
/// not all measured along the table's axis.
fn cell_levels(page: &PageTrace, line: &Line) -> Vec<(usize, Option<i32>)> {
    let Some(table) = &line.table else { return vec![] };
    let mut order = table.cells.iter().collect::<Vec<_>>();
    order.sort_by_key(|c| (c.row, c.col));
    if order.iter().map(|c| compact(&c.text)).collect::<String>() != compact(&line.text) {
        return vec![];
    }
    let cells = order.iter().map(|c| cell_lines(page, &c.words, &c.text)).collect::<Vec<_>>();
    let mut axes = [0, 0];
    for (axis, _) in cells.iter().flatten() {
        axes[*axis] += 1;
    }
    let axis = if axes[1] >= axes[0] { 1 } else { 0 };
    let edge = |c: &kanpo_parser::trace::TableCell| if axis == 1 { c.y0 } else { c.x0 };
    let far = |c: &kanpo_parser::trace::TableCell| if axis == 1 { c.y1 } else { c.x1 };
    let mut insets = BTreeMap::<usize, f32>::new();
    for (c, l) in order.iter().zip(&cells) {
        let Some((_, lines)) = l.as_ref().filter(|l| l.0 == axis) else { continue };
        if let Some(s) = lines.iter().filter(|l| l.3.is_some()).map(|l| l.1).reduce(f32::min) {
            let inset = insets.entry(c.col).or_insert(f32::INFINITY);
            *inset = inset.min(s - edge(c));
        }
    }
    // A line placed in its cell rather than set on the grid: centered (as
    // far from both edges), or a cell's only line set against its far edge.
    // A centered line still keeps to the grid after a line of its cell that
    // reaches the far edge (it continues that line's paragraph, one em in
    // and one em short), and so does one that starts where such a line, or
    // a line not centered, of its cell starts (the items of a list at one
    // depth, the first of them included). So does the line of a cell that
    // continues the outline of its column one or more ems in, as far from
    // both edges only because its column is two ems wider than it.
    let indented = crate::layout::indented_cells(table, page, axis);
    let measured = order
        .iter()
        .zip(&cells)
        .map(|(cell, lines)| {
            let (Some((_, lines)), Some(&inset)) = (lines.as_ref().filter(|l| l.0 == axis), insets.get(&cell.col)) else {
                return vec![];
            };
            let top = edge(cell) + inset;
            let reaches = |l: &(usize, f32, f32, Option<f32>)| l.3.is_some_and(|em| far(cell) - l.2 <= inset + 0.5 * em);
            let centred = |l: &(usize, f32, f32, Option<f32>)| {
                l.3.is_some_and(|em| ((l.1 - edge(cell)) - (far(cell) - l.2)).abs() <= 0.5 * em)
            };
            let wraps = |j: usize| j.checked_sub(1).is_some_and(|i| reaches(&lines[i]));
            let gridded = (0..lines.len()).filter(|&j| !centred(&lines[j]) || wraps(j)).map(|j| lines[j].1).collect::<Vec<_>>();
            let one = lines.len() == 1;
            lines
                .iter()
                .enumerate()
                .map(|(j, l @ &(k, s, _, em))| {
                    let level = em
                        .map(|em| (s - top) / em)
                        .filter(|v| (v - v.round()).abs() <= 0.2 && *v > -0.5)
                        .map(|v| v.round() as i32);
                    let set = wraps(j) || gridded.iter().any(|g| em.is_some_and(|em| (g - s).abs() <= 0.2 * em));
                    let placed = (centred(l) && !set && !indented.contains(&(cell.row, cell.col))) || (one && reaches(l));
                    (k, level.filter(|&v| v == 0 || !placed))
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    // A cell's only line that fills its cell from one or more ems in to the
    // far edge is set at that indent, not against the far edge, when a label
    // of its column that stops short of the far edge keeps the same indent
    // (「剰余金の配当」 under 「新株の発行」): lines set against the far
    // edge start together only when they are as long.
    let only = |i: usize| {
        let (cell, (_, lines)) = (order[i], cells[i].as_ref().filter(|l| l.0 == axis)?);
        let (&[(_, s, e, Some(em))], Some(&inset)) = (&lines[..], insets.get(&cell.col)) else { return None };
        let v = (s - edge(cell) - inset) / em;
        ((v - v.round()).abs() <= 0.2).then_some((cell, s, em, v.round() as i32, far(cell) - e <= inset + 0.5 * em))
    };
    let mut measured = measured;
    for i in 0..order.len() {
        let Some((cell, s, em, level, true)) = only(i) else { continue };
        let label = (0..order.len()).filter(|&j| j != i).filter_map(|j| Some((only(j)?, measured[j].first()?.1))).any(
            |((other, o_s, o_em, o_level, o_reaches), kept)| {
                other.col == cell.col
                    && (other.colspan, other.rowspan) == (cell.colspan, cell.rowspan)
                    && (edge(other) - edge(cell)).abs() <= 0.5
                    && (far(other) - far(cell)).abs() <= 0.5
                    && !o_reaches
                    && kept == Some(o_level)
                    && o_level == level
                    && (o_s - s).abs() <= 0.2 * em
                    && (o_em - em).abs() <= 0.1 * em
            },
        );
        if level >= 1 && label {
            measured[i][0].1 = Some(level);
        }
    }
    let mut out = vec![];
    let mut at = 0;
    for (cell, lines) in order.iter().zip(&measured) {
        out.extend(lines.iter().map(|&(k, level)| (at + k, level)));
        at += compact(&cell.text).chars().count();
    }
    out
}

/// The lines of one cell for [`cell_levels`]: its axis, and per line its
/// offset within the cell, start and end along the axis, and em (`None` for a
/// fragment set smaller than the cell's lines, [`FRAGMENT`]). The Words, in
/// reading order, start a new line where they leave the band across the
/// axis of the Word before.
fn cell_lines(page: &PageTrace, ids: &[usize], text: &str) -> Option<(usize, Vec<(usize, f32, f32, Option<f32>)>)> {
    if ids.is_empty() {
        return None;
    }
    // The Words spell the cell as listed, or line by line once the Words of
    // each line are read along it (checked below): the parser lists a Word
    // set across its line (「MHz」 in one em of a vertical line) after the
    // other Words of that line.
    let listed = ids.iter().map(|&id| page.words.get(id).map(|w| compact(&w.text))).collect::<Option<String>>()?
        == compact(text);
    let own = ids.iter().map(|&id| extent(page, &[id], None)).collect::<Vec<_>>();
    let mut axes = [0, 0];
    for e in own.iter().flatten() {
        axes[e.1] += 1;
    }
    let axis = if axes[1] >= axes[0] { 1 } else { 0 };
    // A Word of no shape of its own along either axis (「））」, two
    // half-width glyphs as long as they are wide), in a cell whose other
    // Words show its axis and at least as long along it as it is wide, is
    // measured along that axis only inside a line:
    // it continues the band of the Word before and so starts no line.
    let words = ids
        .iter()
        .zip(&own)
        .map(|(&id, e)| match e {
            Some((e, a)) if *a == axis => Some((id, *e, false, false)),
            // A Word shaped along the other axis (「MHz」 set across one em
            // of a vertical line) is measured only inside a line too, and
            // leaves the line its own band.
            Some(_) => along(page, id, axis).filter(|_| axes[axis] > 0).map(|e| (id, e, true, true)),
            None => match extent(page, &[id], Some(axis)) {
                Some((e, a)) => (a == axis).then_some((id, e, false, false)),
                None => along(page, id, axis).filter(|e| axes[axis] > 0 && e.1 - e.0 >= e.2).map(|e| (id, e, true, false)),
            },
        })
        .collect::<Option<Vec<_>>>()?;
    let mut lines: Vec<(usize, f32, f32, Vec<(f32, f32)>)> = vec![];
    let mut read: Vec<Vec<(f32, usize)>> = vec![];
    let mut band: Option<[f32; 2]> = None;
    let mut at = 0;
    for (id, (s, e, em, cross), loose, across) in words {
        // Lines set solid (their pitch the em) touch across the axis by a
        // sliver of their glyph bounds; a Word of the same line shares
        // most of its band.
        let joins = band.is_some_and(|b| {
            b[1].min(cross[1]) - b[0].max(cross[0]) > SAME_LINE * (b[1] - b[0]).min(cross[1] - cross[0])
        });
        match (lines.last_mut(), read.last_mut()) {
            (Some(l), Some(r)) if joins => {
                l.1 = l.1.min(s);
                l.2 = l.2.max(e);
                if !loose {
                    l.3.push((em, e - s));
                }
                r.push((s, id));
            }
            _ if loose => return None,
            _ => {
                lines.push((at, s, e, vec![(em, e - s)]));
                read.push(vec![(s, id)]);
            }
        }
        if !across {
            band = Some(cross);
        }
        at += compact(&page.words[id].text).chars().count();
    }
    if !listed {
        let mut spelled = String::new();
        for line in &mut read {
            line.sort_by(|a, b| a.0.total_cmp(&b.0));
            spelled.extend(line.iter().map(|&(_, id)| compact(&page.words[id].text)));
        }
        if spelled != compact(text) {
            return None;
        }
    }
    let ems = lines.iter().map(|l| body_em(l.3.iter().copied())).collect::<Vec<_>>();
    let typical = body_em(lines.iter().zip(&ems).filter_map(|(l, e)| Some(((*e)?, l.3.iter().map(|w| w.1).sum()))))?;
    Some((
        axis,
        lines
            .iter()
            .zip(ems)
            .map(|(l, e)| (l.0, l.1, l.2, e.filter(|e| *e >= FRAGMENT * typical)))
            .collect(),
    ))
}

/// The share of the narrower band across the reading axis two Words must
/// overlap by to stand in one line of a cell.
const SAME_LINE: f32 = 0.25;

/// The [`Extent`] of the used Word `id` along `axis`, whatever its shape.
fn along(page: &PageTrace, id: usize, axis: usize) -> Option<Extent> {
    if page.words.get(id)?.status != WordStatus::Used {
        return None;
    }
    let b = page.original_glyph_bounds(id)?;
    Some(if axis == 1 { (b[1], b[3], b[2] - b[0], [b[0], b[2]]) } else { (b[0], b[2], b[3] - b[1], [b[1], b[3]]) })
}

/// The type sizes of a page's horizontal text: (height of a glyph box,
/// type size) for each box height the page sets solid Words in. A
/// horizontal font's glyph box runs from its ascent to its descent, a few
/// hundredths of the type size taller than the step from one character to
/// the next (8.18 pt boxes on an 8 pt pitch), and the lines of a form stand
/// on the grid of that step: nine characters in is 8.8 box heights. The
/// type size of a box height is the step per character of most Words of
/// three or more full-width characters set in it (a Word spread or squeezed
/// to fill a measure steps otherwise), known when at least three Words and
/// half of them agree on it within a half per cent and it is no larger than
/// the box and at most a tenth smaller.
fn type_sizes(page: &PageTrace) -> Vec<(f32, f32)> {
    let wide = |c: char| matches!(c, '\u{3000}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF01}'..='\u{FF60}' | '\u{FFE0}'..='\u{FFE6}');
    // (box height, step per character) of each solid horizontal Word.
    let mut steps = page
        .words
        .iter()
        .filter(|w| w.status == WordStatus::Used)
        .filter_map(|w| {
            let text = compact(&w.text);
            let n = text.chars().count();
            let b = page.original_glyph_bounds(w.id)?;
            let (width, height) = (b[2] - b[0], b[3] - b[1]);
            (n >= 3 && text.chars().all(wide) && width > 1.5 * height).then_some((height, width / n as f32))
        })
        .collect::<Vec<_>>();
    steps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![];
    for group in steps.chunk_by(|a, b| b.0 - a.0 <= 0.005 * a.0) {
        let height = group[0].0;
        let agree = |step: f32| group.iter().filter(|s| (s.1 - step).abs() <= 0.005 * step).count();
        let Some(step) = group.iter().map(|s| s.1).max_by(|a, b| agree(*a).cmp(&agree(*b)).then(b.total_cmp(a))) else {
            continue;
        };
        if agree(step) >= 3 && 2 * agree(step) >= group.len() && step <= height && step >= 0.9 * height {
            out.push((height, step));
        }
    }
    out
}

/// A line set below this share of the em its region's lines mostly use is
/// a fragment set beside a line (a subscript the parser reads as a line of
/// its own), not a line on the region's grid.
const FRAGMENT: f32 = 0.6;

/// Blanks inside a line are measured up to four characters (`spacing`); a
/// gap wider than this many em sets two parts of the line apart.
const SET_APART: f32 = 4.5;

/// A line made of two parts set apart along it (the date at the head of a
/// column and the signer at its foot, set in one line): the scalars of the
/// head and the extents of head and tail, when exactly one gap between
/// consecutive Words is wider than [`SET_APART`] em and the Words spell the
/// line.
fn parts(page: &PageTrace, line: &Line, axis: usize) -> Option<(usize, Extent, Extent)> {
    if line.table.is_some() || line.words.len() < 2 {
        return None;
    }
    let words = line
        .words
        .iter()
        .map(|&id| {
            let (e, a) = extent(page, &[id], Some(axis))?;
            (a == axis).then(|| (e, compact(&page.words[id].text).chars().count()))
        })
        .collect::<Option<Vec<_>>>()?;
    if line.words.iter().map(|&id| compact(&page.words[id].text)).collect::<String>() != compact(&line.text) {
        return None;
    }
    let em = words.iter().map(|w| w.0 .2).reduce(f32::min)?;
    let mut gaps = words
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[1].0 .0 - w[0].0 .1 > SET_APART * em)
        .map(|(k, _)| k + 1);
    let k = gaps.next().filter(|_| gaps.next().is_none())?;
    let (head, _) = extent(page, &line.words[..k], Some(axis)).filter(|e| e.1 == axis)?;
    let (tail, _) = extent(page, &line.words[k..], Some(axis)).filter(|e| e.1 == axis)?;
    Some((words[..k].iter().map(|w| w.1).sum(), head, tail))
}

/// Replace the blank before scalar `at` of `runs` (spaces, or the newline
/// that ends the line before) with one tab: the text from `at` goes on in
/// the Word paragraph before it, after a tab stop.
fn join(runs: &mut [Inline], at: usize) {
    let mut seen = 0;
    // The blank written since the last character (run, byte offset,
    // length) and where scalar `at` is written (run, byte offset).
    let mut blank: Vec<(usize, usize, usize)> = vec![];
    let mut here = None;
    'runs: for (k, run) in runs.iter().enumerate() {
        match run {
            Inline::Text { text, .. } => {
                for (i, c) in text.char_indices() {
                    if c.is_whitespace() {
                        blank.push((k, i, c.len_utf8()));
                    } else if seen == at {
                        here = Some((k, i));
                        break 'runs;
                    } else {
                        blank.clear();
                        seen += 1;
                    }
                }
            }
            Inline::Table { .. } | Inline::Image { .. } => {
                seen += scalars(std::slice::from_ref(run));
                blank.clear();
                if seen > at {
                    return;
                }
            }
        }
    }
    let Some((k, i)) = here.filter(|_| at > 0) else { return };
    // The tab goes right before the character, in its run.
    if let Inline::Text { text, .. } = &mut runs[k] {
        text.insert(i, '\t');
    }
    for &(k, i, len) in blank.iter().rev() {
        if let Inline::Text { text, .. } = &mut runs[k] {
            text.replace_range(i..i + len, "");
        }
    }
}

/// The scalars of `runs`, counted as [`paragraphs`] counts them.
fn scalars(runs: &[Inline]) -> usize {
    runs.iter()
        .map(|r| match r {
            Inline::Text { text, .. } => text.chars().filter(|c| !c.is_whitespace()).count(),
            Inline::Table { table } => table.rows.iter().flatten().map(|cell| scalars(cell)).sum(),
            Inline::Image { .. } => 0,
        })
        .sum()
}

/// Whether the `n` scalars at `position` are exactly one bound original line.
fn single_line(lines: &BTreeMap<usize, Option<i32>>, position: usize, n: usize) -> bool {
    lines.range(position..position + n).map(|(p, _)| *p).eq([position])
}

/// The runs that end a line, from each Word after its first to its end
/// (start, end along `axis`): the cells of boxes or columns the parser reads
/// into one line end with such runs.
fn trailing(page: &PageTrace, line: &Line, axis: usize) -> Vec<(f32, f32)> {
    if line.table.is_some() {
        return vec![];
    }
    (1..line.words.len())
        .filter_map(|k| extent(page, &line.words[k..], Some(axis)).filter(|e| e.1 == axis).map(|e| (e.0 .0, e.0 .1)))
        .collect()
}

/// The column of each measured line: lines whose extents along the reading
/// axis overlap share a column. A region the parser reads as one may hold
/// columns set side by side (two 段 of a horizontal form); each has its own
/// top, and a line is indented from the top of its own column. Columns side
/// by side share a band across the reading axis; lines set apart in their own
/// band (a signature at the foot, after the last full line) are not a column,
/// and the region keeps a single top. Neither is a single line set between
/// the lines of one other column, sharing a row with none of them (a
/// signature at the foot of a column of short lines): it belongs to that
/// column, for lines of columns set side by side stand in the same rows.
#[cfg(test)]
fn columns(lines: &[Option<Extent>]) -> Vec<Option<usize>> {
    columns_beside(lines, &[]).0
}

/// A table of a region along its reading axis: start, end, and its span
/// across the axis.
type Beside = (f32, f32, [f32; 2]);

/// [`columns`] of the lines of a region that also holds `tables`. Columns
/// whose lines share no band stand side by side all the same when each
/// holds a table inside its own extent and, with those tables, shares a
/// band with every other (a 段 that opens with the end of a statement and
/// sets its next heading below, beside the 段 holding the heading of the
/// first): a line set apart at the foot of a column holds no table. The
/// flag tells whether the tables showed the columns.
fn columns_beside(lines: &[Option<Extent>], tables: &[Beside]) -> (Vec<Option<usize>>, bool) {
    let mut order = (0..lines.len())
        .filter(|&i| lines[i].is_some())
        .collect::<Vec<_>>();
    order.sort_by(|&a, &b| lines[a].unwrap().0.total_cmp(&lines[b].unwrap().0));
    let mut out = vec![None; lines.len()];
    let (mut column, mut end) = (0, f32::NEG_INFINITY);
    for (k, i) in order.into_iter().enumerate() {
        let (s, e, _, _) = lines[i].unwrap();
        if k > 0 && s >= end {
            column += 1;
        }
        end = if k > 0 && s < end { end.max(e) } else { e };
        out[i] = Some(column);
    }
    // A single line sharing a row with no line of another column, set
    // inside the band of exactly one other column and below its top (past
    // the end of its lines: else they would share a column), belongs to that
    // column.
    let rows = |out: &[Option<usize>], c: usize| {
        lines
            .iter()
            .zip(out)
            .filter(move |(_, o)| **o == Some(c))
            .filter_map(|(l, _)| l.map(|l| l.3))
            .collect::<Vec<_>>()
    };
    let overlap = |x: [f32; 2], y: [f32; 2]| x[0] < y[1] && y[0] < x[1];
    for c in 0..=column {
        let own = rows(&out, c);
        let [x] = own[..] else { continue };
        let start = |c: usize| {
            lines
                .iter()
                .zip(&out)
                .filter(|(_, o)| **o == Some(c))
                .filter_map(|(l, _)| l.map(|l| l.0))
                .fold(f32::INFINITY, f32::min)
        };
        let others = (0..=column).filter(|&d| d != c).map(|d| (d, rows(&out, d))).collect::<Vec<_>>();
        if others.iter().any(|(_, r)| r.iter().any(|y| overlap(x, *y))) {
            continue;
        }
        let band = |r: &[[f32; 2]]| r.iter().fold([f32::INFINITY, f32::NEG_INFINITY], |b, y| [b[0].min(y[0]), b[1].max(y[1])]);
        let mut within = others
            .iter()
            .filter(|(d, r)| !r.is_empty() && overlap(x, band(r)) && start(*d) <= start(c));
        if let (Some((d, _)), None) = (within.next(), within.next()) {
            for o in out.iter_mut().filter(|o| **o == Some(c)) {
                *o = Some(*d);
            }
        }
    }
    // A single line that starts where the column before it ends, with no
    // gutter between them, in rows of its own (「（単位：百万円）」 set flush
    // after a title, in the row below it), belongs to that column, though it
    // shares a row with a column further on.
    for c in 1..=column {
        let mine = (0..lines.len()).filter(|&i| out[i] == Some(c)).collect::<Vec<_>>();
        let [i] = mine[..] else { continue };
        let Some((s, _, em, x)) = lines[i] else { continue };
        let Some(d) = out.iter().flatten().copied().filter(|&d| d < c).max() else { continue };
        let before = (0..lines.len()).filter(|&j| out[j] == Some(d)).filter_map(|j| lines[j]).collect::<Vec<_>>();
        let end = before.iter().map(|l| l.1).fold(f32::NEG_INFINITY, f32::max);
        if s - end < GUTTER * em && !before.iter().any(|l| overlap(x, l.3)) {
            out[i] = Some(d);
        }
    }
    let used = out.iter().flatten().copied().collect::<std::collections::BTreeSet<_>>();
    let bands = used
        .iter()
        .map(|&c| {
            rows(&out, c).into_iter().fold([f32::INFINITY, f32::NEG_INFINITY], |b, x| {
                [b[0].min(x[0]), b[1].max(x[1])]
            })
        })
        .collect::<Vec<_>>();
    let side_by_side = bands.iter().enumerate().all(|(a, x)| {
        bands
            .iter()
            .enumerate()
            .all(|(b, y)| a == b || (x[0] < y[1] && y[0] < x[1]))
    });
    // Columns of one measure (the two 段 of a page, one holding a table
    // the lines here do not measure beside the other's notes) stand side by
    // side though their measured lines share no band: each holds a line as
    // long as the longest of every other, over most of its own extent.
    let measure = used
        .iter()
        .map(|&c| {
            let own = lines.iter().zip(&out).filter(|(_, o)| **o == Some(c)).filter_map(|(l, _)| *l).collect::<Vec<_>>();
            let longest = own.iter().map(|l| l.1 - l.0).fold(0., f32::max);
            let em = own.iter().map(|l| l.2).fold(f32::INFINITY, f32::min);
            (longest, em, own.len())
        })
        .collect::<Vec<_>>();
    let one_measure = measure.len() >= 2
        && measure.iter().all(|m| m.2 >= 2 && m.0 >= MEASURE * m.1 && (m.0 - measure[0].0).abs() <= 0.5 * m.1);
    if !side_by_side && !one_measure {
        match tabled(lines, tables) {
            Some(columns) => return (columns, true),
            None => out.iter_mut().flatten().for_each(|o| *o = 0),
        }
    }
    (out, false)
}

/// The columns the lines and tables of a region show together, when its
/// lines alone show none ([`columns_beside`]): lines and tables whose extents
/// along the reading axis overlap share a column. `None` unless there are
/// two or more, each holds a line and a table, and each shares a band across
/// the axis with every other.
fn tabled(lines: &[Option<Extent>], tables: &[Beside]) -> Option<Vec<Option<usize>>> {
    let mut all = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| l.map(|l| (l.0, l.1, l.3, Some(i))))
        .chain(tables.iter().map(|t| (t.0, t.1, t.2, None)))
        .collect::<Vec<_>>();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![None; lines.len()];
    // Per column: its band, and whether it holds a line and a table.
    let mut found: Vec<([f32; 2], bool, bool)> = vec![];
    let mut end = f32::NEG_INFINITY;
    for (s, e, band, line) in all {
        if found.is_empty() || s >= end {
            found.push((band, false, false));
            end = e;
        }
        end = end.max(e);
        let column = found.len() - 1;
        let f = &mut found[column];
        *f = ([f.0[0].min(band[0]), f.0[1].max(band[1])], f.1 || line.is_some(), f.2 || line.is_none());
        if let Some(i) = line {
            out[i] = Some(column);
        }
    }
    let beside = found.iter().enumerate().all(|(a, x)| {
        found.iter().enumerate().all(|(b, y)| a == b || (x.0[0] < y.0[1] && y.0[0] < x.0[1]))
    });
    (found.len() >= 2 && found.iter().all(|f| f.1 && f.2) && beside).then_some(out)
}

/// The least length, in em, of the longest line of each of two columns of
/// one measure ([`columns`]): the measure of a 段, not of a short signature.
const MEASURE: f32 = 20.;

/// The least gutter, in em, between columns set side by side.
const GUTTER: f32 = 0.5;

/// The end of every column of `lines`, by column number: the end most
/// provision lines (starting at most [`MAX_LEVEL`] em below `tops`) reach,
/// when at least two do, unless every wrapped line ends past it at one
/// furthest end. A line ending in hanging punctuation (ぶら下げ)
/// runs past the end and is no evidence of it. A line its paragraph
/// continues after (it wraps) is set to the end of its column: it alone
/// shows the end when no provision line reaches past it. A column with
/// neither ends at `frame`, the end the page's foot rule fixes ([`FOOT_GAP`]),
/// when the furthest of its lines, at any depth, ends there: no line runs
/// past the frame, and a line reaching it shows the page's frame is set
/// there. Without that evidence a column has no known end.
fn column_ends(
    lines: &[(Option<Extent>, bool, bool)],
    columns: &[Option<usize>],
    tops: &BTreeMap<usize, f32>,
    frame: Option<f32>,
) -> BTreeMap<usize, f32> {
    let mut ends = BTreeMap::<usize, Vec<(f32, f32, bool)>>::new();
    for ((l, hangs, wraps), c) in lines.iter().zip(columns) {
        if let (Some((s, end, e, _)), Some(c), false) = (l, c, hangs) {
            if (s - tops[c]) / e <= MAX_LEVEL as f32 + 0.2 {
                ends.entry(*c).or_default().push((*end, *e, *wraps));
            }
        }
    }
    let mut out = ends
        .into_iter()
        .filter_map(|(c, ends)| {
            let em = ends.iter().map(|e| e.1).reduce(f32::min)?;
            let count = |x: f32| ends.iter().filter(|e| (e.0 - x).abs() <= 0.1 * em).count();
            let end = ends
                .iter()
                .map(|e| e.0)
                .max_by(|a, b| count(*a).cmp(&count(*b)).then(a.total_cmp(b)))?;
            let last = ends.iter().map(|e| e.0).reduce(f32::max)?;
            if count(end) >= 2 {
                // A column cannot end before a line that wraps inside it.
                // Short items (「［同左］」) may share an end no wrapped line
                // reaches. When every wrapped line ends past it, at the
                // column's furthest end, the column ends there.
                let mut wrapped = ends.iter().filter(|e| e.2).peekable();
                let short = wrapped.peek().is_some()
                    && wrapped.all(|e| e.0 > end + 0.1 * em && (e.0 - last).abs() <= 0.1 * em);
                return Some((c, if short { last } else { end }));
            }
            ends.iter()
                .any(|e| e.2 && (e.0 - last).abs() <= 0.1 * em)
                .then_some((c, last))
        })
        .collect::<BTreeMap<_, _>>();
    let Some(frame) = frame else { return out };
    let mut furthest = BTreeMap::<usize, (f32, f32)>::new();
    for ((l, hangs, _), c) in lines.iter().zip(columns) {
        if let (Some((_, end, e, _)), Some(c), false) = (l, c, hangs) {
            let f = furthest.entry(*c).or_insert((*end, *e));
            *f = (f.0.max(*end), f.1.min(*e));
        }
    }
    for (c, (end, em)) in furthest {
        if (end - frame).abs() <= 0.1 * em {
            out.entry(c).or_insert(end);
        }
    }
    out
}

/// The rule the paper draws across its foot, on a page shown turned a
/// quarter (wider than tall): there it runs down the page's far side, past
/// every glyph. `paint` is what the page paints, as boxes; the rule is a
/// box thinner than 2 pt spanning most of the page's height, when exactly
/// one is painted there. The lines of such a page run the length of the
/// paper, and the frame of its columns ends [`FOOT_GAP`] before this rule
/// as it does above the foot rule of an upright page.
fn side_foot(page: &PageTrace, paint: &[[f64; 4]]) -> Option<f32> {
    if page.width <= page.height {
        return None;
    }
    let far = (0..page.words.len())
        .filter_map(|id| page.original_glyph_bounds(id))
        .map(|b| b[2])
        .reduce(f32::max)?;
    let mut beyond = paint
        .iter()
        .filter(|b| b[2] - b[0] < 2. && b[3] - b[1] >= 0.8 * page.height as f64 && b[0] > far as f64);
    match (beyond.next(), beyond.next()) {
        (Some(b), None) => Some(((b[0] + b[2]) / 2.) as f32),
        _ => None,
    }
}

/// How far above the rule drawn across the foot of a page the frame of its
/// columns ends, in points. Of the 637 columns of the lowest band whose own
/// lines certify their end on the pages of the corpus that draw such a rule,
/// 544 end 3.9 to 4.2 pt above it, in text of 6 pt and 8 pt alike; 88 end
/// 1 em or more higher (pages set in four bands, whose frame ends 12.2 pt
/// above the rule, and columns of short lines), and 5 run down to within
/// 2 pt of the rule. No line runs past its frame, so a column whose furthest
/// line ends here is not set in a higher frame; one whose lines run further
/// down is not matched.
const FOOT_GAP: f32 = 4.2;

/// The rule a page draws across its foot, below every glyph: a horizontal
/// rule spanning most of the page's width, when exactly one is drawn there.
fn foot(page: &PageTrace, rules: &[HRule]) -> Option<f32> {
    let bottom = (0..page.words.len())
        .filter_map(|id| page.original_glyph_bounds(id))
        .map(|b| b[3])
        .reduce(f32::max)?;
    let mut below = rules.iter().filter(|r| r.x1 - r.x0 >= 0.8 * page.width && r.y > bottom);
    match (below.next(), below.next()) {
        (Some(r), None) => Some(r.y),
        _ => None,
    }
}

/// The least depth, in em, of a line set in the middle of its column
/// ([`Indents::centred`]): a line nearer the top is a provision that happens
/// to end as far from the end.
const CENTRED_LEAD: f32 = 2.;

/// A line set in type at least this many times the em of its region's text
/// is a heading in larger type: it is placed by its own em, not on the grid
/// of the text.
const LARGER: f32 = 1.1;

/// (top, em) of every column of `lines`, by column number.
fn column_tops(lines: &[Option<Extent>], columns: &[Option<usize>]) -> BTreeMap<usize, (f32, f32)> {
    let mut out = BTreeMap::<usize, (f32, f32)>::new();
    for (l, c) in lines.iter().zip(columns) {
        if let (Some((s, _, e, _)), Some(c)) = (l, c) {
            let t = out.entry(*c).or_insert((*s, *e));
            *t = (t.0.min(*s), t.1.min(*e));
        }
    }
    out
}

impl Indents {
    /// `rules` are the horizontal rules each page draws and `paint` what
    /// each page paints (`comparison_rules::paint`), both by page; either
    /// may be empty.
    pub(crate) fn new(
        analysis: &Analysis,
        documents: &[Document],
        rules: &[Vec<HRule>],
        paint: &[Option<Vec<[f64; 4]>>],
    ) -> Self {
        let mut out = Indents::default();
        let rules = if rules.len() == analysis.pages.len() { rules } else { &[] };
        let paint = if paint.len() == analysis.pages.len() { paint } else { &[] };
        let feet = analysis
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| rules.get(i).and_then(|r| foot(p, r)))
            .collect::<Vec<_>>();
        let sides = analysis
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| paint.get(i).and_then(|b| side_foot(p, b.as_ref()?)))
            .collect::<Vec<_>>();
        // Pass 1: the line starts of every region, and the column tops
        // (region minima) per field and axis across the document. Regions
        // outside every field are kept in reading order: the parser may
        // still write one of their lines into a field (a 条 caption or a
        // 備考 set beside a table).
        struct R {
            page: usize,
            field: Option<usize>,
            axis: usize,
            /// (text, extent, whether only its region's axis measures it)
            lines: Vec<(String, Option<Extent>, bool)>,
            /// The head scalars and the extents of the two parts of a line
            /// set apart along it ([`parts`]).
            parts: Vec<Option<(usize, Extent, Extent)>>,
            /// The runs that end each line ([`trailing`]).
            trailing: Vec<Vec<(f32, f32)>>,
            /// The lines inside the cells of each table line ([`cell_levels`]).
            cells: Vec<Vec<(usize, Option<i32>)>>,
            /// The tables of the region along its axis.
            tables: Vec<Beside>,
        }
        let mut regions = vec![];
        let sizes = analysis.pages.iter().map(type_sizes).collect::<Vec<_>>();
        let mut tops: BTreeMap<(usize, usize), Vec<f32>> = BTreeMap::new();
        // Per field: the column tops of vertical regions on upright pages,
        // with the page's height. A page shown turned a quarter (a form set
        // across the paper) carries the paper's vertical columns as
        // horizontal lines read from its left edge, which is the paper's
        // top: those lines stand on the same tops.
        let mut paper: BTreeMap<usize, Vec<(f32, f32)>> = BTreeMap::new();
        for (pi, page) in analysis.pages.iter().enumerate() {
            for region in &page.regions {
                let field = field_of(region.role).map(index);
                let starts = region.lines.iter().map(|l| start(page, l, None)).collect::<Vec<_>>();
                let mut axes = [0, 0];
                for s in starts.iter().flatten() {
                    axes[s.1] += 1;
                }
                let axis = if axes[1] >= axes[0] { 1 } else { 0 };
                let lines = region
                    .lines
                    .iter()
                    .zip(&starts)
                    .map(|(line, s)| match s {
                        Some(s) => (compact(&line.text), (s.1 == axis).then_some(s.0), false),
                        None => {
                            let square = (axes[axis] > 0).then(|| start(page, line, Some(axis))).flatten();
                            (compact(&line.text), square.map(|s| s.0), square.is_some())
                        }
                    })
                    .collect::<Vec<_>>();
                let typical = body_em(lines.iter().filter_map(|l| l.1.map(|e| (e.2, e.1 - e.0))));
                let lines = lines
                    .into_iter()
                    .map(|(t, e, sq)| (t, e.filter(|e| typical.is_none_or(|em| e.2 >= FRAGMENT * em)), sq))
                    .collect::<Vec<_>>();
                let parts = region.lines.iter().map(|line| parts(page, line, axis)).collect::<Vec<_>>();
                let trailing = region.lines.iter().map(|line| trailing(page, line, axis)).collect::<Vec<_>>();
                let tables = region
                    .lines
                    .iter()
                    .filter_map(|l| l.table.as_ref())
                    .map(|t| if axis == 1 { (t.y0, t.y1, [t.x0, t.x1]) } else { (t.x0, t.x1, [t.y0, t.y1]) })
                    .filter(|t| t.0 < t.1 && t.2[0] < t.2[1])
                    .collect::<Vec<Beside>>();
                if let Some(field) = field {
                    let measured = lines.iter().map(|l| l.1.filter(|_| !l.2)).collect::<Vec<_>>();
                    for (top, _) in column_tops(&measured, &columns_beside(&measured, &tables).0).into_values() {
                        tops.entry((field, axis)).or_default().push(top);
                        if axis == 1 && page.height > page.width {
                            paper.entry(field).or_default().push((top, page.height));
                        }
                    }
                }
                let cells = region.lines.iter().map(|line| cell_levels(page, line)).collect::<Vec<_>>();
                regions.push(R { page: pi, field, axis, lines, parts, trailing, cells, tables });
            }
        }
        let fields = [Field::Paragraph, Field::After, Field::Before];
        // Bind lines to scalar positions of each field. The field's own lines
        // must spell the start of the field (material no line reaches is
        // left unindented), and the Word paragraphs the whole field. An outside
        // line the field spells exactly where the field's lines leave off is
        // taken as the material between or after them (a 条 caption beside a
        // table, a closing 附則); when that reading displaces any line of the
        // field, the field's own lines are bound alone. Any other difference
        // still indents nothing in that field.
        struct BoundLine {
            position: usize,
            extent: Option<Extent>,
            /// Scalars of the line.
            len: usize,
            /// It ends in punctuation that may hang past the column end.
            hangs: bool,
            /// One square glyph, measured along its region's axis.
            square: bool,
            /// Two parts set apart along the line ([`parts`]).
            parts: Option<(usize, Extent, Extent)>,
            /// The runs that end the line ([`trailing`]).
            trailing: Vec<(f32, f32)>,
            /// The lines inside its cells, for a table line ([`cell_levels`]).
            cells: Vec<(usize, Option<i32>)>,
        }
        let bind = |at: usize, text: &str, extent: Option<Extent>, square: bool, parts: Option<(usize, Extent, Extent)>, trailing: &Vec<(f32, f32)>, cells: &Vec<(usize, Option<i32>)>| BoundLine {
            position: at,
            extent,
            len: text.chars().count(),
            hangs: text.ends_with(['、', '。', '，', '．']),
            square,
            parts,
            trailing: trailing.clone(),
            cells: cells.clone(),
        };
        struct Bound {
            page: usize,
            field: usize,
            axis: usize,
            lines: Vec<BoundLine>,
            /// The tables of the region, when all its lines are bound.
            tables: Vec<Beside>,
        }
        let mut bound: Vec<Bound> = vec![];
        for (i, &f) in fields.iter().enumerate() {
            let field = kanpo_parser::source_underlines::field_text(analysis, f)
                .chars()
                .collect::<Vec<_>>();
            if field.is_empty()
                || field.iter().collect::<String>()
                    != documents
                        .iter()
                        .map(|d| compact(&d.field_text(f)))
                        .collect::<String>()
            {
                continue;
            }
            let spells = |at: usize, text: &str| {
                let n = text.chars().count();
                at + n <= field.len() && field[at..at + n].iter().copied().eq(text.chars())
            };
            for with_outside in [true, false] {
                let mut at = 0;
                let mut out_regions = vec![];
                let mut own = false;
                let ok = regions.iter().all(|r| {
                    if r.field == Some(i) {
                        own = true;
                        let mut lines = vec![];
                        for ((((text, s, square), parts), trailing), cells) in r.lines.iter().zip(&r.parts).zip(&r.trailing).zip(&r.cells) {
                            if !spells(at, text) {
                                return false;
                            }
                            lines.push(bind(at, text, *s, *square, *parts, trailing, cells));
                            at += text.chars().count();
                        }
                        out_regions.push(Bound {
                            page: r.page,
                            field: i,
                            axis: r.axis,
                            lines,
                            tables: r.tables.clone(),
                        });
                    } else if r.field.is_none() && with_outside && own {
                        let mut lines = vec![];
                        for ((((text, s, square), parts), trailing), cells) in r.lines.iter().zip(&r.parts).zip(&r.trailing).zip(&r.cells) {
                            if !text.is_empty() && spells(at, text) {
                                lines.push(bind(at, text, *s, *square, *parts, trailing, cells));
                                at += text.chars().count();
                            } else if !lines.is_empty() {
                                break;
                            }
                        }
                        if !lines.is_empty() {
                            out_regions.push(Bound {
                                page: r.page,
                                field: i,
                                axis: r.axis,
                                lines,
                                tables: vec![],
                            });
                        }
                    }
                    true
                });
                if ok && own {
                    bound.extend(out_regions);
                    break;
                }
            }
        }
        let word_paragraphs = fields.map(|f| paragraphs(documents, f));
        // Pass 2: levels from the column top. A region holding no line at the
        // top (a page of 号 only) takes the highest top of the same field
        // within four em above its own first line.
        let plans = bound
            .iter()
            .map(|r| {
                // A one-glyph line takes a level but no part in the columns,
                // their tops or ends (a lone page number 「三」 is no top).
                let measured = r.lines.iter().map(|l| l.extent.filter(|_| !l.square)).collect::<Vec<_>>();
                let (mut columns, tabled) = columns_beside(&measured, &r.tables);
                for k in 0..columns.len() {
                    if r.lines[k].square {
                        columns[k] = columns[..k].iter().rev().chain(&columns[k + 1..]).find_map(|c| *c);
                    }
                }
                let column_tops = column_tops(&measured, &columns)
                    .into_iter()
                    .map(|(c, (min, em))| {
                        let page = &analysis.pages[r.page];
                        let turned = paper
                            .get(&r.field)
                            .into_iter()
                            .flatten()
                            .filter(|_| r.axis == 0 && page.width > page.height)
                            .filter(|(_, h)| (h - page.width).abs() <= 1.)
                            .map(|(t, _)| *t)
                            // Only a column with no line at the paper's top
                            // takes it: the turned frame is not measured to
                            // a fraction of an em.
                            .filter(|t| min - t >= 0.5 * em);
                        let top = tops
                            .get(&(r.field, r.axis))
                            .into_iter()
                            .flatten()
                            .copied()
                            .chain(turned)
                            .filter(|t| *t <= min + 0.25 * em && min - *t <= 4. * em)
                            .reduce(f32::min)
                            .unwrap_or(min);
                        (c, top)
                    })
                    .collect::<BTreeMap<_, _>>();
                // A line wraps when the next original line continues it inside
                // one Word paragraph.
                let wraps = |k: usize| {
                    let l = &r.lines[k];
                    let end = l.position + l.len;
                    let within = &word_paragraphs[r.field];
                    let p = within.partition_point(|&(s, _)| s <= l.position);
                    l.len > 0
                        && r.lines.get(k + 1).is_some_and(|n| n.position == end)
                        && p > 0
                        && end < within[p - 1].0 + within[p - 1].1
                };
                let ends = column_ends(
                    &measured
                        .iter()
                        .zip(&r.lines)
                        .enumerate()
                        .map(|(k, (m, l))| (*m, l.hangs, wraps(k)))
                        .collect::<Vec<_>>(),
                    &columns,
                    &column_tops,
                    feet[r.page].filter(|_| r.field == 0 && r.axis == 1).map(|f| f - FOOT_GAP),
                );
                (columns, column_tops, ends, tabled)
            })
            .collect::<Vec<_>>();
        // A region of one line has no top of its own. Set within a column of
        // the same field on the same page whose end is certified, deeper
        // than any provision below its top (a signature the parser reads
        // apart, at the foot of the column above it), it is measured from
        // that column's top.
        let mut plans = plans;
        for i in 0..bound.len() {
            let r = &bound[i];
            let lone = r.lines.iter().filter(|l| l.extent.is_some() && !l.square).collect::<Vec<_>>();
            let [line] = lone[..] else { continue };
            let Some((s, end, e, _)) = line.extent else { continue };
            let mut found = bound.iter().zip(&plans).enumerate().filter(|(j, (o, _))| *j != i && o.page == r.page && o.field == r.field && o.axis == r.axis).flat_map(|(_, (_, (_, tops, ends, _)))| {
                ends.iter().filter_map(|(c, b)| Some((tops.get(c).copied()?, *b)))
            }).filter(|&(t, b)| (s - t) / e > MAX_LEVEL as f32 + 0.5 && end <= b + 0.25 * e && b - end <= 4.25 * e);
            let (Some((top, _)), None) = (found.next(), found.next()) else { continue };
            for t in plans[i].1.values_mut() {
                *t = top;
            }
        }
        // Column ends certified anywhere in the field and axis: a column
        // without its own evidence (a signature set alone at the foot) ends
        // at the nearest of them at most four em past its line.
        let mut certified = BTreeMap::<(usize, usize), Vec<f32>>::new();
        for (r, (_, _, ends, _)) in bound.iter().zip(&plans) {
            certified.entry((r.field, r.axis)).or_default().extend(ends.values());
        }
        // Every measured line, and the headings in larger type on a half
        // em step with their depth in half ems.
        let mut placed: Vec<Placed> = vec![];
        let mut steps: Vec<(Placed, i32)> = vec![];
        // The type size in points of every measured line, by field.
        let mut ems: [BTreeMap<usize, f32>; 3] = Default::default();
        for (ri, (r, (columns, column_tops, column_ends, tabled))) in bound.iter().zip(&plans).enumerate() {
            for (c, top) in column_tops {
                out.frames.push((r.field, r.axis, *top, column_ends.get(c).copied()));
            }
            // Per column: how many of its horizontal lines set in a type
            // size the page shows ([`type_sizes`]) stand a whole number of
            // characters of it from the column top, and how many there are.
            let mut grid = BTreeMap::<usize, (usize, usize)>::new();
            for (l, c) in r.lines.iter().zip(columns) {
                let (Some((s, _, e, _)), Some(c), false, 0) = (l.extent, *c, l.square, r.axis) else {
                    continue;
                };
                let Some(size) = sizes.get(r.page).and_then(|t| t.iter().find(|t| (t.0 - e).abs() <= 0.005 * e)).map(|t| t.1) else {
                    continue;
                };
                let depth = (s - column_tops[&c]) / size;
                let g = grid.entry(c).or_default();
                g.0 += usize::from((depth - depth.round()).abs() <= 0.05);
                g.1 += 1;
            }
            for (l, c) in r.lines.iter().zip(columns) {
                if let (Some((_, _, _, cross)), Some(c)) = (l.extent, c) {
                    let origin = (r.page, r.axis, (cross[0] + cross[1]) / 2., column_tops[c]);
                    out.origins[r.field].insert(l.position, origin);
                    ems[r.field].insert(l.position, l.extent.map_or(0., |e| e.2));
                }
            }
            // How many em before the end of column `c` a line ending at `end`
            // stops, when that is on the em grid. A whole line (`whole`) of
            // the body on a page turned a quarter may also end before the
            // frame the paper's foot rule fixes ([`side_foot`]).
            let side = sides[r.page].filter(|_| r.field == 0 && r.axis == 0).map(|f| f - FOOT_GAP);
            let short = |c: usize, end: f32, e: f32, whole: bool| {
                let bottom = column_ends.get(&c).copied().or_else(|| {
                    certified
                        .get(&(r.field, r.axis))
                        .into_iter()
                        .flatten()
                        .copied()
                        .chain(side.filter(|_| whole))
                        .filter(|b| *b >= end - 0.25 * e && *b - end <= 4.25 * e)
                        .reduce(f32::min)
                });
                bottom
                    .map(|b| (b - end) / e)
                    .filter(|g| (g - g.round()).abs() <= 0.2 && *g > -0.5)
                    .map(|g| g.round() as i32)
            };
            let level = |c: usize, s: f32, e: f32| {
                Some((s - column_tops[&c]) / e)
                    .filter(|l| (l - l.round()).abs() <= 0.2 && *l > -0.5)
                    .map(|l| l.round() as i32)
            };
            // A horizontal line the box height places on no step, standing
            // a whole number of characters of its type size from the top
            // ([`type_sizes`]), to a twentieth of a character and no deeper
            // than a provision: the box overstates the step, so a line nine
            // characters in measures 8.8 boxes. Returns the level and the
            // type size in half-points: the level counts characters of that
            // size.
            let typed_level = |c: usize, s: f32, e: f32| {
                let size = sizes.get(r.page)?.iter().find(|t| r.axis == 0 && (t.0 - e).abs() <= 0.005 * e)?.1;
                // Most of the column's lines in such type stand on that grid:
                // in a column most of whose lines stand off it (a framed
                // notice set half a character off the top it shares with
                // other regions) a line on it is there by chance (a centred
                // title).
                if grid.get(&c).is_none_or(|&(on, all)| 2 * on < all) {
                    return None;
                }
                Some((s - column_tops[&c]) / size)
                    .filter(|l| (l - l.round()).abs() <= 0.05 && *l > -0.5 && l.round() as i32 <= MAX_LEVEL)
                    .map(|l| (l.round() as i32, (2. * size).round() as usize))
            };
            // A run set like a neighboring line (or, for a line's second
            // part, like the run that ends one), from the same start to the
            // same end, belongs to a block (a framed passage, a cell of a box,
            // a column the parser reads across), not to lines pushed toward
            // the foot.
            let block = |k: usize, a: Extent, parts: bool| {
                [k.wrapping_sub(1), k + 1].iter().any(|&j| {
                    let Some(other) = r.lines.get(j) else { return false };
                    let runs = other.trailing.iter().filter(|_| parts).copied();
                    other
                        .extent
                        .map(|e| (e.0, e.1))
                        .into_iter()
                        .chain(runs)
                        .any(|b| (a.0 - b.0).abs() <= 0.2 * a.2 && (a.1 - b.1).abs() <= 0.2 * a.2)
                })
            };
            // Lines that are each a Word paragraph of their own and end
            // together while starting apart (signers whose titles differ in
            // length) are set against the end, though two of them may share
            // a start as well: no block is set with ragged starts.
            let alone = |l: &BoundLine| {
                let within = &word_paragraphs[r.field];
                within.binary_search(&(l.position, l.len)).is_ok()
            };
            let flush = |k: usize, a: Extent| {
                let together = |j: &usize| {
                    let l = &r.lines[*j];
                    l.extent.filter(|b| alone(l) && (a.1 - b.1).abs() <= 0.2 * a.2)
                };
                let before = (0..k).rev().map_while(|j| together(&j));
                let after = (k + 1..r.lines.len()).map_while(|j| together(&j));
                alone(&r.lines[k]) && before.chain(after).any(|b| (a.0 - b.0).abs() > 0.2 * a.2)
            };
            // Consecutive lines, each a Word paragraph of its own in one
            // column, that end together while starting apart, the first and
            // at least one other deeper than any provision (signers whose
            // titles differ in length, set against the end): every one of
            // them is set against the end, however long its title. A run
            // opened by a shallower line (a date the signer shares a line
            // with, a title) is not taken.
            let mut k = 0;
            while k < r.lines.len() {
                let run_end = |a: Extent| {
                    (k..r.lines.len())
                        .take_while(|&j| {
                            let l = &r.lines[j];
                            columns[j] == columns[k]
                                && alone(l)
                                && !l.square
                                && l.extent.is_some_and(|b| (a.1 - b.1).abs() <= 0.2 * a.2)
                        })
                        .count()
                };
                let n = match (r.lines[k].extent, columns[k]) {
                    (Some(a), Some(_)) if alone(&r.lines[k]) && !r.lines[k].square => run_end(a),
                    _ => 0,
                };
                let run = &r.lines[k..k + n];
                let starts = run.iter().filter_map(|l| l.extent.map(|e| (e.0, e.2))).collect::<Vec<_>>();
                let ragged = starts.iter().any(|a| starts.iter().any(|b| (a.0 - b.0).abs() > 0.2 * a.1));
                let deep = run
                    .iter()
                    .zip(&columns[k..k + n])
                    .map(|(l, c)| {
                        matches!((l.extent, c), (Some((s, _, e, _)), Some(c)) if level(*c, s, e).is_some_and(|v| v > MAX_LEVEL))
                    })
                    .collect::<Vec<_>>();
                if ragged && deep.first() == Some(&true) && deep.iter().filter(|d| **d).count() >= 2 {
                    out.flush[r.field].extend(run.iter().map(|l| l.position));
                    k += n;
                } else {
                    k += 1;
                }
            }
            // The em most of the region's text is set in.
            let body = body_em(r.lines.iter().filter_map(|l| l.extent.map(|e| (e.2, e.1 - e.0))));
            // The lines as far from the top of their column as from its
            // end: (position, column, length, em).
            let mut middles: Vec<(usize, usize, f32, f32)> = vec![];
            for (k, (line, c)) in r.lines.iter().zip(columns).enumerate() {
                let BoundLine { position, extent: s, len, .. } = *line;
                // A line whose second part is set at the foot of the column
                // (a date at the head, the signer at the foot): two lines,
                // the second aligned to the end like a line of its own.
                if let (Some((n, head, tail)), Some(c)) = (line.parts, *c) {
                    let parts = (level(c, head.0, head.2), level(c, tail.0, tail.2), short(c, tail.1, tail.2, false));
                    if let (Some(first), Some(second), Some(gap), false) = (parts.0, parts.1, parts.2, block(k, tail, true)) {
                        // The second part must end its Word paragraph: a
                        // paragraph going on past it (a row of a list set
                        // in columns) is not a line pushed to the foot.
                        let within = &word_paragraphs[r.field];
                        let p = within.partition_point(|&(s, _)| s <= position);
                        let ends_paragraph = p > 0 && within[p - 1].0 + within[p - 1].1 == position + len;
                        if second > MAX_LEVEL && (0..=4).contains(&gap) && ends_paragraph {
                            out.lines[r.field].insert(position, Some(first));
                            out.lines[r.field].insert(position + n, Some(second));
                            out.ends[r.field].insert(position + n, (gap, len - n));
                            out.splits[r.field].insert(position + n);
                            if within[p - 1].0 == position {
                                let need = (first + gap + 1) as usize + len;
                                out.pairs[r.field].insert(position, (position + n, gap, need, head.2));
                            }
                            continue;
                        }
                    }
                }
                let block = s.is_some_and(|s| block(k, s, false) && !flush(k, s));
                if let (Some((_, end, e, _)), Some(c), false) = (s, *c, block) {
                    if let Some(gap) = short(c, end, e, true) {
                        out.ends[r.field].insert(position, (gap, len));
                    }
                }
                let level = match (s, *c) {
                    (Some((s, _, e, _)), Some(c)) => level(c, s, e).or_else(|| {
                        let (level, size) = typed_level(c, s, e)?;
                        out.typed[r.field].insert(position, size);
                        Some(level)
                    }),
                    _ => None,
                };
                let place = |c: usize, start: f32, end: f32, em: f32| {
                    let top = column_tops[&c];
                    Placed {
                        field: r.field,
                        axis: r.axis,
                        page: r.page,
                        column: (ri, c),
                        measure: column_ends.get(&c).map(|b| b - top),
                        position,
                        depth: (start - top) / em,
                        length: end - start,
                        em,
                    }
                };
                if let (Some((start, end, e, _)), Some(c), false) = (s, *c, line.square) {
                    placed.push(place(c, start, end, e));
                }
                // An empty line shares its position with the next line, which
                // is inserted after it.
                out.lines[r.field].insert(position, level);
                if let (Some((start, _, e, _)), Some(c), false, true) = (s, *c, line.square, *tabled) {
                    if (start - column_tops[&c]) / e > MAX_LEVEL as f32 + 0.5 {
                        out.deep[r.field].insert(position);
                    }
                }
                // A line no rule above places (off the em grid, or deeper
                // than any provision and not set against the end), that is
                // a Word paragraph of its own.
                if let (Some((start, end, e, _)), Some(c), true) = (s, *c, len > 0 && alone(line)) {
                    let depth = (start - column_tops[&c]) / e;
                    let trail = column_ends.get(&c).map(|b| (b - end) / e);
                    // Another line of the column starts where this one
                    // does and has another length: both are set at that
                    // indent, not about a middle.
                    let anchored = r.lines.iter().zip(columns).enumerate().any(|(j, (o, oc))| {
                        j != k
                            && *oc == Some(c)
                            && o.extent.is_some_and(|o| {
                                (o.0 - start).abs() <= 0.2 * e && ((o.1 - o.0) - (end - start)).abs() >= 0.5 * e
                            })
                    });
                    if line.square {
                        let near = trail.filter(|g| depth > MAX_LEVEL as f32 + 0.5 && (-0.25..=4.25).contains(g));
                        let under = k.checked_sub(1).filter(|&j| columns[j] == Some(c)).map(|j| &r.lines[j]).filter(|l| {
                            !l.square
                                && alone(l)
                                && l.extent.zip(column_ends.get(&c)).is_some_and(|(x, b)| (b - x.1).abs() <= 0.1 * e)
                        });
                        if let Some(gap) = near {
                            out.units[r.field].insert(position, Unit { gap: gap.max(0.), under: under.map(|l| l.position) });
                        }
                    } else if level.is_none_or(|l| l > MAX_LEVEL) && !block {
                        let half = (2. * depth).round();
                        if trail.is_some_and(|t| depth >= CENTRED_LEAD && (depth - t).abs() <= 0.2) && !anchored {
                            middles.push((position, c, end - start, e));
                        } else if level.is_none()
                            && body.is_some_and(|b| e >= LARGER * b)
                            && (2. * depth - half).abs() <= 0.2
                            && half as i32 % 2 == 1
                            && half as i32 <= 2 * MAX_LEVEL
                        {
                            steps.push((place(c, start, end, e), half as i32));
                        }
                    }
                }
                for &(k, l) in &line.cells {
                    out.lines[r.field].insert(position + k, l);
                }
                if line.square {
                    out.squares[r.field].insert(position);
                }
            }
            // One line as far from both ends of its column may be a line
            // at an indent that happens to end there. Two of different
            // lengths in one column share a middle and no start: both are
            // set in the middle.
            for &(position, c, length, e) in &middles {
                if middles.iter().any(|m| m.1 == c && (m.2 - length).abs() >= 0.5 * e) {
                    out.centred[r.field].insert(position);
                }
            }
        }
        // A heading on a half em step keeps that indent when a line of
        // the same type and another length stands as deep in its column, or
        // in a column of the field certified as long (the heads of the 目次,
        // each in its own tier): lines of two lengths that start together
        // in one measure are set at an indent, not about its middle. A page
        // that sets one heading so sets its other headings of that type and
        // depth so, in whatever column they stand.
        let set = |a: &Placed, b: &Placed| {
            (a.field, a.axis) == (b.field, b.axis) && (a.em - b.em).abs() <= 0.1 && (a.depth - b.depth).abs() <= 0.1
        };
        let together = |step: &Placed| {
            placed.iter().any(|other| {
                let alike = matches!((other.measure, step.measure), (Some(a), Some(b)) if (a - b).abs() <= 0.5 * step.em);
                other.position != step.position
                    && (other.column == step.column || alike)
                    && set(other, step)
                    && (other.length - step.length).abs() >= 0.5 * step.em
            })
        };
        // Two Word paragraphs of one original line each that the page sets
        // in one line, read as two lines or regions: the first at an indent
        // of the column, the second deeper than any provision and set
        // against its end (a date at the head, the signer at the foot). They
        // are paired as [`parts`] pairs the parts of one line.
        {
            let fi = index(Field::Paragraph);
            for w in word_paragraphs[fi].windows(2) {
                let [(a, n), (b, m)] = [w[0], w[1]];
                let (Some(Some(first)), Some(Some(second)), Some(&(gap, len)), Some(oa), Some(ob), Some(&em)) = (
                    out.lines[fi].get(&a),
                    out.lines[fi].get(&b),
                    out.ends[fi].get(&b),
                    out.origins[fi].get(&a),
                    out.origins[fi].get(&b),
                    ems[fi].get(&a),
                ) else {
                    continue;
                };
                if a + n == b
                    && single_line(&out.lines[fi], a, n)
                    && single_line(&out.lines[fi], b, m)
                    && len == m
                    && *first <= MAX_LEVEL
                    && *second > MAX_LEVEL
                    && (0..=4).contains(&gap)
                    && (oa.0, oa.1, oa.3) == (ob.0, ob.1, ob.3)
                    && (oa.2 - ob.2).abs() <= 0.2 * em
                    && ems[fi].get(&b).is_some_and(|e| (e - em).abs() <= 0.1)
                    && out.ends[fi].get(&a).is_some_and(|e| e.0 - m as i32 - gap > SET_APART as i32)
                {
                    out.pairs[fi].insert(a, (b, gap, (first + gap + 1) as usize + n + m, em));
                }
            }
        }
        let shown = steps.iter().map(|s| s.0).filter(together).collect::<Vec<_>>();
        for (step, half) in &steps {
            if shown.iter().any(|s| s.page == step.page && set(s, step)) {
                out.halves[step.field].insert(step.position, *half);
            }
        }
        out
    }

    /// The column of `field` holding the original line at or before scalar
    /// `position`: its top, and the farthest end certified for a column of
    /// the field with that top anywhere in the document. No line runs past
    /// its column's end, and a page of short lines (the 改正前 side of
    /// 「（新設）」) certifies none of its own or one too short.
    pub(crate) fn column(&self, field: Field, position: usize) -> Option<Column> {
        let fi = index(field);
        let (&_, &(page, axis, cross, top)) = self.origins[fi].range(..=position).next_back()?;
        let end = self
            .frames
            .iter()
            .filter(|f| f.0 == fi && f.1 == axis && (f.2 - top).abs() <= 0.5)
            .filter_map(|f| f.3)
            .reduce(f32::max)?;
        Some(Column { page, axis, cross, top, end })
    }

    /// Per field (Paragraph, After, Before), the start positions of the Word
    /// paragraphs that are one original line set in the middle of its
    /// column: the line is as far from the column's top as from its certified
    /// end (within a fifth of an em), at least [`CENTRED_LEAD`] em from both,
    /// and stands where no provision does (off the em grid, or deeper than
    /// [`MAX_LEVEL`]), so nothing else indents it. Another such line of
    /// another length stands in the same column, and no line of another
    /// length starts where this one does. Lines set like their neighbor (a
    /// block) and lines of one glyph are not taken.
    pub(crate) fn centred(&self) -> [std::collections::BTreeSet<usize>; 3] {
        self.centred.clone()
    }

    /// Write an original line whose second part is set apart at the foot of
    /// its column (see [`parts`]: a date at the head, the signer at the foot)
    /// as the page sets it: one Word paragraph of the prose `width` twips
    /// wide, the blank between the parts a tab, where the whole line fits a
    /// Word line; otherwise, and in the columns of a comparison table, a
    /// Word paragraph of its own starts where the second part begins. The
    /// blank the text holds between the two parts goes; no character is
    /// added.
    pub(crate) fn split(&mut self, documents: &mut [Document], width: usize) {
        let fi = index(Field::Paragraph);
        for (&position, &(tail, gap, need, em)) in &self.pairs[fi] {
            if need as f32 * em * 20. <= width as f32 {
                self.splits[fi].remove(&tail);
                self.lines[fi].remove(&tail);
                self.ends[fi].remove(&tail);
                self.tabbed[fi].insert(position, (tail, gap));
            }
        }
        // The blank before each second part becomes a tab. A second part
        // read as a block of its own moves to the end of the block before.
        let tails = self.tabbed[fi].values().map(|t| t.0).collect::<std::collections::BTreeSet<_>>();
        let mut position = 0;
        for doc in documents.iter_mut() {
            for bi in 0..doc.blocks.len() {
                let after_paragraph = bi > 0 && matches!(doc.blocks[bi - 1], Block::Paragraph { .. });
                let Block::Paragraph { runs } = &mut doc.blocks[bi] else { continue };
                let start = position;
                position += scalars(runs);
                for &tail in tails.range(start..position).filter(|&&t| t > start) {
                    join(runs, tail - start);
                }
                if after_paragraph && tails.contains(&start) {
                    let moved = std::mem::take(runs);
                    if let Block::Paragraph { runs } = &mut doc.blocks[bi - 1] {
                        let before = scalars(runs);
                        runs.push(Inline::Text { text: "\n".into(), underline: false });
                        runs.extend(moved);
                        join(runs, before);
                    }
                }
            }
        }
        for (fi, field) in [Field::Paragraph, Field::After, Field::Before].into_iter().enumerate() {
            let at = &self.splits[fi];
            if at.is_empty() {
                continue;
            }
            let mut position = 0;
            for doc in documents.iter_mut() {
                for block in &mut doc.blocks {
                    match block {
                        Block::Paragraph { runs } if field == Field::Paragraph => cut(runs, &mut position, at),
                        Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
                            for row in rows {
                                let (r, table) = if field == Field::After {
                                    (&mut row.after, &mut row.after_table)
                                } else {
                                    (&mut row.before, &mut row.before_table)
                                };
                                cut(r, &mut position, at);
                                for cell in table.iter_mut().flat_map(|t| t.rows.iter_mut().flatten()) {
                                    cut(cell, &mut position, at);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// How far before the end of the text area, in twips of `size`
    /// half-points, the right tab stop of the paragraph at `position` stands,
    /// where [`Indents::split`] wrote it as one line with a tab.
    pub(crate) fn tab_stop(&self, field: Field, position: usize, size: usize) -> Option<usize> {
        self.tabbed[index(field)].get(&position).map(|&(_, gap)| gap as usize * size * 10)
    }

    /// Word indentation (left indent in twips, first-line adjustment) for the
    /// paragraph `text` starting at scalar `position`, set in `size`
    /// half-points. Where the later original lines give no one continuation,
    /// only the first line is indented. A one-line paragraph continues as
    /// [`one_line_rest`] says.
    ///
    /// A unit glyph under the end of the paragraph written just before it
    /// ([`Unit`]) is set as far before the end of that paragraph's text in
    /// Word as it stands before the end of that line on the page: the text
    /// ends where its characters end, not at the end of the Word column.
    pub(crate) fn indent(
        &self,
        field: Field,
        position: usize,
        text: &str,
        size: usize,
    ) -> Option<(i32, Option<docx_rs::SpecialIndentType>)> {
        let before = self.written(index(field), position, text, size);
        match self.under(index(field), position, text, size, before) {
            Some(left) => Some((left, None)),
            None => self.measured(field, position, text, size),
        }
    }

    /// The paragraph the writer asked about before the one at `position`.
    /// The writer asks about each paragraph as it writes it, more than once
    /// ([`Indents::end_indent`], then [`Indents::indent`]): asking again
    /// about the latest paragraph changes nothing.
    fn written(&self, fi: usize, position: usize, text: &str, size: usize) -> Option<Written> {
        let [before, latest] = self.written.get();
        if latest.is_some_and(|w| (w.field, w.position) == (fi, position)) {
            return before;
        }
        let field = [Field::Paragraph, Field::After, Field::Before][fi];
        let n = compact(text).chars().count();
        let one_line = self.lines[fi].range(position + 1..position + n).next().is_none();
        // One em per character: ideographs, kana and full-width forms.
        let wide = |c: char| matches!(c, '\u{3000}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF01}'..='\u{FF60}' | '\u{FFE0}'..='\u{FFE6}');
        let from_edge = !self.centred[fi].contains(&position)
            && !self.units[fi].contains_key(&position)
            && self.set_against_end(fi, position, text, size).is_none();
        let end = (one_line && from_edge && self.lines[fi].contains_key(&position) && text.chars().all(wide)).then(|| {
            let start = match self.measured(field, position, text, size) {
                Some((left, Some(docx_rs::SpecialIndentType::FirstLine(first)))) => left + first,
                Some((left, Some(docx_rs::SpecialIndentType::Hanging(hanging)))) => left - hanging,
                Some((left, None)) => left,
                None => 0,
            };
            start + text.chars().count() as i32 * size as i32 * 10
        });
        self.written.set([latest, Some(Written { field: fi, position, end })]);
        latest
    }

    /// The left indent, in twips, of the unit glyph at `position` that
    /// stands under the end of the paragraph `before`.
    fn under(&self, fi: usize, position: usize, text: &str, size: usize, before: Option<Written>) -> Option<i32> {
        let unit = self.units[fi].get(&position).filter(|_| compact(text).chars().count() == 1)?;
        let end = before.filter(|w| w.field == fi && Some(w.position) == unit.under)?.end?;
        Some(end - ((unit.gap + 1.) * size as f32 * 10.).round() as i32).filter(|left| *left >= 0)
    }

    /// The indentation the original lines of the paragraph measure.
    fn measured(
        &self,
        field: Field,
        position: usize,
        text: &str,
        size: usize,
    ) -> Option<(i32, Option<docx_rs::SpecialIndentType>)> {
        let fi = index(field);
        let n = compact(text).chars().count();
        let em = size as i32 * 10;
        let Some((first, rest)) = self.paragraph_levels(fi, position, n) else {
            // A paragraph of one original line set on a half em step (a
            // heading of the 目次 two and a half em in): that indent.
            let half = self.halves[fi].get(&position)?;
            let one_line = self.lines[fi].range(position + 1..position + n).next().is_none();
            return one_line.then_some((half * em / 2, None));
        };
        let rest = match rest {
            Rest::Measured(rest) => rest,
            Rest::None => one_line_rest(first, text),
            // Only the first line is known: no continuation indent.
            Rest::Unknown => 0,
        };
        if first == 0 && rest == 0 {
            return None;
        }
        // A first line counted in the type size of its own glyphs (a signer
        // in 8pt joined to a 9pt heading) stands that many of its own
        // characters in.
        let first_em = self.typed[fi].get(&position).map_or(em, |&s| s as i32 * 10);
        let (first, rest) = (first * first_em, rest * em);
        let special = match first.cmp(&rest) {
            std::cmp::Ordering::Greater => Some(docx_rs::SpecialIndentType::FirstLine(first - rest)),
            std::cmp::Ordering::Less => Some(docx_rs::SpecialIndentType::Hanging(rest - first)),
            std::cmp::Ordering::Equal => None,
        };
        Some((rest, special))
    }

    /// A paragraph whose original lines all start deeper than any provision
    /// (past [`MAX_LEVEL`]), or belong to a run of lines set against the end
    /// with one that does, and end the same whole number of em before the
    /// end of their column: a signature or a note set toward the foot. It is
    /// aligned to the end, that many em short of it (in `size` half-points).
    ///
    /// A paragraph of one glyph set that deep, within four em of the certified
    /// end of its column ([`Unit`]), is aligned to the end too, as far short
    /// of it as the glyph stands, unless it is set under the end of the
    /// paragraph before it ([`Indents::indent`]).
    pub(crate) fn end_indent(&self, field: Field, position: usize, text: &str, size: usize) -> Option<i32> {
        let fi = index(field);
        let before = self.written(fi, position, text, size);
        if self.under(fi, position, text, size, before).is_some() {
            return None;
        }
        if let Some(unit) = self.units[fi].get(&position).filter(|_| compact(text).chars().count() == 1) {
            return Some((unit.gap * size as f32 * 10.).round() as i32);
        }
        self.set_against_end(fi, position, text, size)
    }

    /// Whether the paragraph of `text` at `position` is set against the end
    /// of its column (a signature, a note set toward the foot): Word aligns
    /// it to the end, so its blanks already line it up.
    pub(crate) fn against_end(&self, field: Field, position: usize, text: &str) -> bool {
        self.set_against_end(index(field), position, text, 1).is_some()
    }

    /// The end indent of a signature or a note ([`Indents::end_indent`]).
    fn set_against_end(&self, fi: usize, position: usize, text: &str, size: usize) -> Option<i32> {
        let n = compact(text).chars().count();
        let starts = self.lines[fi].range(position..position + n).collect::<Vec<_>>();
        if starts.first().map(|(p, _)| **p) != Some(position)
            || starts.iter().any(|(p, l)| {
                self.squares[fi].contains(p)
                    || !(l.is_some_and(|l| l > MAX_LEVEL || self.flush[fi].contains(p)) || (l.is_none() && self.deep[fi].contains(p)))
            })
        {
            return None;
        }
        // Several lines starting at one depth are a block set at that depth
        // (a framed passage), not lines pushed to the end.
        if starts.len() > 1 && starts.iter().all(|(_, l)| *l == starts[0].1) {
            return None;
        }
        // The paragraph is exactly those lines: none joined from elsewhere.
        let ends = starts.iter().map(|(p, _)| self.ends[fi].get(p).copied()).collect::<Option<Vec<_>>>()?;
        let first = ends.first()?.0;
        (ends.iter().all(|e| e.0 == first)
            && ends.iter().map(|e| e.1).sum::<usize>() == n
            && (0..=4).contains(&first))
        .then_some(first * size as i32 * 10)
    }

    /// Levels of the paragraph of `n` scalars at `position`: its first
    /// original line, and the original lines after it inside the paragraph.
    fn paragraph_levels(&self, field: usize, position: usize, n: usize) -> Option<(i32, Rest)> {
        let lines = &self.lines[field];
        // A paragraph of one square glyph (「注」, a letter of a spaced
        // heading) is measured only as another paragraph's continuation.
        if self.squares[field].contains(&position) {
            return None;
        }
        let first = (*lines.get(&position)?).filter(|l| *l <= MAX_LEVEL)?;
        let later = lines.range(position + 1..position + n).collect::<Vec<_>>();
        // A line of one square glyph (the 「等」 a provision wraps onto)
        // counts only when no longer line gives the continuation.
        let square = |p: &usize| self.squares[field].contains(p);
        let longer = later.iter().filter(|(p, _)| !square(p)).filter_map(|(_, l)| **l).collect::<Vec<_>>();
        let measured = if longer.is_empty() {
            later.iter().filter_map(|(_, l)| **l).collect::<Vec<_>>()
        } else {
            longer
        };
        let mut measured = measured.iter();
        let rest = match measured.next() {
            None if later.is_empty() => Rest::None,
            Some(&rest) if measured.all(|l| *l == rest) && (-1..=3).contains(&(rest - first)) && rest <= MAX_LEVEL => {
                Rest::Measured(rest)
            }
            _ => Rest::Unknown,
        };
        Some((first, rest))
    }
}

/// The continuation of a one-line paragraph, which Word may still wrap: its
/// measure (53 em at the usual 8 pt) is narrower than the longest original
/// lines. It follows from the paragraph's own first line and text only, the
/// way measured paragraphs of the same shape mostly continue: a label hangs
/// one em (条, 項 and 号), a sentence continues one em above its first line
/// (its 字下げ), and anything else (a caption, a date, a name) continues at
/// its first line.
fn one_line_rest(first: i32, text: &str) -> i32 {
    if label(text) {
        first + 1
    } else if text.trim_end().ends_with('。') {
        (first - 1).max(0)
    } else {
        first
    }
}

/// A paragraph opening with a label set off by a space (「一　」「第二条の二　」
/// 「イ　」「（１）　」「⒤　」): the shape the original sets with a hanging indent.
fn label(text: &str) -> bool {
    let t = text.trim_start();
    let Some(k) = t.chars().position(char::is_whitespace).filter(|k| (1..=12).contains(k)) else {
        return false;
    };
    // Numbering only: a date or a name before a space (「令和八年九月十五日　環境大臣」)
    // is not a label.
    t.chars().take(k).all(|c| {
        "〇一二三四五六七八九十百千第条項号のイロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス（）()ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹivx"
            .contains(c)
            || c.is_ascii_digit()
            || ('０'..='９').contains(&c)
            // One glyph of a number or letter in a circle or parentheses
            // (「①」「⑴」「⒤」).
            || ('\u{2460}'..='\u{24FF}').contains(&c)
    })
}

/// Break `runs` into a new paragraph before each scalar position in `at`
/// (counted as [`paragraphs`] counts), dropping the blank written before it
/// in the same run.
fn cut(runs: &mut [Inline], position: &mut usize, at: &std::collections::BTreeSet<usize>) {
    // Whether the text written so far ends a paragraph (nothing yet, a
    // newline, a table or an image).
    let mut fresh = true;
    for run in runs.iter_mut() {
        match run {
            Inline::Text { text, .. } => {
                let mut out = String::new();
                for c in text.chars() {
                    if c == '\n' {
                        fresh = true;
                    } else if !c.is_whitespace() {
                        if at.contains(position) && !fresh {
                            out.truncate(out.trim_end_matches(|c: char| c.is_whitespace() && c != '\n').len());
                            out.push('\n');
                        }
                        fresh = false;
                        *position += 1;
                    }
                    out.push(c);
                }
                *text = out;
            }
            Inline::Table { table } => {
                for cell in table.rows.iter_mut().flatten() {
                    cut(cell, position, at);
                }
                fresh = true;
            }
            Inline::Image { .. } => fresh = true,
        }
    }
}

/// (start position, scalar count) of every Word paragraph of `field`, in the
/// order the writer emits them: text split at newlines, with tables (and
/// their cells) as separate paragraphs.
pub(crate) fn paragraphs(documents: &[Document], field: Field) -> Vec<(usize, usize)> {
    fn runs(r: &[Inline], position: &mut usize, out: &mut Vec<(usize, usize)>) {
        let mut start = *position;
        let flush = |start: usize, position: usize, out: &mut Vec<(usize, usize)>| {
            if position > start {
                out.push((start, position - start));
            }
        };
        for run in r {
            match run {
                Inline::Text { text, .. } => {
                    for c in text.chars() {
                        if c == '\n' {
                            flush(start, *position, out);
                            start = *position;
                        } else if !c.is_whitespace() {
                            *position += 1;
                        }
                    }
                }
                Inline::Table { table } => {
                    flush(start, *position, out);
                    for row in &table.rows {
                        for cell in row {
                            runs(cell, position, out);
                        }
                    }
                    start = *position;
                }
                Inline::Image { .. } => {
                    flush(start, *position, out);
                    start = *position;
                }
            }
        }
        flush(start, *position, out);
    }
    let mut position = 0;
    let mut out = vec![];
    for doc in documents {
        for block in &doc.blocks {
            match block {
                Block::Paragraph { runs: r } if field == Field::Paragraph => runs(r, &mut position, &mut out),
                Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
                    for row in rows {
                        let (r, table) = if field == Field::After {
                            (&row.after, &row.after_table)
                        } else {
                            (&row.before, &row.before_table)
                        };
                        runs(r, &mut position, &mut out);
                        if let Some(table) = table {
                            for tr in &table.rows {
                                for cell in tr {
                                    runs(cell, &mut position, &mut out);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use docx_rs::SpecialIndentType::{FirstLine, Hanging};

    /// Line starts of field After: position → level (`None`: off the em grid).
    fn indents(lines: &[(usize, Option<i32>)]) -> Indents {
        let mut out = Indents::default();
        out.lines[1] = lines.iter().copied().collect();
        out
    }
    /// A paragraph of `n` scalars: a label and a space, or plain text.
    fn para(n: usize, labelled: bool) -> String {
        if labelled { format!("イ　{}", "字".repeat(n - 1)) } else { "字".repeat(n) }
    }
    /// The indent as Word shows it: (left, first-line adjustment).
    fn shown(i: &Indents, position: usize, text: &str) -> Option<(i32, String)> {
        i.indent(Field::After, position, text, 16).map(|(l, s)| (l, format!("{s:?}")))
    }
    fn hanging(left: i32, h: i32) -> Option<(i32, String)> {
        Some((left, format!("{:?}", Some(Hanging(h)))))
    }
    fn first_line(left: i32, f: i32) -> Option<(i32, String)> {
        Some((left, format!("{:?}", Some(FirstLine(f)))))
    }

    #[test]
    fn levels_become_twips_of_the_paragraph_size() {
        let l = |v: &[(usize, i32)]| indents(&v.iter().map(|&(p, l)| (p, Some(l))).collect::<Vec<_>>());
        let i = l(&[(0, 0), (10, 1), (30, 1), (40, 2), (60, 3), (70, 3)]);
        // 条: first line at the top, continuing one em lower.
        assert_eq!(shown(&i, 0, &para(40, true)), hanging(160, 160));
        // A one-line paragraph: a label hangs one em, a sentence continues
        // one em above its first line, a caption or a date at it.
        assert_eq!(shown(&i, 40, &para(5, true)), hanging(480, 160));
        assert_eq!(shown(&i, 40, "次のように改める。"), first_line(160, 160));
        assert_eq!(shown(&i, 40, "（目的）"), Some((320, "None".into())));
        // A wrapped heading continues one em above its first line.
        assert_eq!(shown(&l(&[(0, 2), (10, 1)]), 0, &para(20, false)), first_line(160, 160));
        // Same level throughout: a plain left indent.
        assert_eq!(shown(&i, 60, &para(20, true)), Some((480, "None".into())));
        // No original line starts at the paragraph: unknown.
        assert_eq!(shown(&i, 5, &para(5, true)), None);
        // Another field has no lines.
        assert!(i.indent(Field::Before, 0, &para(40, true), 16).is_none());
    }

    #[test]
    fn labels_are_numbering_set_off_by_a_space() {
        for l in ["一　協定", "イ　非常", "２　法第", "第一条の二の三　法第", "（１）　当該", "（ii）　法第", "12　法第"] {
            assert!(label(l), "{l}");
        }
        for l in ["令和八年九月十五日　環境大臣", "第二条の次に次の一条を加える。", "（新設）", "附則", "環境大臣　石原"] {
            assert!(!label(l), "{l}");
        }
    }

    #[test]
    fn later_lines_that_disagree_leave_only_the_first_line_indented() {
        // A signature joined with a heading and a body: 6 em, 8 em, then the
        // body at 0 and 1 em.
        let glued = indents(&[(0, Some(6)), (10, Some(8)), (20, Some(0)), (30, Some(1)), (40, Some(0))]);
        assert_eq!(shown(&glued, 0, &para(50, false)), first_line(0, 960));
        // A name set at the foot six em below its company line.
        assert_eq!(shown(&indents(&[(0, Some(2)), (17, Some(8))]), 0, &para(26, false)), first_line(0, 320));
        // A line of another region at the column top after a court name.
        assert_eq!(shown(&indents(&[(0, Some(4)), (11, Some(0))]), 0, &para(27, false)), first_line(0, 640));
        // A heading at the top joined with its body: nothing to indent.
        let heading = indents(&[(0, Some(0)), (4, Some(1)), (25, Some(0))]);
        assert_eq!(shown(&heading, 0, &para(44, false)), None);
        // A line deeper than any provision (a signature at the foot).
        let deep = indents(&[(0, Some(1)), (9, Some(2)), (30, Some(12))]);
        assert_eq!(shown(&deep, 0, &para(40, false)), first_line(0, 160));
        // Lines off the em grid say nothing; the measured ones decide.
        let off = indents(&[(0, Some(1)), (10, Some(2)), (20, Some(2)), (30, None)]);
        assert_eq!(shown(&off, 0, &para(35, true)), hanging(320, 160));
        let none = indents(&[(0, Some(7)), (8, None), (17, None)]);
        assert_eq!(shown(&none, 0, &para(35, false)), first_line(0, 1120));
    }

    #[test]
    fn side_by_side_columns_split_where_line_extents_do_not_overlap() {
        let l = |s: f32, e: f32, y: f32| Some((s, e, 8., [y, y + 8.]));
        // Two 段 of a horizontal form (x 61–421 and 429–749) in one region,
        // sharing the band from y 40 down.
        let lines = [
            l(69., 421., 40.),
            l(77., 300., 50.),
            None,
            l(429., 749., 40.),
            l(437., 700., 50.),
            l(61., 400., 60.),
        ];
        let c = columns(&lines);
        assert_eq!(c, vec![Some(0), Some(0), None, Some(1), Some(1), Some(0)]);
        let tops = column_tops(&lines, &c);
        assert_eq!(tops[&0].0, 61.);
        assert_eq!(tops[&1].0, 429.);
        // Lines of one column overlap: a single column, as before.
        assert_eq!(
            columns(&[l(0., 100., 0.), l(8., 50., 10.), l(40., 120., 20.)]),
            vec![Some(0); 3]
        );
        // A signature at the foot, in its own band after the last full line,
        // is not a column: the region keeps one top.
        let foot = [
            l(0., 300., 0.),
            l(8., 280., 10.),
            l(320., 400., 20.),
            l(300., 400., 30.),
        ];
        assert_eq!(columns(&foot), vec![Some(0); 4]);
    }

    /// The Word paragraph of `field` whose text starts with `head`:
    /// (position, text).
    fn paragraph_at(docs: &[Document], field: Field, head: &str) -> (usize, String) {
        let text = docs
            .iter()
            .map(|d| compact(&d.field_text(field)))
            .collect::<String>()
            .chars()
            .collect::<Vec<_>>();
        paragraphs(docs, field)
            .into_iter()
            .map(|(p, n)| (p, text[p..p + n].iter().collect::<String>()))
            .find(|(_, t)| t.starts_with(head))
            .unwrap_or_else(|| panic!("{head}"))
    }

    /// The indent of that paragraph as the writer shows it, the label (its
    /// first `label` scalars) set off by the measured space.
    fn twips(i: &Indents, docs: &[Document], head: &str, label: usize) -> Option<(i32, String)> {
        twips_in(i, docs, Field::Paragraph, head, label)
    }
    fn twips_in(i: &Indents, docs: &[Document], field: Field, head: &str, label: usize) -> Option<(i32, String)> {
        let (p, t) = paragraph_at(docs, field, head);
        let shown = if label > 0 {
            format!(
                "{}　{}",
                t.chars().take(label).collect::<String>(),
                t.chars().skip(label).collect::<String>()
            )
        } else {
            t
        };
        i.indent(field, p, &shown, 16).map(|(l, s)| (l, format!("{s:?}")))
    }

    fn analyzed(pdf: &[u8]) -> (Indents, Vec<Document>) {
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a.articles.iter().map(|a| Document::from(&a.document)).collect::<Vec<_>>();
        (Indents::new(&a, &docs, &[], &[]), docs)
    }

    // Indents a reader of the DOCX sees, at 8 pt (1 em = 160 twips), as
    // (left, first-line adjustment).

    #[test]
    fn a_heading_or_signature_joined_with_a_body_indents_its_first_line_only() {
        // 20260814h01768 p27: a company and its representative (6 em, the name
        // at 8 em) joined with 「合併公告」 and its body (1 em, then 0); and a
        // company at 3 em whose name sits at 10 em, joined with an address.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260814h01768/20260814h017680027.pdf"
        ));
        let first_only = |f: i32| Some((0, format!("{:?}", Some(FirstLine(f)))));
        assert_eq!(twips(&i, &docs, "（乙）株式会社ニッソーグリーン", 0), first_only(960));
        assert_eq!(twips(&i, &docs, "（甲）株式会社ＪＲ東日本ビルディング", 0), first_only(480));
        // 20260728g00168 p84: a company at 2 em, its representative at the
        // foot six em lower.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/data/native-font-aliases/20260728g001680084.pdf"
        ));
        assert_eq!(twips(&i, &docs, "（乙）株式会社Ｉｍｍｕｎｏｌｏｇｙ", 0), first_only(320));
        // 20260730g00171 p155: 「資本金の額の減少公告」 at the top joined with its
        // body (1 em, then 0): nothing is indented.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260730g00171/20260730g001710155.pdf"
        ));
        assert_eq!(twips(&i, &docs, "資本金の額の減少公告当社は", 0), None);
    }

    #[test]
    fn a_line_of_another_region_keeps_the_measured_first_line() {
        // 20260819h01771 p21: the court name at 4 em joined with the next
        // category heading at the column top.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/data/native-court-categories/20260819h017710021.pdf"
        ));
        assert_eq!(
            twips(&i, &docs, "神戸地方裁判所尼崎支部", 0),
            Some((0, format!("{:?}", Some(FirstLine(640)))))
        );
    }

    #[test]
    fn a_one_line_paragraph_continues_by_its_own_shape() {
        // 20260831h01779 p2: a 条 caption in the 新旧 table at 1 em keeps it,
        // whatever the 改正文 of the body field do.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260831h01779/20260831h017790002.pdf"
        ));
        assert_eq!(twips_in(&i, &docs, Field::After, "（一部負担金等払戻金）", 0), Some((160, "None".into())));
        // 20260907h01784 p4: a one-line 号 at 2 em hangs one em, not as far as
        // the wrapped 「（三）」 items of the same page.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260907h01784/20260907h017840004.pdf"
        ));
        assert_eq!(
            twips(&i, &docs, "（四）認可の年月日令和八年四月二十二日", 3),
            Some((480, format!("{:?}", Some(Hanging(160)))))
        );
    }

    #[test]
    fn captions_the_parser_reads_outside_the_body_still_bind_the_field() {
        // case-15 p1: each 条 caption 「（…の一部改正）」 sits beside a 新旧
        // table and is read as an outside line; the 条 after it starts at the
        // column top and continues one em lower.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a
            .articles
            .iter()
            .map(|a| Document::from(&a.document))
            .collect::<Vec<_>>();
        let i = Indents::new(&a, &docs, &[], &[]);
        assert_eq!(
            twips(
                &i,
                &docs,
                "（地域における医療及び介護の総合的な確保の促進に関する法律施行規則の一部改正）",
                0
            ),
            Some((160, "None".into()))
        );
        assert_eq!(
            twips(&i, &docs, "第二条地域における医療及び介護", 3),
            Some((160, format!("{:?}", Some(Hanging(160)))))
        );
        assert_eq!(twips(&i, &docs, "附則", 0), Some((480, "None".into())));
    }

    #[test]
    fn each_column_of_a_horizontal_form_is_indented_from_its_own_top() {
        // case-17 p3: 記載上の注意 in two columns; 「２」 starts the right
        // column and its next line is one em in.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a
            .articles
            .iter()
            .map(|a| Document::from(&a.document))
            .collect::<Vec<_>>();
        let i = Indents::new(&a, &docs, &[], &[]);
        assert_eq!(
            twips(&i, &docs, "２特別法上の引当金は", 1),
            Some((160, format!("{:?}", Some(Hanging(160)))))
        );
        assert_eq!(
            twips(&i, &docs, "（６）賃貸等不動産の状況", 3),
            Some((320, format!("{:?}", Some(Hanging(160)))))
        );
        let hanging = |l: i32| Some((l, format!("{:?}", Some(Hanging(160)))));
        // case-17 p2: the notes fill the right column; the left one holds
        // the title and 「（単位：百万円）」, set flush after the title in the
        // row below it, then a table. The notes keep the right column's top.
        assert_eq!(twips(&i, &docs, "１次の事項を注記すること。", 1), hanging(160));
        assert_eq!(twips(&i, &docs, "（１）継続企業の前提", 3), hanging(320));
        // case-17 p9: the same notes under a table that runs on from the
        // left column into the right one, with no measured line beside them.
        assert_eq!(twips(&i, &docs, "１顧客との契約に基づく義務", 1), hanging(160));
        assert_eq!(twips(&i, &docs, "（１）当該連結会計年度に認識した収益", 3), hanging(320));
    }

    #[test]
    fn a_column_of_lines_beside_the_body_and_the_body_keep_their_tops() {
        // A title column (one line touching the next one along the axis in
        // a row of its own) beside a column of notes.
        let l = |s: f32, e: f32, y: f32| Some((s, e, 8., [y, y + 8.]));
        let lines = [l(61., 149., 0.), l(133., 349., 10.), l(349., 413., 20.), l(429., 789., 20.), l(437., 789., 30.)];
        assert_eq!(columns(&lines), vec![Some(0), Some(0), Some(0), Some(2), Some(2)]);
        // Two columns of one measure whose measured lines share no band.
        let lines = [l(61., 421., 0.), l(69., 421., 10.), l(429., 789., 300.), l(437., 789., 310.)];
        assert_eq!(columns(&lines), vec![Some(0), Some(0), Some(1), Some(1)]);
        // A short signature in a band of its own is no column.
        let lines = [l(61., 421., 0.), l(69., 421., 10.), l(429., 509., 300.), l(429., 489., 310.)];
        assert_eq!(columns(&lines), vec![Some(0); 4]);
    }

    #[test]
    fn a_line_is_measured_in_the_em_of_its_body_text() {
        // Two full-size runs around a half-size superscript.
        assert_eq!(body_em([(8.2, 40.), (4.1, 8.), (8.2, 30.)].into_iter()), Some(8.2));
        assert_eq!(body_em([(8.0, 10.)].into_iter()), Some(8.0));
        // case-09 p4: the formulas 「（0.2×f×10⁻⁶＋15）Hz」 stand five em in
        // from the column, one em past the text of ア; the superscript set at
        // half size made them ten em deep.
        let first_only = |l: i32| Some((l, "None".to_string()));
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf"));
        assert_eq!(twips_in(&i, &docs, Field::After, "（0.2×f×10", 0), first_only(800));
        // case-10-listed-3 p1: 「インスリン製剤、…」 starts three em down
        // and continues two em down; two of its lines carry subscripts
        // (「Ｉ₂」「Ｈ₂」) whose own lines the parser reads apart.
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf"));
        assert_eq!(
            twips_in(&i, &docs, Field::After, "インスリン製剤", 0),
            Some((320, format!("{:?}", Some(FirstLine(160)))))
        );
    }

    #[test]
    fn a_page_turned_a_quarter_keeps_the_paper_column_top() {
        // case-16 p5: a form set across the paper; the 改正文 and the 備考
        // under it run as horizontal lines from the paper's top, two em and
        // four em below the column top of the upright pages.
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-16.pdf"));
        assert_eq!(
            twips(&i, &docs, "第十号様式（その二）中", 0),
            Some((160, format!("{:?}", Some(FirstLine(160)))))
        );
        assert_eq!(
            twips(&i, &docs, "２国籍等の欄には", 1),
            Some((800, format!("{:?}", Some(Hanging(160)))))
        );
    }

    #[test]
    fn cells_of_a_table_indent_from_their_ruled_edge() {
        // case-15 p31–34: items of a table in a 新旧 cell; each label sits at
        // the top of its cell and its text continues one em down, イ–ハ one
        // em further. A cell continued on the next page, holding only ロ and
        // ハ, is measured from its own edge too.
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf"));
        let hanging = |l: i32| Some((l, format!("{:?}", Some(Hanging(160)))));
        assert_eq!(twips_in(&i, &docs, Field::After, "一個人情報の保護に関する法律施行規則（", 1), hanging(160));
        assert_eq!(twips_in(&i, &docs, Field::After, "三その他参考となる事項", 1), hanging(160));
        assert_eq!(twips_in(&i, &docs, Field::After, "イ中期計画及び年度計画の実施状況", 1), hanging(320));
        assert_eq!(twips_in(&i, &docs, Field::After, "ロ業務運営上の課題", 1), hanging(320));
        // case-12 p1: 「五四人」 is set in the middle of its cell, not on the
        // em grid of the cell.
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf"));
        assert_eq!(twips_in(&i, &docs, Field::Paragraph, "五四人", 0), None);
    }

    #[test]
    fn lines_set_solid_and_closing_brackets_keep_their_cell_lines() {
        // case-17 p5: the items of the cash flow statement stand one em in
        // under 「営業活動によるキャッシュ・フロー」; the cell's 「（△））」
        // ends in two half-width brackets that are as long as they are wide.
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"));
        let left = |l: i32| Some((l, "None".to_string()));
        assert_eq!(twips(&i, &docs, "当期純利益（又は当期純損失（△））", 0), left(160));
        assert_eq!(twips(&i, &docs, "減価償却費", 0), left(160));
        // 株主資本等変動計算書: a label wrapped onto three lines set solid
        // (8 pt apart in 8 pt type) one em in from 「当期首残高」.
        assert_eq!(twips(&i, &docs, "株主資本以外の項目の当期変動額（純額）", 0), left(160));
        // A total centred in a cell the parser joined with two labels at
        // its top stays unindented.
        assert_eq!(twips(&i, &docs, "純資産の部合計", 0), None);
    }

    #[test]
    fn a_wrapped_line_one_em_in_and_one_em_short_is_not_centred() {
        // 20260729g00169 p98: 「一　変更前及び変更後の…」 wraps onto a line
        // one em in that ends one em before the cell's far edge, as far from
        // both edges; it hangs like 「二」 below it.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/data/source-inserted-structure/20260729g001690098.pdf"
        ));
        let hanging = |l: i32| Some((l, format!("{:?}", Some(Hanging(160)))));
        assert_eq!(twips_in(&i, &docs, Field::After, "一変更前及び変更後の登録", 1), hanging(160));
        assert_eq!(twips_in(&i, &docs, Field::After, "二変更した年月日", 1), hanging(160));
    }

    #[test]
    fn an_item_numbered_in_one_glyph_hangs() {
        // case-08 p1: the one-line 「⒤」 item under 「（２）」 hangs one em
        // like the wrapped 「⒤」 of the next 号.
        assert!(label("⒤　その一年の対面により"));
        assert!(label("①　申請"));
        let (i, docs) = analyzed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf"));
        assert_eq!(
            twips(&i, &docs, "⒤その一年の対面により行う授業", 1),
            Some((800, format!("{:?}", Some(Hanging(160)))))
        );
    }

    #[test]
    fn changed_field_text_indents_nothing() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let mut docs = a.articles.iter().map(|a| Document::from(&a.document)).collect::<Vec<_>>();
        assert!(!Indents::new(&a, &docs, &[], &[]).lines[1].is_empty());
        for doc in &mut docs {
            for block in &mut doc.blocks {
                if let Block::Shinkyu { rows, .. } = block {
                    rows[0].after.push(Inline::Text { text: "異なる原文".into(), underline: false });
                }
            }
        }
        let i = Indents::new(&a, &docs, &[], &[]);
        assert!(i.lines[1].is_empty());
        assert!(!i.lines[2].is_empty(), "the unchanged field keeps its indents");
    }

    #[test]
    fn a_unit_glyph_stands_under_the_end_of_the_line_before_it_or_against_the_column_end() {
        // A heading row of seven one-em characters five em in, then a unit
        // glyph 1.25 em before the end of the column the row reaches.
        let list = || {
            let mut i = indents(&[(0, Some(5)), (4, Some(40))]);
            i.squares[1].insert(4);
            i.units[1].insert(4, Unit { gap: 1.25, under: Some(0) });
            i
        };
        let i = list();
        let heading = "品　名　規　格";
        assert_eq!(i.end_indent(Field::After, 0, heading, 16), None);
        assert_eq!(shown(&i, 0, heading), Some((800, "None".into())));
        // The row's text ends 5 + 7 em in; the unit stops 1.25 em before
        // that. The writer asks twice about each paragraph.
        assert_eq!(i.end_indent(Field::After, 4, "円", 16), None);
        assert_eq!(shown(&i, 4, "円"), Some((800 + 7 * 160 - 360, "None".into())));
        assert_eq!(shown(&i, 4, "円"), Some((1560, "None".into())));
        // A row with a half-width character has no known end in Word, and
        // neither has a row not written just before the unit: the unit is
        // set against the end of the column.
        let i = list();
        assert_eq!(i.end_indent(Field::After, 0, "品　名　10㎎", 16), None);
        assert_eq!(i.end_indent(Field::After, 4, "円", 16), Some(200));
        assert_eq!(shown(&i, 4, "円"), None);
        assert_eq!(list().end_indent(Field::After, 4, "円", 16), Some(200));
    }

    #[test]
    fn columns_that_each_hold_a_table_stand_side_by_side_though_their_lines_share_no_band() {
        let l = |s: f32, e: f32, y: f32| Some((s, e, 8., [y, y + 8.]));
        // Two 段 of a turned page (case 17 p.12): the first sets a heading
        // over its table, the second the end of that table and then the
        // next heading, so the lines of the two share no row. The unit line
        // of the second 段 starts where its title ends.
        let lines = [
            l(61., 165., 46.),
            l(69., 141., 70.),
            l(125., 357., 82.),
            l(349., 413., 94.),
            l(437., 509., 230.),
            l(509., 709., 241.),
            l(717., 781., 260.),
        ];
        let tables = [(69.5, 412.5, [105.6, 549.]), (437.5, 780.5, [46., 226.8]), (437.5, 780.5, [270., 549.])];
        assert_eq!(columns(&lines), vec![Some(0); 7]);
        let (c, tabled) = columns_beside(&lines, &tables);
        assert_eq!(c, vec![Some(0), Some(0), Some(0), Some(0), Some(1), Some(1), Some(1)]);
        assert!(tabled);
        assert_eq!(column_tops(&lines, &c)[&1].0, 437.);
        // A table across both 段 joins them, and a line set apart at the
        // foot of a column holds no table: one column, as without tables.
        assert_eq!(columns_beside(&lines, &[(69.5, 780.5, [105.6, 549.])]), (vec![Some(0); 7], false));
        let foot = [l(0., 300., 0.), l(8., 280., 10.), l(320., 400., 20.), l(300., 400., 30.)];
        assert_eq!(columns_beside(&foot, &[(0., 290., [40., 200.])]), (vec![Some(0); 4], false));
    }
}
