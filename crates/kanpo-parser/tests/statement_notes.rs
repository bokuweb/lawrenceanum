//! Cells of the case-17 statement forms keep the lines the page sets: an
//! account set apart in a cell is not joined to the next one, and a
//! placeholder amount wrapped in a narrow cell stays in its cell and row.
use kanpo_parser::{analyze_item, page_inputs, trace::Table};

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn analysis() -> kanpo_parser::Analysis {
    analyze_item(&page_inputs(include_bytes!("data/workbook/case-17.pdf")).unwrap())
}

fn tables(a: &kanpo_parser::Analysis, page: usize) -> Vec<&Table> {
    a.pages[page - 1].regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).collect()
}

#[test]
fn an_account_set_apart_from_a_tightly_wrapped_one_is_not_joined_to_it() {
    // p12 連結貸借対照表: 「退職給付に係る調整累計額」 and 「その他の包括利益累計額合」 both reach the
    // cell's right edge. Only 「計」 is set without leading under the line it continues.
    let a = analysis();
    let t = tables(&a, 12)
        .into_iter()
        .find(|t| t.cells.iter().any(|c| compact(&c.text) == "負債及び純資産の部合計"))
        .expect("純資産の部");
    let cell = t.cells.iter().find(|c| c.text.contains("その他の包括利益累計額合計")).unwrap();
    let lines: Vec<&str> = cell.text.lines().collect();
    let k = lines.iter().position(|l| *l == "その他の包括利益累計額合計").unwrap_or_else(|| panic!("{lines:?}"));
    assert_eq!(lines[k - 1], "退職給付に係る調整累計額", "{lines:?}");
}

#[test]
fn a_wrapped_placeholder_amount_stays_in_its_cell_and_row() {
    // p5 株主資本等変動計算書: 「△××」 wraps as 「△×」「×」 in the narrow amount cells of the
    // 準備金繰入 and 国庫納付金 rows.
    let a = analysis();
    let t = tables(&a, 5)
        .into_iter()
        .find(|t| t.cells.iter().any(|c| compact(&c.text) == "国庫納付金"))
        .expect("株主資本等変動計算書");
    let row = |label: &str| {
        let r = t.cells.iter().find(|c| c.col == 0 && compact(&c.text) == label).unwrap().row;
        let mut cells: Vec<_> = t.cells.iter().filter(|c| c.row == r && c.col > 0 && !c.text.is_empty()).map(|c| (c.col, c.text.as_str())).collect();
        cells.sort();
        cells
    };
    assert_eq!(row("準備金繰入"), [(5, "××"), (7, "△××")]);
    assert_eq!(row("国庫納付金"), [(7, "△××"), (8, "△××"), (9, "△××"), (14, "△××")]);
    assert!(t.cells.iter().all(|c| c.text != "×"), "no row of wrapped tails");
}
