//! A note row at the foot of a comparison table (新旧対照表).
//!
//! The original often closes a comparison table with one more row that
//! spans both fields: below the last row of the fields, inside the table's
//! frame, the divider between the fields stops and the frame goes on around
//! a line of its own. The parser reads that line as the paragraph after the
//! table. It belongs in the table as its last, full-width row when the page
//! proves the row: a rule across both fields between the table's last field
//! line and the note, the next rule across both fields after the note, frame
//! sides joining the two rules around the note, and no divider between them.
//! The note is the comparison block's next paragraph, bound by the block's
//! complete field positions and checked against the note lines' text.
use crate::comparison_rules::{row_starts, sources, Frame, Source};
use crate::paragraph_gaps::{compact, geometry, line_bounds};
use kanpo_parser::{
    media::{Block, Document},
    trace::Role,
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

/// Distance (pt) within which two rule ends meet.
const TOL: f64 = 2.;

/// Comparison blocks `(document, block)` that end with a note row: the
/// number of leading paragraph items of the block after them that make it.
pub(crate) fn find(analysis: &Analysis, documents: &[Document], paint: &[Option<Vec<[f64; 4]>>]) -> BTreeMap<(usize, usize), usize> {
    let mut out = BTreeMap::new();
    let (Some(after), Some(before)) = (
        sources(analysis, documents, kanpo_parser::media::Field::After),
        sources(analysis, documents, kanpo_parser::media::Field::Before),
    ) else {
        return out;
    };
    let ends = row_starts(documents).into_iter().map(|(key, (_, end))| (end, key)).collect::<BTreeMap<_, _>>();
    let mut found: Vec<((usize, usize), String)> = vec![];
    for (pi, page) in analysis.pages.iter().enumerate() {
        let mut units = BTreeSet::new();
        for r in page.regions.iter().filter(|r| matches!(r.role, Role::After | Role::Before)) {
            units.insert((r.unit, r.part));
        }
        for unit in units {
            let in_unit = |s: &&Source| s.page == pi && (page.regions[s.region].unit, page.regions[s.region].part) == unit;
            let (Some(a), Some(b)) = (after.iter().filter(in_unit).last(), before.iter().filter(in_unit).last()) else { continue };
            // The table must end here: its last lines on this page end a
            // comparison block in both fields.
            let Some(&key) = ends.get(&[a.span.end, b.span.end]) else { continue };
            let Some(text) = note(analysis, paint, pi, unit, [&after, &before]) else { continue };
            found.push((key, text));
        }
    }
    for (key, text) in &found {
        if found.iter().filter(|(k, _)| k == key).count() != 1 {
            continue;
        }
        let Some(Block::Paragraph { runs }) = documents.get(key.0).and_then(|d| d.blocks.get(key.1 + 1)) else { continue };
        let mut spelled = String::new();
        for (n, item) in crate::docx::paragraph_items(runs).iter().enumerate() {
            let crate::docx::Item::Line(line) = item else { break };
            spelled.extend(line.iter().map(|(t, _)| compact(t)));
            if spelled == *text {
                out.insert(*key, n + 1);
                break;
            }
            if !text.starts_with(&spelled) {
                break;
            }
        }
    }
    out
}

/// The text of the note row closing the comparison table of `unit` on page
/// `pi`, when the page draws one.
fn note(analysis: &Analysis, paint: &[Option<Vec<[f64; 4]>>], pi: usize, unit: (usize, usize), fields: [&[Source]; 2]) -> Option<String> {
    let page = &analysis.pages[pi];
    let in_unit = |s: &&Source| s.page == pi && (page.regions[s.region].unit, page.regions[s.region].part) == unit;
    let lines = fields.iter().flat_map(|f| f.iter()).filter(in_unit).collect::<Vec<_>>();
    // The way the field text runs; every text line agrees.
    let mut axes = lines.iter().filter_map(|s| s.axis);
    let l = axes.next()?;
    if axes.any(|a| a != l) {
        return None;
    }
    let frame = Frame::new(analysis, paint, lines.first()?, l)?;
    let [after, before] = frame.columns[..] else { return None };
    let s = 1 - l;
    let (lo, hi) = (after.0.min(before.0), after.1.max(before.1));
    // Positions along `s` in reading order: rows follow right to left in
    // vertical text, top to bottom otherwise.
    let flip = |(p, q): (f64, f64)| if l == 1 { (-q, -p) } else { (p, q) };
    // Where the table's text ends: its last line in each field.
    let last = |f: &[Source]| f.iter().filter(in_unit).last()?.bounds.map(|b| flip((b[s] as f64, b[s + 2] as f64)).1);
    let end = last(fields[0])?.max(last(fields[1])?);
    // Rules across both fields, by reading position.
    let mut across = frame
        .paint
        .iter()
        .filter(|m| m[s + 2] - m[s] <= 3. && m[l] <= lo && hi <= m[l + 2])
        .map(|m| (flip((m[s], m[s + 2])), (m[l], m[l + 2])))
        .collect::<Vec<_>>();
    across.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
    // The page's other lines past the table, in reading order.
    let mut counts = BTreeMap::new();
    for line in page.regions.iter().flat_map(|r| &r.lines) {
        for &id in &line.words {
            *counts.entry(id).or_insert(0) += 1;
        }
    }
    let mut rest = vec![];
    for region in page.regions.iter().filter(|r| !matches!(r.role, Role::After | Role::Before)) {
        for line in region.lines.iter().filter(|x| x.table.is_none()) {
            // Where the line lies, from its word boxes when its words do
            // not make one flow (a heading spaced out letter by letter).
            let g = geometry(page, line, &counts);
            let span = line_bounds(page, line, &counts).map(|b| flip((b[s] as f64, b[s + 2] as f64)));
            if span.is_none_or(|p| p.0 > end) {
                rest.push((span, g, line));
            }
        }
    }
    // The rule between the table's last line and the first line after it,
    // and the next rule across both fields: the note row's sides.
    let first = rest.iter().filter_map(|(p, _, _)| *p).map(|p| p.0).fold(f64::INFINITY, f64::min);
    let open = across.iter().filter(|r| end < r.0 .0 && r.0 .1 < first).last()?;
    let close = across.iter().find(|r| r.0 .0 > first)?;
    if (open.1 .0 - close.1 .0).abs() > TOL || (open.1 .1 - close.1 .1).abs() > TOL {
        return None;
    }
    let (top, bottom) = (open.0 .1, close.0 .0);
    let mut text = String::new();
    for (span, g, line) in &rest {
        // An unplaced line may lie anywhere: the row is not proved.
        let Some(span) = span else { return None };
        if span.1 < top || bottom < span.0 {
            continue;
        }
        let Some(g) = g else { return None };
        if g.axis != l || span.0 < top || bottom < span.1 || (g.bounds[l] as f64) < open.1 .0 || open.1 .1 < g.bounds[l + 2] as f64 {
            return None;
        }
        text.push_str(&compact(&line.text));
    }
    if text.is_empty() {
        return None;
    }
    // The frame's sides run on from one rule to the other at both ends; the
    // divider between the fields does not.
    let runs_through = |m: &&[f64; 4]| {
        let p = flip((m[s], m[s + 2]));
        m[l + 2] - m[l] <= 3. && p.0 <= top + TOL && bottom - TOL <= p.1
    };
    let sides = frame.paint.iter().filter(runs_through).collect::<Vec<_>>();
    let side = |at: f64| sides.iter().any(|m| (m[l] - at).abs() <= TOL || (m[l + 2] - at).abs() <= TOL);
    let divided = frame.paint.iter().any(|m| {
        let p = flip((m[s], m[s + 2]));
        m[l + 2] - m[l] <= 3. && lo + TOL < m[l] && m[l + 2] < hi - TOL && p.0 < bottom - TOL && top + TOL < p.1
    });
    (side(open.1 .0) && side(open.1 .1) && !divided).then_some(text)
}
