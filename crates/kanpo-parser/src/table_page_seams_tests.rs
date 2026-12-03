use super::*;
use crate::trace::TableCell;

// A vertical table whose end row is the leftmost column at x = 46: an
// upper cell (y 100..170) and a lower cell (y 170..410), as on case 11 p2.
fn table() -> Table {
    let cell = |row, col, x0, x1, y0, y1| TableCell {
        row,
        col,
        rowspan: 1,
        colspan: 1,
        x0,
        y0,
        x1,
        y1,
        text: String::new(),
        words: vec![],
    };
    Table {
        x0: 46.,
        y0: 100.,
        x1: 120.,
        y1: 410.,
        rows: 2,
        cols: 2,
        cells: vec![
            cell(0, 0, 80., 120., 100., 170.),
            cell(0, 1, 80., 120., 170., 410.),
            cell(1, 0, 46., 80., 100., 170.),
            cell(1, 1, 46., 80., 170., 410.),
        ],
    }
}
fn edges(lines: &[[f64; 4]], fills: &[[f64; 4]]) -> Vec<Option<Edge>> {
    let t = table();
    let row = row(&t, true, true).unwrap();
    let scene = Scene::for_test(&[]).with_paint(lines, fills);
    (0..2).map(|c| edge(&scene, &row, c, true)).collect()
}
// The table's own bounds: its top and bottom rules and the inner divider,
// all ending at the page-side edge.
const BOUNDS: [[f64; 4]; 3] = [
    [46., 100., 120., 100.],
    [46., 170., 120., 170.],
    [46., 410., 120., 410.],
];

#[test]
fn an_edge_without_paint_is_open() {
    assert_eq!(edges(&BOUNDS, &[]), [Some(Edge::Open), Some(Edge::Open)]);
}

#[test]
fn a_rule_closes_only_the_cells_it_covers() {
    let mut lines = BOUNDS.to_vec();
    lines.push([46., 170., 46., 410.]);
    assert_eq!(edges(&lines, &[]), [Some(Edge::Open), Some(Edge::Ruled)]);
}

#[test]
fn a_frame_side_running_past_the_table_is_not_a_row_rule() {
    let mut lines = BOUNDS.to_vec();
    lines.push([46., 90., 46., 420.]);
    assert_eq!(edges(&lines, &[]), [Some(Edge::Open), Some(Edge::Open)]);
}

#[test]
fn a_rule_over_part_of_a_cell_or_other_paint_leaves_the_edge_undecided() {
    let mut partial = BOUNDS.to_vec();
    partial.push([46., 170., 46., 300.]);
    assert_eq!(edges(&partial, &[]), [Some(Edge::Open), None]);
    let mut crossing = BOUNDS.to_vec();
    crossing.push([30., 130., 120., 130.]);
    assert_eq!(edges(&crossing, &[]), [None, Some(Edge::Open)]);
    assert_eq!(edges(&BOUNDS, &[[40., 200., 50., 260.]]), [Some(Edge::Open), None]);
}
