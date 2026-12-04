//! A table nested in a comparison cell runs over two page breaks (workbook
//! case 15, printed pages 213-215). Its rows continue at both breaks: the
//! source draws no rule at the table's end side or at the next page's start
//! side, and the same 上欄/下欄 rules continue.
use kanpo_parser::model::{Block, Run};

const PDF: &[u8] = include_bytes!("data/workbook/case-15.pdf");

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}
fn text(runs: &[Run]) -> String {
    runs.iter().map(|r| r.text.as_str()).collect()
}

#[test]
fn a_nested_table_keeps_its_rows_over_page_breaks_inside_one_comparison_row() {
    let pages = kanpo_parser::page_inputs(PDF).unwrap();
    let analysis = kanpo_parser::analyze_item(&pages[31..34]);
    let rows = analysis
        .articles
        .iter()
        .flat_map(|a| &a.document.blocks)
        .filter_map(|b| match b {
            Block::Shinkyu { rows, .. } => Some(rows),
            _ => None,
        })
        .flatten()
        .filter(|r| r.after.iter().any(|x| x.table.is_some()))
        .collect::<Vec<_>>();
    // One comparison row holds the whole table and the paragraph after it.
    let [row] = rows.as_slice() else { panic!("{} rows hold a table", rows.len()) };
    let [.., table, tail] = row.after.as_slice() else { panic!("no table") };
    assert!(compact(&tail.text).starts_with("２機構は、前項に規定する報告書"));
    let table = table.table.as_ref().unwrap();
    let cells = table
        .rows
        .iter()
        .map(|r| r.iter().map(|c| text(c)).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(cells.len(), 3, "{cells:#?}");
    let heads = cells.iter().map(|r| compact(&r[0])).collect::<Vec<_>>();
    assert!(heads[0].starts_with("一事業年度における医療情報化推進業務の実績"));
    assert!(heads[1].starts_with("二中期計画の期間の終了時に見込まれる"));
    assert!(heads[2].starts_with("三中期計画の期間における医療情報化推進業務の実績"));
    // Each 下欄 reads in page order across both breaks: the part on the later
    // page follows the part on the earlier page within the same cell.
    let order = |cell: &str, parts: &[&str]| {
        let c = compact(cell);
        let at = parts.iter().map(|p| c.find(&compact(p)).unwrap_or_else(|| panic!("{p} missing in {c}"))).collect::<Vec<_>>();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{parts:?} out of order in {c}");
    };
    order(&cells[0][1], &["ロ　当該事業年度における業務運営の状況", "ハ　当該業務に係る指標", "ニ　当該事業年度の属する", "二　当該業務が地域における", "ロ　業務運営上の課題", "ハ　過去の報告書"]);
    order(&cells[1][1], &["一　中期計画の期間の終了時", "二　当該業務が総合確保法", "イ　総合確保法", "ロ　業務運営上の課題", "ハ　過去の報告書"]);
    assert!(compact(&cells[0][1]).ends_with("その実施状況"));
    assert!(compact(&cells[1][1]).ends_with("その実施状況"));
}
