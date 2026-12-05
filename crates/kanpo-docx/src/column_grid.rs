//! The column grid of a table set in vertical writing.
//!
//! The parser turns such a table: its rows are the page's vertical strips
//! from right to left and its columns run down the page, so the rules
//! between its columns are the horizontal ones and their positions are the
//! cells' `y` bounds. Word writes the cell text along the column width, the
//! direction the page writes it along the column's height, so a column's
//! share of the table width is its share of the printed height.
//!
//! Word gives a table another width than the page does and its own cell
//! margins. Where its columns still hold every printed line, the cells
//! break as printed. Where they do not, the printed shares are used only
//! when they make the table no longer than equal shares do.
use super::{column_edges, scale_columns, supports_prefix, Layout};
use kanpo_parser::{
    model::NestedTable,
    trace::{PageTrace, Table},
};
use kanpo_pdf::rules::HRule;

/// The bounds of the columns of `source` down the page, when every cell
/// gives the same bounds for its columns.
fn edges_down_the_page(source: &Table) -> Option<Vec<f32>> {
    let mut turned = source.clone();
    for c in &mut turned.cells {
        c.x0 = c.y0;
        c.x1 = c.y1;
    }
    column_edges(&turned)
}

/// Whether the page draws a rule at height `y` all the way from `x0` to
/// `x1`, in one stroke or in pieces that meet.
fn drawn(rules: &[HRule], y: f32, x0: f32, x1: f32) -> bool {
    let mut pieces = rules.iter().filter(|h| (h.y - y).abs() <= 1.).collect::<Vec<_>>();
    pieces.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let mut reach = x0 + 1.;
    for h in pieces {
        if h.x0 <= reach + 0.5 {
            reach = reach.max(h.x1);
        }
    }
    reach >= x1 - 1.
}

/// The column bounds of `source` where each is a rule the page draws along
/// every cell it bounds. A table cut at the end of its tier has an end no
/// rule closes: the cut is not the place of a column rule.
fn ruled_edges(source: &Table, rules: &[HRule]) -> Option<Vec<f32>> {
    let edges = edges_down_the_page(source)?;
    source
        .cells
        .iter()
        .all(|c| drawn(rules, c.y0, c.x0, c.x1) && drawn(rules, c.y1, c.x0, c.x1))
        .then_some(edges)
}

/// The longest printed line of a column's own cells and the size of its
/// largest glyph across the line.
#[derive(Clone, Copy)]
struct Printed {
    line: f32,
    em: f32,
}

/// Per column of `source`, its printed lines from the glyphs the page sets;
/// `None` for a column without text of its own. Nothing is known when a
/// glyph of the table has no original bounds.
fn printed_columns(source: &Table, page: &PageTrace) -> Option<Vec<Option<Printed>>> {
    let mut columns: Vec<Option<Printed>> = vec![None; source.cols];
    for c in source.cells.iter().filter(|c| c.colspan == 1) {
        let (mut top, mut bottom, mut em) = (f32::MAX, f32::MIN, 0f32);
        for w in c.words.iter().filter_map(|id| page.words.get(*id)).filter(|w| !w.text.trim().is_empty()) {
            let b = page.original_glyph_bounds(w.id)?;
            top = top.min(b[1]);
            bottom = bottom.max(b[3]);
            em = em.max(b[2] - b[0]);
        }
        if bottom > top && em > 0. {
            let p = columns.get_mut(c.col)?.get_or_insert(Printed { line: 0., em: 0. });
            p.line = p.line.max(bottom - top);
            p.em = p.em.max(em);
        }
    }
    Some(columns)
}

/// The characters of size `em` Word sets to the line in a cell `width`
/// twips wide with `margin` at both sides.
fn held(width: usize, margin: usize, em: f32) -> f32 {
    (width.saturating_sub(2 * margin) as f32 / 20. / em + 1e-3).floor()
}

/// Whether every column of `grid` holds the longest line the page prints
/// in it.
fn holds(printed: &[Option<Printed>], grid: &[usize], margin: usize) -> bool {
    printed
        .iter()
        .zip(grid)
        .all(|(p, &w)| p.is_none_or(|p| held(w, margin, p.em) >= (p.line / p.em).round()))
}

/// The lines the rows of `t` take in columns of `grid`: a paragraph of a
/// cell takes its characters over the characters the cell holds to the line
/// (a Latin letter or digit set in half a character), a row is as long as
/// its longest cell, and the rows a cell spans are together as long as it.
/// `ems` are the glyph sizes of the columns; a column the page sets no text
/// of its own in takes the largest of the table. Nothing is known for a
/// cell that holds a table.
fn lines(t: &NestedTable, ems: &[Option<f32>], grid: &[usize], margin: usize) -> Option<f32> {
    let largest = ems.iter().flatten().copied().reduce(f32::max)?;
    let mut rows = vec![1f32; t.rows.len()];
    let mut spanning = vec![];
    for (r, row) in t.rows.iter().enumerate() {
        for (c, runs) in row.iter().enumerate() {
            if runs.iter().any(|r| r.table.is_some()) {
                return None;
            }
            let text = runs.iter().map(|r| r.text.as_str()).collect::<String>();
            if text.trim().is_empty() {
                continue;
            }
            let merge = t.merges.iter().find(|m| m.row == r && m.col == c);
            let (down, across) = merge.map_or((1, 1), |m| (m.rowspan.max(1), m.colspan.max(1)));
            let em = ems.get(c..c + across)?.iter().flatten().copied().reduce(f32::max).unwrap_or(largest);
            let held = held(grid.get(c..c + across)?.iter().sum(), margin, em);
            if held < 1. {
                return Some(f32::INFINITY);
            }
            let cell = text
                .split('\n')
                .map(|p| p.chars().map(|c| if c.is_ascii() { 0.5 } else { 1. }).sum::<f32>())
                .map(|n| (n / held).ceil().max(1.))
                .sum::<f32>();
            if down == 1 {
                rows[r] = rows[r].max(cell);
            } else {
                spanning.push((r, (r + down).min(t.rows.len()), cell));
            }
        }
    }
    for (from, to, cell) in spanning {
        let short = cell - rows[from..to].iter().sum::<f32>();
        if short > 0. {
            rows[to - 1] += short;
        }
    }
    Some(rows.iter().sum())
}

/// The side margin Word gives the cells of a table that declares none.
const DEFAULT_MARGIN: usize = 108;

/// The grid of `t` from the column rules of its original tables, scaled to
/// `width`. Every original that opens `t` must draw the rules of all its
/// columns, and those and every later fragment of `t` whose columns are
/// known must agree on the grid.
pub(super) fn columns(layout: &Layout<'_>, t: &NestedTable, width: usize) -> Option<Vec<usize>> {
    let pages = layout.pages?;
    let rules = layout.rules.borrow();
    let mut grids = vec![];
    let mut printed = vec![];
    for (i, page) in pages.iter().enumerate() {
        for source in page
            .regions
            .iter()
            .flat_map(|r| &r.lines)
            .filter_map(|l| l.table.as_ref())
            .filter(|source| supports_prefix(source, t))
        {
            grids.push(scale_columns(&ruled_edges(source, rules.get(i)?)?, width)?);
            printed.push(printed_columns(source, page)?);
        }
    }
    for (start, source, page, axis) in layout.fragments(t) {
        if start > 0 && axis == 1 {
            if let Some(edges) = edges_down_the_page(source) {
                grids.push(scale_columns(&edges, width)?);
                printed.push(printed_columns(source, page)?);
            }
        }
    }
    let grid = grids.first()?.clone();
    if grids.iter().any(|g| *g != grid) {
        return None;
    }
    let margin = layout.padding(t, width).unwrap_or(DEFAULT_MARGIN);
    if printed.iter().all(|p| holds(p, &grid, margin)) {
        return Some(grid);
    }
    let cols = grid.len();
    let equal = (0..cols).map(|c| width * (c + 1) / cols - width * c / cols).collect::<Vec<_>>();
    let ems = (0..cols)
        .map(|c| printed.iter().filter_map(|p| Some(p.get(c)?.as_ref()?.em)).reduce(f32::max))
        .collect::<Vec<_>>();
    (lines(t, &ems, &grid, margin)? <= lines(t, &ems, &equal, margin)?).then_some(grid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanpo_parser::trace::TableCell;

    /// One vertical strip from x 100 to 130 with an upper column from y 10
    /// to 50 and a lower one from 50 to 120.
    fn strip() -> Table {
        let cell = |col: usize, y0: f32, y1: f32| TableCell {
            row: 0,
            col,
            rowspan: 1,
            colspan: 1,
            x0: 100.,
            x1: 130.,
            y0,
            y1,
            text: "字".into(),
            words: vec![],
        };
        Table { x0: 100., y0: 10., x1: 130., y1: 120., rows: 1, cols: 2, cells: vec![cell(0, 10., 50.), cell(1, 50., 120.)] }
    }

    fn rule(y: f32, x0: f32, x1: f32) -> HRule {
        HRule { y, x0, x1 }
    }

    #[test]
    fn column_bounds_are_the_rules_the_page_draws_along_every_cell() {
        let whole = [rule(10., 100., 130.), rule(50.4, 99.5, 130.5), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &whole), Some(vec![10., 50., 120.]));
        // A rule drawn in pieces that meet is one rule.
        let pieces = [rule(10., 100., 130.), rule(50., 100., 115.), rule(50., 115., 130.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &pieces), Some(vec![10., 50., 120.]));
        // A table cut at the end of its tier: nothing closes its last column.
        assert_eq!(ruled_edges(&strip(), &whole[..2]), None);
        // A rule that stops short of the cell, or leaves a gap, is not its bound.
        let short = [rule(10., 100., 130.), rule(50., 100., 120.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &short), None);
        let gap = [rule(10., 100., 130.), rule(50., 100., 110.), rule(50., 118., 130.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &gap), None);
        // A rule of another table at the same height does not count.
        let elsewhere = [rule(10., 100., 130.), rule(50., 200., 260.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &elsewhere), None);
    }

    #[test]
    fn a_column_holds_its_printed_lines_when_it_sets_as_many_characters_to_the_line() {
        // Lines of 4 and 28 characters of 8pt; the third column is empty.
        let printed = [Some(Printed { line: 32., em: 8. }), Some(Printed { line: 224., em: 8. }), None];
        assert!(holds(&printed, &[800, 4600, 100], 55));
        // (466 - 84) twips hold two characters of the four.
        assert_eq!(held(466, 42, 8.), 2.);
        assert!(!holds(&printed, &[466, 4600, 100], 42));
        // (4400 - 216) twips hold 26 of the 28.
        assert!(!holds(&printed, &[800, 4400, 100], 108));
    }

    #[test]
    fn a_table_is_as_long_as_the_longest_cells_of_its_rows() {
        let run = |s: &str| vec![kanpo_parser::model::Run::plain(s)];
        let t = NestedTable {
            rows: vec![vec![run("区分"), run("十二字の文をここに書いておく")], vec![run("一"), run("二字\nAB12")]],
            merges: vec![],
            seams: vec![],
        };
        let ems = [Some(8.), Some(8.)];
        // Two and six characters to the line: 「区分」 on one line beside
        // fourteen characters on three; two paragraphs on a line each.
        assert_eq!(lines(&t, &ems, &[320 + 216, 960 + 216], 108), Some(3. + 2.));
        // One character to the line in the first column: 「区分」 on two.
        assert_eq!(lines(&t, &ems, &[160 + 216, 2240 + 216], 108), Some(2. + 2.));
        // No room for a character.
        assert_eq!(lines(&t, &ems, &[200, 2400], 108), Some(f32::INFINITY));
        // A column without a glyph size of its own takes the table's.
        assert_eq!(lines(&t, &[Some(8.), None], &[536, 1176], 108), Some(3. + 2.));
        assert_eq!(lines(&t, &[None, None], &[536, 1176], 108), None);
        // A cell over both rows that needs eight lines lengthens the last.
        let mut spanning = t.clone();
        spanning.rows[0][0] = run("十四字の文をここに書いておくこと");
        spanning.rows[1][0] = vec![];
        spanning.merges.push(kanpo_parser::model::CellMerge { row: 0, col: 0, rowspan: 2, colspan: 1 });
        assert_eq!(lines(&spanning, &ems, &[536, 1176], 108), Some(3. + 2. + 3.));
    }
}
