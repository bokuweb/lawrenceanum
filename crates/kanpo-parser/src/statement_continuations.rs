//! A horizontal statement form (貸借対照表・損益計算書・キャッシュ・フロー計算書) that runs
//! past the end of a column continues at the top of the next column or page.
//! The continuation repeats the table's column rules but draws no top rule,
//! and its amount column is blank, so no page-local table finder sees a table
//! there: the accounts were read as plain lines.
//!
//! Only the page's rules decide. A table is open when the page draws no rule
//! along its bottom edge and every column bound runs down to it. The lines
//! that follow it in reading order continue it when they lie in one frame of
//! vertical rules that has the same column widths, draws no rule along its top
//! and none inside, and holds no other word. Each line becomes one row; all
//! rows share the frame, so no rule is drawn between them. A continuation that
//! is open at its bottom continues in turn. Nothing changes unless exactly one
//! frame matches.
use crate::{
    lines::PageRules,
    trace::{Line, PageTrace, Table, TableCell, Unit, WordStatus},
};

/// Distance (pt) within which two rule ends or positions are the same.
const TOL: f32 = 1.;

/// Where an open table sits in the reading flow, and its column bounds.
struct Open {
    page: usize,
    unit: usize,
    line: usize,
    xs: Vec<f32>,
}

/// Column bounds of a table whose cells tile whole columns.
fn columns(t: &Table) -> Option<Vec<f32>> {
    if t.cols < 2 {
        return None;
    }
    let mut xs = vec![None; t.cols + 1];
    for c in &t.cells {
        for (i, x) in [(c.col, c.x0), (c.col + c.colspan, c.x1)] {
            let slot = xs.get_mut(i)?;
            if slot.is_some_and(|old: f32| (old - x).abs() > TOL) {
                return None;
            }
            *slot = Some(x);
        }
    }
    let xs = xs.into_iter().collect::<Option<Vec<_>>>()?;
    xs.windows(2).all(|w| w[0] < w[1]).then_some(xs)
}

/// Vertical rules with touching pieces at one position joined, as `(x, y0, y1)`.
fn verticals(r: &PageRules) -> Vec<(f32, f32, f32)> {
    let mut vs: Vec<_> = r.vertical.iter().map(|v| (v.x, v.y0, v.y1)).filter(|v| v.0.is_finite() && v.1 < v.2).collect();
    vs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut out: Vec<(f32, f32, f32)> = vec![];
    for v in vs {
        match out.last_mut() {
            Some(l) if (l.0 - v.0).abs() <= 0.1 && v.1 <= l.2 + 0.1 => l.2 = l.2.max(v.2),
            _ => out.push(v),
        }
    }
    out
}

/// Whether any horizontal rule lies along `y` inside `x0..x1`.
fn rule_at(r: &PageRules, y: f32, x0: f32, x1: f32) -> bool {
    r.horizontal.iter().any(|h| (h.y - y).abs() <= TOL && h.x0 < x1 - TOL && x0 + TOL < h.x1)
}

/// Whether the rule along `y` spans all of `x0..x1`.
fn closed_at(r: &PageRules, y: f32, x0: f32, x1: f32) -> bool {
    r.horizontal.iter().any(|h| (h.y - y).abs() <= TOL && h.x0 <= x0 + TOL && x1 - TOL <= h.x1)
}

/// The table is open at its bottom: every column bound is drawn down to the
/// bottom edge and nothing is drawn along it.
fn open_bottom(t: &Table, xs: &[f32], r: &PageRules) -> bool {
    let vs = verticals(r);
    !rule_at(r, t.y1, t.x0, t.x1)
        && xs.iter().all(|&x| vs.iter().any(|v| (v.0 - x).abs() <= TOL && v.1 < t.y1 && (v.2 - t.y1).abs() <= TOL))
}

/// A frame of vertical rules with open top: column bounds, top, bottom, and
/// whether its bottom is open too.
struct Frame {
    xs: Vec<f32>,
    top: f32,
    bottom: f32,
    open: bool,
}

/// Frames on the page whose column widths are those of `xs`, with no rule
/// along their top and none inside.
fn frames(r: &PageRules, xs: &[f32]) -> Vec<Frame> {
    let vs = verticals(r);
    let mut out = vec![];
    for (i, first) in vs.iter().enumerate() {
        let same = |v: &&(f32, f32, f32)| (v.1 - first.1).abs() <= TOL && (v.2 - first.2).abs() <= TOL;
        let Some(fx) = xs
            .iter()
            .map(|&x| vs[i..].iter().filter(same).find(|v| (v.0 - (first.0 + x - xs[0])).abs() <= TOL).map(|v| v.0))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let (top, bottom) = (first.1, first.2);
        let (left, right) = (fx[0], fx[fx.len() - 1]);
        // No other rule between the column bounds, across or along.
        let inner_vertical = vs.iter().any(|v| {
            left + TOL < v.0 && v.0 < right - TOL && !fx.iter().any(|x| (x - v.0).abs() <= TOL) && v.1 < bottom && top < v.2
        });
        let inner_horizontal = r
            .horizontal
            .iter()
            .any(|h| top + TOL < h.y && h.y < bottom - TOL && h.x0 < right - TOL && left + TOL < h.x1);
        if inner_vertical || inner_horizontal || rule_at(r, top, left, right) {
            continue;
        }
        let open = !rule_at(r, bottom, left, right);
        if !open && !closed_at(r, bottom, left, right) {
            continue;
        }
        out.push(Frame { xs: fx, top, bottom, open });
    }
    out
}

/// The leading lines of `lines` that make up `f`, as one table, with the
/// number of lines taken. Every used word in the frame must be in them.
fn take(lines: &[Line], p: &PageTrace, f: &Frame) -> Option<(usize, Table)> {
    let (left, right) = (f.xs[0], f.xs[f.xs.len() - 1]);
    let inside = |id: usize| {
        let w = &p.words[id];
        let (cx, cy) = ((w.x0 + w.x1) / 2., (w.y0 + w.y1) / 2.);
        left < cx && cx < right && f.top < cy && cy < f.bottom
    };
    let n = lines
        .iter()
        .take_while(|l| l.table.is_none() && !l.words.is_empty() && l.words.iter().all(|&id| inside(id)))
        .count();
    let taken = &lines[..n];
    let ids: std::collections::BTreeSet<usize> = taken.iter().flat_map(|l| l.words.iter().copied()).collect();
    let all: std::collections::BTreeSet<usize> =
        p.words.iter().filter(|w| w.status == WordStatus::Used && inside(w.id)).map(|w| w.id).collect();
    if n == 0 || ids != all {
        return None;
    }
    let col = |id: usize| {
        let w = &p.words[id];
        // A word that crosses a column rule belongs to no cell.
        f.xs.windows(2).position(|b| b[0] - TOL <= w.x0 && w.x1 <= b[1] + TOL)
    };
    let cols = f.xs.len() - 1;
    let mut cells = vec![];
    for (row, l) in taken.iter().enumerate() {
        let owners = l.words.iter().map(|&id| col(id)).collect::<Option<Vec<_>>>()?;
        for c in 0..cols {
            let words: Vec<usize> = l.words.iter().zip(&owners).filter(|(_, &o)| o == c).map(|(&id, _)| id).collect();
            let text = if owners.iter().all(|&o| o == c) {
                l.text.clone()
            } else {
                words.iter().map(|&id| p.words[id].text.as_str()).collect()
            };
            cells.push(TableCell {
                row,
                col: c,
                rowspan: 1,
                colspan: 1,
                x0: f.xs[c],
                y0: f.top,
                x1: f.xs[c + 1],
                y1: f.bottom,
                text,
                words,
            });
        }
    }
    Some((n, Table { x0: left, y0: f.top, x1: right, y1: f.bottom, rows: n, cols, cells }))
}

/// The open table a line holds, if any.
fn open_at(units: &[Vec<Unit>], rules: &[Option<PageRules>], page: usize, unit: usize, line: usize) -> Option<Open> {
    let Unit::Plain(lines) = &units[page][unit] else { return None };
    let t = lines[line].table.as_ref()?;
    let xs = columns(t)?;
    open_bottom(t, &xs, rules.get(page)?.as_ref()?).then_some(Open { page, unit, line, xs })
}

/// Turn the continuations of open statement tables into tables.
pub(crate) fn restore(pages: &mut [PageTrace], rules: &[Option<PageRules>]) {
    let Some(mut units) = pages.iter().map(crate::native_role_continuation::frames::existing_units).collect::<Option<Vec<_>>>() else {
        return;
    };
    let mut changed = false;
    for pi in 0..pages.len() {
        if pages[pi].layout != "horizontal" {
            continue;
        }
        for ui in 0..units[pi].len() {
            let mut li = 0;
            while matches!(&units[pi][ui], Unit::Plain(lines) if li < lines.len()) {
                if let Some(open) = open_at(&units, rules, pi, ui, li) {
                    changed |= continue_open(pages, rules, &mut units, open);
                }
                li += 1;
            }
        }
    }
    if changed {
        let mut count = 0;
        for (p, u) in pages.iter_mut().zip(units) {
            let (doc_text, tables) = crate::vertical::doc_text_of(&u, &mut count);
            p.text = u.iter().map(Unit::text).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
            p.regions = u.into_iter().enumerate().flat_map(|(i, u)| u.regions(i)).collect();
            p.doc_text = doc_text;
            p.tables = tables;
        }
    }
}

/// Continue one open table, then each continuation that is open in turn.
fn continue_open(pages: &[PageTrace], rules: &[Option<PageRules>], units: &mut [Vec<Unit>], mut open: Open) -> bool {
    let mut changed = false;
    loop {
        // The flow position right after the open table: the rest of its
        // unit, or the start of the next page when it ends its page.
        let Unit::Plain(lines) = &units[open.page][open.unit] else { return changed };
        let (page, unit, start) = if open.line + 1 < lines.len() {
            (open.page, open.unit, open.line + 1)
        } else if open.unit + 1 == units[open.page].len() && open.page + 1 < pages.len() {
            (open.page + 1, 0, 0)
        } else {
            return changed;
        };
        let p = &pages[page];
        let (Some(r), true) = (rules.get(page).and_then(Option::as_ref), p.layout == "horizontal") else { return changed };
        let Some(Unit::Plain(lines)) = units[page].get(unit) else { return changed };
        let found: Vec<(usize, Table, bool)> =
            frames(r, &open.xs).iter().filter_map(|f| take(&lines[start..], p, f).map(|(n, t)| (n, t, f.open))).collect();
        let [(n, table, more)] = &found[..] else { return changed };
        let Unit::Plain(lines) = &mut units[page][unit] else { return changed };
        lines.splice(
            start..start + n,
            [Line {
                text: table.render(),
                words: vec![],
                table: Some(table.clone()),
            }],
        );
        changed = true;
        if !more {
            return changed;
        }
        open = Open { page, unit, line: start, xs: open.xs };
    }
}

#[cfg(test)]
#[path = "statement_continuations_tests.rs"]
mod tests;
