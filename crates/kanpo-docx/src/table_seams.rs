//! Rows a table continues over a page break with every column open (D15).
//!
//! The parser keeps such a row apart, in source order, and records it in
//! [`kanpo_parser::model::NestedTable::seams`]. Every position-mapped pass
//! reads the field in that order, so the writer moves the row's cell text into
//! the row before only when it lays out the table, after building each cell's
//! content in source order.
use crate::borders::CellPlan;
use docx_rs::{TableCell, TableCellContent};
use kanpo_parser::media::{Inline, Table};
use kanpo_parser::model::CellMerge;

/// The rows of a table as Word gets them.
pub(crate) struct Fold {
    /// The source rows of each Word row: its own row, then the seam rows that
    /// continue it.
    pub rows: Vec<Vec<usize>>,
    /// The merged cells in Word rows.
    pub merges: Vec<CellMerge>,
}

/// The single-column cell covering (`row`, `col`), merged or not.
fn owner(merges: &[CellMerge], row: usize, col: usize) -> CellMerge {
    merges
        .iter()
        .find(|m| m.row <= row && row < m.row + m.rowspan && m.col <= col && col < m.col + m.colspan)
        .copied()
        .unwrap_or(CellMerge { row, col, rowspan: 1, colspan: 1 })
}

impl Fold {
    /// The rows of `t` with its seams folded into the rows they continue.
    /// Each seam row's cell either continues a merged cell from the row
    /// before or is a cell of its own under a cell of the same columns that
    /// ends at the row before. A seam among the heading rows, or one whose
    /// cells would lose a side drawn in `borders`, folds nothing.
    pub fn new(t: &Table, heading_rows: usize, borders: &CellPlan) -> Self {
        let plain = || Fold { rows: (0..t.rows.len()).map(|r| vec![r]).collect(), merges: t.merges.clone() };
        let cols = t.rows.first().map_or(0, Vec::len);
        let mut seams = t.seams.clone();
        seams.sort_unstable();
        seams.dedup();
        let valid = |&s: &usize| {
            s > 0
                && s < t.rows.len()
                && s >= heading_rows
                && t.rows.iter().all(|r| r.len() == cols)
                && (0..cols).all(|c| {
                    let (here, above) = (owner(&t.merges, s, c), owner(&t.merges, s - 1, c));
                    let own = here.row == s
                        && here.rowspan == 1
                        && (above.col, above.colspan) == (here.col, here.colspan)
                        && above.row + above.rowspan == s;
                    (here == above || own) && borders.continues((above.row, above.col), (here.row, here.col))
                })
        };
        if seams.is_empty() || !seams.iter().all(valid) {
            return plain();
        }
        let mut rows: Vec<Vec<usize>> = vec![];
        for r in 0..t.rows.len() {
            match rows.last_mut() {
                Some(group) if seams.binary_search(&r).is_ok() => group.push(r),
                _ => rows.push(vec![r]),
            }
        }
        let before = |r: usize| seams.iter().filter(|&&s| s <= r).count();
        let merges = t
            .merges
            .iter()
            .filter(|m| seams.binary_search(&m.row).is_err())
            .map(|m| CellMerge {
                row: m.row - before(m.row),
                rowspan: m.rowspan - (before(m.row + m.rowspan - 1) - before(m.row)),
                ..*m
            })
            .filter(|m| m.rowspan > 1 || m.colspan > 1)
            .collect();
        Fold { rows, merges }
    }
}

/// The text a cell ends with and the text it starts with, when both ends are
/// text.
fn text_end(runs: &[Inline]) -> Option<&str> {
    match runs.last()? {
        Inline::Text { text, .. } => Some(text),
        _ => None,
    }
}
fn text_start(runs: &[Inline]) -> Option<&str> {
    match runs.first()? {
        Inline::Text { text, .. } => Some(text),
        _ => None,
    }
}

/// Append the content of a seam row's cell (`next`, from source `next_runs`)
/// to the cell it continues (`cell`, ending with source `runs`). A sentence
/// running on over the break joins the last paragraph without a break, as
/// other cell text continued over a page break does.
pub(crate) fn append(cell: &mut TableCell, runs: &[Inline], next: TableCell, next_runs: &[Inline]) {
    let mut children = next.children.into_iter().peekable();
    let runs_on = text_end(runs)
        .zip(text_start(next_runs))
        .is_some_and(|(last, first)| kanpo_parser::model::cell_text_continues(last.trim_end(), first.trim_start()));
    if runs_on {
        if let (Some(TableCellContent::Paragraph(last)), Some(TableCellContent::Paragraph(_))) =
            (cell.children.last_mut(), children.peek())
        {
            if let Some(TableCellContent::Paragraph(first)) = children.next() {
                last.children.extend(first.children);
            }
        }
    }
    cell.children.extend(children);
}
