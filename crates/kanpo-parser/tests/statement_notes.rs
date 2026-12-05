//! Cells of statement forms keep the lines the page sets: an account wrapped
//! without leading is one line, an account set apart by leading is the next
//! item, and a placeholder amount wrapped in a narrow cell stays in its cell
//! and row.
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

/// The account column read top to bottom: each cell of column 0 in row order, one entry per line.
fn account_lines(t: &Table) -> Vec<String> {
    let mut cells: Vec<_> = t.cells.iter().filter(|c| c.col == 0).collect();
    cells.sort_by_key(|c| c.row);
    cells.iter().flat_map(|c| c.text.lines().map(compact)).collect()
}

#[test]
fn accounts_wrapped_without_leading_are_one_line_and_spaced_accounts_separate() {
    // p12 連結貸借対照表, 純資産の部: 「その他の包括利益累計額合」 wraps to 「計」 without leading;
    // every account is set apart from the one before by leading, 「退職給付に係る調整累計額」 and
    // 「その他の包括利益累計額合」 both reaching the cell's right edge.
    let a = analysis();
    let t = tables(&a, 12)
        .into_iter()
        .find(|t| t.cells.iter().any(|c| compact(&c.text) == "負債及び純資産の部合計"))
        .expect("純資産の部");
    let lines = account_lines(t);
    let expected = [
        "資本金", "資本剰余金", "利益剰余金", "株主資本合計", "その他有価証券評価差額金", "繰延ヘッジ損益", "為替換算調整勘定",
        "退職給付に係る調整累計額", "その他の包括利益累計額合計", "株式引受権", "非支配株主持分", "純資産の部合計",
    ];
    assert!(lines.windows(expected.len()).any(|w| w == expected), "{lines:?}");
}

#[test]
fn a_cell_of_two_pitches_breaks_only_at_leading_even_in_a_heading_row() {
    // 独立行政法人の利益剰余金計算書 (continued at the page top, so its first row reads as a heading
    // row): names wrap without leading (「（１）　利益の処分又は損」「失の処理」) and the next
    // account follows after leading, though the line before reaches the right edge.
    let pages = page_inputs(include_bytes!("archive/pages/20260831g00194/20260831g001940050.pdf")).unwrap();
    let a = analyze_item(&pages);
    let t = tables(&a, 1)
        .into_iter()
        .find(|t| t.cells.iter().any(|c| c.text.contains("国庫納付金の納付")))
        .expect("利益剰余金の当期変動額");
    let lines = account_lines(t);
    let expected = [
        "Ⅲ利益剰余金の当期変動額", "（１）利益の処分又は損失の処理", "前中期目標期間からの繰越し", "利益処分による積立",
        "利益処分（又は損失処理）による取崩し", "国庫納付金の納付", "（２）その他", "当期純利益（又は当期純損失）",
        "前中期目標期間繰越積立金取崩額", "目的積立金取崩額", "その他の利益剰余金の当期変動額（純額）",
    ];
    assert!(lines.windows(expected.len()).any(|w| w == expected), "{lines:?}");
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
