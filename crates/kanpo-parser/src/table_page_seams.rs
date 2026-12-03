//! Which cells of a table continue over a page break.
//!
//! A table that runs to the end of a page continues at the start of the
//! next page. Per column, the source either draws a row rule at that page
//! edge (the next page starts a new row) or draws nothing there (the cell
//! continues). Only the complete native paint inventory decides: a column is
//! open when no stroke, fill or opaque box touches its edge on both pages.
//! A stroke at the edge that runs past the table's cells into the margin is
//! the closing side of a surrounding frame, not a row rule, and is ignored.
//! Anything else touching the edge, or a rule that covers only part of the
//! cell, leaves the seam undecided and the pair is not certified.
use crate::{lines::PageRules, native_source_scene::Scene, trace::{PageTrace, Table, TableCell}};
use std::collections::HashMap;

/// Distance (pt) within which a stroke belongs to an edge or a cell bound:
/// about one stroke width plus the rounding of recovered cell bounds.
const TOL: f32 = 1.;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Edge {
    Open,
    Ruled,
}

/// The table's end (`last`) or start row as cells across the reading
/// direction: the edge coordinate and each column's cross span.
struct Row<'a> {
    edge: f32,
    /// The side of `edge` away from the table body: -1 toward smaller
    /// coordinates, 1 toward larger ones.
    outward: f32,
    cells: Vec<&'a TableCell>,
}

fn row(t: &Table, last: bool, vertical: bool) -> Option<Row<'_>> {
    let r = if last { t.rows.checked_sub(1)? } else { 0 };
    let mut cells = vec![];
    for col in 0..t.cols {
        let [c] = t
            .cells
            .iter()
            .filter(|c| c.col <= col && col < c.col + c.colspan && c.row <= r && r < c.row + c.rowspan)
            .collect::<Vec<_>>()[..]
        else {
            return None;
        };
        if c.colspan != 1 {
            return None;
        }
        cells.push(c);
    }
    // Vertical tables run right to left: the end row is the leftmost.
    let edge = |c: &TableCell| match (vertical, last) {
        (true, true) => c.x0,
        (true, false) => c.x1,
        (false, true) => c.y1,
        (false, false) => c.y0,
    };
    let e = edge(cells[0]);
    let table_edge = match (vertical, last) {
        (true, true) => t.x0,
        (true, false) => t.x1,
        (false, true) => t.y1,
        (false, false) => t.y0,
    };
    (cells.iter().all(|c| (edge(c) - e).abs() <= TOL) && (e - table_edge).abs() <= TOL)
        .then_some(Row { edge: e, outward: if vertical == last { -1. } else { 1. }, cells })
}

fn cross(c: &TableCell, vertical: bool) -> [f32; 2] {
    if vertical { [c.y0, c.y1] } else { [c.x0, c.x1] }
}

/// What the source paints at one column's edge, or `None` when undecided.
fn edge(scene: &Scene, row: &Row, col: usize, vertical: bool) -> Option<Edge> {
    let [lo, hi] = cross(row.cells[col], vertical);
    let extent = [
        row.cells.iter().map(|c| cross(c, vertical)[0]).fold(f32::INFINITY, f32::min),
        row.cells.iter().map(|c| cross(c, vertical)[1]).fold(f32::NEG_INFINITY, f32::max),
    ];
    // The strip along the edge, inside the column's own bounds.
    let strip = |a: f32, b: f32| {
        if vertical { [row.edge - TOL, a, row.edge + TOL, b] } else { [a, row.edge - TOL, b, row.edge + TOL] }
    };
    let [s0, s1] = [lo + TOL, hi - TOL];
    if s0 >= s1 || scene.opaque(strip(s0, s1)) {
        return None;
    }
    let mut rules = vec![];
    for [x0, y0, x1, y1] in scene.original_lines() {
        let along = if vertical { [x0, x1, y0, y1] } else { [y0, y1, x0, x1] };
        let [p, q, a, b] = along;
        let touches = if vertical { x0 <= row.edge + TOL && row.edge - TOL <= x1 } else { y0 <= row.edge + TOL && row.edge - TOL <= y1 };
        if !touches || b <= s0 || s1 <= a {
            continue;
        }
        if p != q {
            // A column bound ends at the edge; a stroke that runs on past
            // it, inside the column, is something else.
            if (row.outward < 0. && p < row.edge - TOL) || (row.outward > 0. && row.edge + TOL < q) {
                return None;
            }
            continue;
        }
        if a < extent[0] - TOL || extent[1] + TOL < b {
            continue; // a frame's closing side
        }
        rules.push([a, b]);
    }
    if rules.is_empty() {
        return Some(Edge::Open);
    }
    rules.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut end = s0;
    for [a, b] in rules {
        if a <= end {
            end = end.max(b);
        }
    }
    (s1 <= end).then_some(Edge::Ruled)
}

/// Inner column bounds must agree, so both rows share one grid.
fn aligned(a: &Row, b: &Row, vertical: bool) -> bool {
    a.cells.len() == b.cells.len()
        && a.cells.windows(2).zip(b.cells.windows(2)).all(|(x, y)| {
            (cross(x[0], vertical)[1] - cross(y[0], vertical)[1]).abs() <= TOL
                && (cross(x[1], vertical)[0] - cross(y[1], vertical)[0]).abs() <= TOL
        })
}

/// Certified seams between a table ending on page `i` and one starting on
/// page `i + 1`, keyed by document table index; `true` marks a column
/// whose cell continues. Only pairs with at least one open column.
pub(crate) fn seams(
    pages: &[PageTrace],
    xhtml: &str,
    rules: &[Option<PageRules>],
) -> HashMap<(usize, usize), Vec<bool>> {
    let doc = scraper::Html::parse_document(xhtml);
    let selector = scraper::Selector::parse("page").unwrap();
    let nodes = doc.select(&selector).collect::<Vec<_>>();
    let mut out = HashMap::new();
    if nodes.len() != pages.len() {
        return out;
    }
    let scenes = pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            crate::native_source_scene::for_page(nodes[i], rules.get(i)?.as_ref()?)
                .filter(|s| s.matches(&p.words))
        })
        .collect::<Vec<_>>();
    let mut offsets = vec![];
    let mut n = 0;
    for p in pages {
        offsets.push(n);
        n += p.tables.len();
    }
    let mut found: Vec<((usize, usize), Vec<bool>)> = vec![];
    for i in 0..pages.len().saturating_sub(1) {
        let (pa, pb) = (&pages[i], &pages[i + 1]);
        let (Some(sa), Some(sb)) = (&scenes[i], &scenes[i + 1]) else { continue };
        let vertical = pa.layout != "horizontal";
        if vertical != (pb.layout != "horizontal") || [pa.width, pa.height] != [pb.width, pb.height] {
            continue;
        }
        for (ai, ta) in pa.tables.iter().enumerate() {
            let Some(ra) = row(ta, true, vertical) else { continue };
            for (bi, tb) in pb.tables.iter().enumerate() {
                let Some(rb) = row(tb, false, vertical) else { continue };
                if ta.cols != tb.cols || !aligned(&ra, &rb, vertical) {
                    continue;
                }
                let Some(open) = (0..ta.cols)
                    .map(|c| {
                        let x = edge(sa, &ra, c, vertical)?;
                        let y = edge(sb, &rb, c, vertical)?;
                        Some(x == Edge::Open && y == Edge::Open)
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                if open.contains(&true) {
                    found.push(((offsets[i] + ai, offsets[i + 1] + bi), open));
                }
            }
        }
    }
    // Each table continues into at most one other and from at most one other.
    for (pair, open) in &found {
        if found.iter().filter(|(p, _)| p.0 == pair.0 || p.1 == pair.1).count() == 1 {
            out.insert(*pair, open.clone());
        }
    }
    out
}

#[cfg(test)]
#[path = "table_page_seams_tests.rs"]
mod tests;
