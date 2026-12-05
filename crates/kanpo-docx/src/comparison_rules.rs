//! Rules between the rows of a comparison table (新旧対照表).
//!
//! Word draws `insideH` between every two rows of the table, but the
//! original rules only what its layout draws: the frame, the label column,
//! the divider between the fields. Rows of one provision that the parser
//! split, and often the provisions themselves, share one frame with nothing
//! drawn between them. A row boundary loses its rule only when, in a field
//! with text on both sides of it, the original lines on both sides are known
//! exactly, lie in one region of one page, and nothing as long as half the
//! field's column is painted between them. Any other boundary keeps its rule.
use crate::paragraph_gaps::{compact, geometry, line_bounds, pieces};
use kanpo_parser::{
    media::{Block, Document, Field, Inline},
    trace::{Role, WordStatus},
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

/// What one page paints, as boxes `[x0, y0, x1, y1]`: each straight piece
/// of a stroke (grown by half its width) and each filled or curved subpath.
pub(crate) fn paint(page: &kanpo_pdf::Page) -> Vec<[f64; 4]> {
    let mut out = vec![];
    for path in &page.paths {
        let half = if path.line_width.is_finite() { path.line_width.max(0.) / 2. } else { 0. };
        for sub in &path.subpaths {
            let bounds = |points: &[[f64; 2]], grow: f64| {
                let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
                for p in points {
                    b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
                }
                [b[0] - grow, b[1] - grow, b[2] + grow, b[3] + grow]
            };
            if sub.points.is_empty() {
                continue;
            }
            if path.fill || sub.curved {
                out.push(bounds(&sub.points, if path.stroke { half } else { 0. }));
            }
            if path.stroke && !sub.curved {
                let mut points = sub.points.clone();
                if sub.closed && points.first() != points.last() {
                    points.push(points[0]);
                }
                out.extend(points.windows(2).map(|w| bounds(w, half)));
            }
        }
    }
    out.retain(|b| b.iter().all(|v| v.is_finite()));
    out
}

/// One original line of a comparison field: its scalar span in the field
/// stream, and where it lies when that is known exactly.
pub(crate) struct Source {
    pub(crate) page: usize,
    pub(crate) region: usize,
    pub(crate) span: std::ops::Range<usize>,
    pub(crate) bounds: Option<[f32; 4]>,
    /// The axis the text of a line runs along; none for a table.
    pub(crate) axis: Option<usize>,
    /// Where a line without exact `bounds` lies, when all its Words sit on
    /// one line of one size though they overlap (a half-width closing
    /// bracket) or stand apart (a heading spaced letter by letter), with
    /// their axis; or the box of its one Word, whose axis a square letter
    /// does not tell.
    pub(crate) loose: Option<([f32; 4], Option<usize>)>,
}

/// The lines of `field` in stream order, or `None` when they do not spell
/// the field stream of `documents`.
pub(crate) fn sources(analysis: &Analysis, documents: &[Document], field: Field) -> Option<Vec<Source>> {
    let role = if field == Field::After { Role::After } else { Role::Before };
    let mut out = vec![];
    let mut stream = String::new();
    for (pi, page) in analysis.pages.iter().enumerate() {
        let mut counts = BTreeMap::new();
        for line in page.regions.iter().flat_map(|r| &r.lines) {
            for &id in &line.words {
                *counts.entry(id).or_insert(0) += 1;
            }
        }
        for (ri, region) in page.regions.iter().enumerate().filter(|(_, r)| r.role == role) {
            for line in &region.lines {
                let text = compact(&line.text);
                let start = stream.chars().count();
                stream.push_str(&text);
                let (bounds, axis) = match &line.table {
                    Some(t) => (Some([t.x0, t.y0, t.x1, t.y1]), None),
                    None => geometry(page, line, &counts).map_or((None, None), |g| (Some(g.bounds), Some(g.axis))),
                };
                let loose = bounds.is_none().then(|| pieces(page, line, &counts)).flatten().and_then(|p| {
                    let (first, last) = (p.runs.first()?, p.runs.last()?);
                    let (l, s) = (p.axis, 1 - p.axis);
                    let mut b = [0.; 4];
                    (b[l], b[l + 2]) = (first[0], last[1]);
                    (b[s], b[s + 2]) = (p.cross - p.size / 2., p.cross + p.size / 2.);
                    Some((b, Some(p.axis)))
                });
                let loose = loose.or_else(|| {
                    let one = bounds.is_none() && line.table.is_none() && line.words.len() == 1;
                    one.then(|| line_bounds(page, line, &counts)).flatten().map(|b| (b, None))
                });
                out.push(Source { page: pi, region: ri, span: start..start + text.chars().count(), bounds, axis, loose });
            }
        }
    }
    let documents = documents.iter().map(|d| d.field_text(field)).collect::<String>();
    (stream == documents).then_some(out)
}

/// Where each row of each comparison table starts in the two field streams
/// (改正後, 改正前), and where the table ends, keyed by `(document, block)`.
pub(crate) fn row_starts(documents: &[Document]) -> BTreeMap<(usize, usize), (Vec<[usize; 2]>, [usize; 2])> {
    // Field scalars of runs and a row's table, as `Document::field_text` counts them.
    let len = |runs: &[Inline], table: &Option<kanpo_parser::media::Table>| {
        let mut runs = runs.to_vec();
        runs.extend(table.iter().map(|t| Inline::Table { table: t.clone() }));
        Document { format: String::new(), blocks: vec![Block::Paragraph { runs }] }
            .field_text(Field::Paragraph)
            .chars()
            .count()
    };
    let mut out = BTreeMap::new();
    let mut cursor = [0usize; 2];
    for (d, doc) in documents.iter().enumerate() {
        for (b, block) in doc.blocks.iter().enumerate() {
            let Block::Shinkyu { rows, .. } = block else { continue };
            let mut starts = vec![];
            for row in rows {
                starts.push(cursor);
                cursor[0] += len(&row.after, &row.after_table);
                cursor[1] += len(&row.before, &row.before_table);
            }
            out.insert((d, b), (starts, cursor));
        }
    }
    out
}

/// Comparison rows `(document, block, row)` whose boundary with the row
/// before has no rule in the original. `paint` is indexed by page.
pub(crate) fn unruled(analysis: &Analysis, documents: &[Document], paint: &[Option<Vec<[f64; 4]>>]) -> BTreeSet<(usize, usize, usize)> {
    let mut out = BTreeSet::new();
    let (Some(after), Some(before)) = (
        sources(analysis, documents, Field::After),
        sources(analysis, documents, Field::Before),
    ) else {
        return out;
    };
    let mut fields = [after, before];
    // A row rule is found across the lines, so where a line lies across its
    // axis is enough, though its Words do not make one exact flow.
    for line in fields.iter_mut().flatten().filter(|s| s.bounds.is_none()) {
        if let Some((bounds, axis)) = line.loose {
            (line.bounds, line.axis) = (Some(bounds), axis);
        }
    }
    let fields = fields;
    let line_at = |fi: usize, pos: usize| fields[fi].iter().find(|s| s.span.contains(&pos));
    for ((d, b), (starts, end)) in row_starts(documents) {
        let first = starts.first().copied().unwrap_or(end);
        for (r, start) in starts.iter().enumerate().skip(1) {
            let mut checked = 0;
            let mut clear = true;
            for fi in 0..2 {
                // Text on both sides of the boundary, inside this table.
                if start[fi] == first[fi] || start[fi] >= end[fi] {
                    continue;
                }
                let (Some(a), Some(z)) = (line_at(fi, start[fi] - 1), line_at(fi, start[fi])) else {
                    clear = false;
                    continue;
                };
                checked += 1;
                // The way the text runs, from whichever line is text (a
                // nested table's runs no single way); both must agree.
                let l = match (a.axis, z.axis) {
                    (Some(p), Some(q)) if p != q => None,
                    (p, q) => p.or(q),
                };
                let frames = l.and_then(|l| Frame::new(analysis, paint, a, l).zip(Frame::new(analysis, paint, z, l)));
                clear &= frames.is_some_and(|(fa, fz)| bare(&fa, &fz, a, z));
            }
            if checked > 0 && clear {
                out.insert((d, b, r));
            }
        }
    }
    out
}

/// The table a field line lies in, on its page: the two field columns and
/// what the page paints. Lines stack along `s`; their text runs along `l`.
pub(crate) struct Frame<'a> {
    pub(crate) paint: &'a [[f64; 4]],
    s: usize,
    l: usize,
    /// The field columns along `l`, in field order (改正後, 改正前).
    pub(crate) columns: Vec<(f64, f64)>,
    /// The column of the line's own field, when it has Words on the page.
    own: Option<(f64, f64)>,
}

impl<'a> Frame<'a> {
    /// The frame of `line`'s table, for text running along `l`.
    pub(crate) fn new(analysis: &Analysis, paint: &'a [Option<Vec<[f64; 4]>>], line: &Source, l: usize) -> Option<Self> {
        let (page, Some(paint)) = (analysis.pages.get(line.page)?, paint.get(line.page)?) else {
            return None;
        };
        let region = &page.regions[line.region];
        let mut columns = vec![];
        let mut own = None;
        for role in [Role::After, Role::Before] {
            let words = page
                .regions
                .iter()
                .filter(|r| (r.unit, r.part, r.role) == (region.unit, region.part, role))
                .flat_map(|r| r.lines.iter().flat_map(|l| &l.words))
                .filter_map(|&id| page.words.get(id))
                .filter(|w| w.status == WordStatus::Used)
                .map(|w| [w.x0, w.y0, w.x1, w.y1].map(f64::from));
            if let Some(span) = words.map(|b| (b[l], b[l + 2])).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) {
                columns.push(span);
                if role == region.role {
                    own = Some(span);
                }
            }
        }
        (!columns.is_empty()).then_some(Self { paint, s: 1 - l, l, columns, own })
    }

    /// Marks in the open strip `(lo, hi)` along `s` that run along at least
    /// half a field column inside the table and reach the line's own field:
    /// what may be a rule between rows. A rule between rows runs across both
    /// fields; a mark inside the other field alone (the rules of a table
    /// nested there) parts nothing in this one.
    fn rules(&self, lo: f64, hi: f64) -> impl Iterator<Item = &[f64; 4]> + '_ {
        let (s, l) = (self.s, self.l);
        let along = self.own.unwrap_or_else(|| {
            self.columns.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, c| (a.0.min(c.0), a.1.max(c.1)))
        });
        let half = self.columns.iter().map(|c| c.1 - c.0).fold(f64::INFINITY, f64::min) / 2.;
        self.paint
            .iter()
            .filter(move |m| m[s + 2] > lo && m[s] < hi && m[l + 2] > along.0 && m[l] < along.1 && m[l + 2] - m[l] >= half)
    }

    /// The span along `s` of the divider between the two field columns that
    /// runs past `at`: how far this table reaches on this page.
    fn extent(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let [after, before] = self.columns[..] else { return None };
        let (lo, hi) = if after.1 < before.0 { (after.1, before.0) } else if before.1 < after.0 { (before.1, after.0) } else { return None };
        let (s, l) = (self.s, self.l);
        let mut pieces = self
            .paint
            .iter()
            .filter(|m| m[l] > lo && m[l + 2] < hi && m[l + 2] - m[l] <= 3.)
            .map(|m| (m[s], m[s + 2]))
            .collect::<Vec<_>>();
        pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut spans: Vec<(f64, f64)> = vec![];
        for p in pieces {
            match spans.last_mut() {
                Some(last) if p.0 <= last.1 + 1. => last.1 = last.1.max(p.1),
                _ => spans.push(p),
            }
        }
        let [span] = spans.into_iter().filter(|p| p.0 <= at.0 && at.1 <= p.1).collect::<Vec<_>>()[..] else { return None };
        Some(span)
    }
}

/// Whether the original draws no row rule between two field lines that
/// follow each other, `a` in frame `fa` and `z` in `fz`: nothing rule-like
/// between them in one region, or, where the table goes on to the next
/// region (a page break), nothing between each line and its region's end of
/// the table but that end itself, the frame's edge.
fn bare(fa: &Frame, fz: &Frame, a: &Source, z: &Source) -> bool {
    let (Some(ab), Some(zb)) = (a.bounds, z.bounds) else { return false };
    let (s, l) = (fa.s, fa.l);
    // Positions along `s` in reading order: rows follow right to left in
    // vertical text, top to bottom otherwise. The map is its own inverse.
    let flip = |(p, q): (f64, f64)| if l == 1 { (-q, -p) } else { (p, q) };
    let span = |b: [f32; 4]| flip((b[s] as f64, b[s + 2] as f64));
    if (a.page, a.region) == (z.page, z.region) {
        // A rule between the lines stands clear of both; a nested table's
        // own outer rule lies on its bounds.
        let (lo, hi) = flip((span(ab).1 + 1., span(zb).0 - 1.));
        return lo < hi && fa.rules(lo, hi).next().is_none();
    }
    [(fa, ab, true), (fz, zb, false)].into_iter().all(|(frame, b, end)| {
        let Some(extent) = frame.extent((b[s] as f64, b[s + 2] as f64)).map(flip) else { return false };
        let line = span(b);
        let (lo, hi, edge) = if end { (line.1 + 1., extent.1 + 2., extent.1) } else { (extent.0 - 2., line.0 - 1., extent.0) };
        let (lo, hi) = flip((lo, hi));
        let centre = |m: &[f64; 4]| {
            let (p, q) = flip((m[s], m[s + 2]));
            (p + q) / 2.
        };
        lo < hi && frame.rules(lo, hi).all(|m| (centre(m) - edge).abs() <= 1.5)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vertical text (runs along y), rows right to left: the 改正後 column
    /// spans y 100..300, the 改正前 column 320..520.
    fn frame(paint: &[[f64; 4]]) -> Frame<'_> {
        Frame { paint, s: 0, l: 1, columns: vec![(100., 300.), (320., 520.)], own: None }
    }
    fn line(page: usize, x: f32) -> Source {
        Source { page, region: 0, span: 0..1, bounds: Some([x, 100., x + 10., 280.]), axis: Some(1), loose: None }
    }

    #[test]
    fn a_rule_between_two_lines_keeps_the_row_boundary() {
        let (a, z) = (line(0, 400.), line(0, 380.));
        assert!(bare(&frame(&[]), &frame(&[]), &a, &z));
        // A rule across the table between the lines.
        let rule = [[395., 90., 395.5, 530.]];
        assert!(!bare(&frame(&rule), &frame(&rule), &a, &z));
        // A sideline beside a few characters is no rule.
        let sideline = [[395., 120., 395.5, 160.]];
        assert!(bare(&frame(&sideline), &frame(&sideline), &a, &z));
        // Lines without exact bounds decide nothing.
        let unknown = Source { bounds: None, ..line(0, 380.) };
        assert!(!bare(&frame(&[]), &frame(&[]), &a, &unknown));
    }

    #[test]
    fn a_mark_inside_the_other_field_alone_parts_nothing() {
        // A rule of a table nested in the 改正後 column (y 100..300) lies
        // between two 改正前 lines; a rule across both columns does not.
        let (a, z) = (line(0, 400.), line(0, 380.));
        let own = |paint| Frame { own: Some((320., 520.)), ..frame(paint) };
        let nested = [[395., 105., 395.5, 295.]];
        assert!(!bare(&frame(&nested), &frame(&nested), &a, &z));
        assert!(bare(&own(&nested), &own(&nested), &a, &z));
        let rule = [[395., 90., 395.5, 530.]];
        assert!(!bare(&own(&rule), &own(&rule), &a, &z));
    }

    #[test]
    fn at_a_page_break_only_the_frame_edge_may_end_the_table() {
        // a ends page 0 at x 60; the divider (y 310) runs x 50..500, the
        // frame closes at x 50. z starts page 1 at x 480 under a divider
        // from x 500.
        let divider = |x0: f64, x1: f64| [x0, 309.8, x1, 310.2];
        let (a, z) = (line(0, 60.), line(1, 480.));
        let end = [divider(50., 500.), [49.8, 90., 50.2, 530.]];
        let start = [divider(40., 500.)];
        assert!(bare(&frame(&end), &frame(&start), &a, &z));
        // A rule between a and the frame's edge is a row rule.
        let ruled = [end[0], end[1], [55., 90., 55.4, 530.]];
        assert!(!bare(&frame(&ruled), &frame(&start), &a, &z));
        // Without a divider the table's end on the page is unknown.
        assert!(!bare(&frame(&end[1..]), &frame(&start), &a, &z));
    }
}
