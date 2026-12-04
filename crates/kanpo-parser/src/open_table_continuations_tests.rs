use super::*;
use crate::{
    grid::GridCell,
    lines::VRule,
    trace::{Line, Region, TableCell},
};

const SIZE: [f32; 2] = [595., 842.];
const YS: [f32; 3] = [83.25, 195.25, 411.25];

fn cell(row: usize, col: usize, x: [f32; 2], y: [f32; 2]) -> TableCell {
    TableCell { row, col, rowspan: 1, colspan: 1, x0: x[0], x1: x[1], y0: y[0], y1: y[1], text: String::new(), words: vec![] }
}
/// The previous page's comparison field ends with a one-row table whose
/// left (end) side reaches x=46, ruled only at its right side.
fn previous() -> (PageTrace, PageRules) {
    let table = Table {
        x0: 46.,
        x1: 128.75,
        y0: 83.25,
        y1: 411.25,
        rows: 1,
        cols: 2,
        cells: vec![cell(0, 0, [46., 128.75], [83.25, 195.25]), cell(0, 1, [46., 128.75], [195.25, 411.25])],
    };
    let mut page = crate::native_table_scopes::test_page(vec![table.clone()], vec![], vec![]);
    page.layout = "tiers";
    [page.width, page.height] = SIZE;
    page.regions = vec![Region { role: Role::After, unit: 0, part: 0, lines: vec![Line { text: String::new(), words: vec![], table: Some(table) }] }];
    let rules = PageRules { vertical: vec![VRule { x: 128.75, y0: 83.25, y1: 411.25 }], ..Default::default() };
    (page, rules)
}
fn grid(ys: [f32; 3]) -> Grid {
    let c = |x0, y0| GridCell { x0, x1: x0 + 1, y0, y1: y0 + 1 };
    Grid { xs: vec![46., 282.643, 549.], ys: ys.to_vec(), cells: vec![c(1, 0), c(1, 1), c(0, 0), c(0, 1)] }
}
/// This page rules only the row bound between the grid's two rows, plus `extra`.
fn rules(extra: &[f32]) -> PageRules {
    let vertical = std::iter::once(282.643).chain(extra.iter().copied()).map(|x| VRule { x, y0: 83.25, y1: 411.25 }).collect();
    PageRules { vertical, ..Default::default() }
}
fn col(x: f32, y: f32) -> Col {
    Col { id: 0, x, x1: x + 9., y, y1: y + 100., text: "字".into() }
}

#[test]
fn a_grid_open_at_its_start_continues_the_open_table_with_the_same_cross_rules() {
    let (prev, prev_rules) = previous();
    let grids = [grid(YS)];
    let found = super::grid(&grids, &[col(300., 210.)], Some(&rules(&[])), Some((&prev, &prev_rules)), SIZE);
    assert_eq!(found, Some(&grids[0]));
}

#[test]
fn a_rule_at_either_side_of_the_break_closes_the_table() {
    let (prev, mut prev_rules) = previous();
    let grids = [grid(YS)];
    assert_eq!(super::grid(&grids, &[], Some(&rules(&[549.])), Some((&prev, &prev_rules)), SIZE), None);
    prev_rules.vertical.push(VRule { x: 46., y0: 83.25, y1: 411.25 });
    assert_eq!(super::grid(&grids, &[], Some(&rules(&[])), Some((&prev, &prev_rules)), SIZE), None);
}

#[test]
fn other_cross_rules_text_before_the_grid_or_two_candidates_refuse_the_continuation() {
    let (prev, prev_rules) = previous();
    let moved = [grid([83.25, 240., 411.25])];
    assert_eq!(super::grid(&moved, &[], Some(&rules(&[])), Some((&prev, &prev_rules)), SIZE), None);
    let grids = [grid(YS)];
    assert_eq!(super::grid(&grids, &[col(552., 150.)], Some(&rules(&[])), Some((&prev, &prev_rules)), SIZE), None);
    let twice = [grid(YS), grid(YS)];
    assert_eq!(super::grid(&twice, &[], Some(&rules(&[])), Some((&prev, &prev_rules)), SIZE), None);
}
