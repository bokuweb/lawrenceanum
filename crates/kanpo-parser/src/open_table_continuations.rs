//! A ruled table that a comparison field leaves open at the end of a
//! vertical page continues on the next page as a grid whose start side is
//! open as well. When the continuing row's upper cell is empty, the grid's
//! cells alone look like prose; the page geometry proves the table instead.
//!
//! The certificate is positional only: the earlier table is the last line of
//! a comparison field and no source rule closes its end side; the grid on
//! this page carries the same cross rules (column bounds), no rule closes its
//! start side, and no word stands before it in reading order. Exactly one
//! such pair must exist.
use crate::{
    grid::Grid,
    lines::PageRules,
    trace::{PageTrace, Role, Table},
    vertical::Col,
};

/// Distance (pt) within which two rule positions are the same rule.
const TOL: f32 = 1.;

/// Whether a source rule runs along `x` anywhere inside `y0..y1`.
fn ruled(rules: &PageRules, x: f32, y0: f32, y1: f32) -> bool {
    rules
        .vertical
        .iter()
        .any(|v| (v.x - x).abs() <= TOL && v.y0 < y1 - TOL && y0 + TOL < v.y1)
}

/// The cross bounds (top, column bounds, bottom) of a vertical table's end
/// row, its leftmost cells, when they tile the table's height.
fn end_bounds(t: &Table) -> Option<Vec<f32>> {
    let mut cells = t.cells.iter().filter(|c| (c.x0 - t.x0).abs() <= TOL).collect::<Vec<_>>();
    cells.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let first = cells.first()?;
    if (first.y0 - t.y0).abs() > TOL
        || cells.windows(2).any(|w| (w[0].y1 - w[1].y0).abs() > TOL)
        || (cells.last()?.y1 - t.y1).abs() > TOL
    {
        return None;
    }
    Some(std::iter::once(first.y0).chain(cells.iter().map(|c| c.y1)).collect())
}

/// The grid on this page that continues the open table ending the previous
/// page's comparison field, if exactly one does.
pub(crate) fn grid<'a>(
    grids: &'a [Grid],
    cols: &[Col],
    rules: Option<&PageRules>,
    previous: Option<(&PageTrace, &PageRules)>,
    size: [f32; 2],
) -> Option<&'a Grid> {
    let rules = rules?;
    let (prev, prev_rules) = previous?;
    if prev.layout == "horizontal" || [prev.width, prev.height] != size {
        return None;
    }
    let open = prev
        .regions
        .iter()
        .filter(|r| matches!(r.role, Role::After | Role::Before))
        .filter_map(|r| r.lines.last()?.table.as_ref())
        .filter(|t| !ruled(prev_rules, t.x0, t.y0, t.y1))
        .filter_map(end_bounds)
        .collect::<Vec<_>>();
    let mut found = vec![];
    for g in grids {
        if g.cells.len() < 2
            || grids.iter().any(|o| g.encloses(o))
            || ruled(rules, g.right(), g.top(), g.bottom())
            || cols.iter().any(|c| {
                let (x, y) = ((c.x + c.x1) / 2., (c.y + c.y1) / 2.);
                g.right() <= x && g.top() < y && y < g.bottom()
            })
        {
            continue;
        }
        for ys in &open {
            if ys.len() == g.ys.len() && ys.iter().zip(&g.ys).all(|(a, b)| (a - b).abs() <= TOL) {
                found.push(g);
            }
        }
    }
    match found.as_slice() {
        [g] => Some(*g),
        _ => None,
    }
}

#[cfg(test)]
#[path = "open_table_continuations_tests.rs"]
mod tests;
