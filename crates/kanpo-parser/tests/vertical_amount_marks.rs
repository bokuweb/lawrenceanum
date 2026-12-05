//! The negative mark 「△」 set at the head of an amount in a vertical statement is read with that amount.
fn lines(path: &str) -> Vec<String> {
    let pdf = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    kanpo_parser::analyze_item(&kanpo_parser::page_inputs(&pdf).unwrap()).text.lines().map(str::to_owned).collect()
}
fn has(lines: &[String], line: &str) -> bool {
    lines.iter().any(|l| l == line)
}
#[test]
fn a_negative_amount_in_a_vertical_statement_keeps_its_mark() {
    let page = lines("tests/archive/pages/20261016g00227/20261016g002270081.pdf");
    for line in ["利益剰余金　△三、六五九", "その他利益剰余金　△三、六五九"] {
        assert!(has(&page, line), "{line}");
    }
    // An amount without the mark stays positive.
    assert!(has(&page, "資本金　四〇、〇〇〇"));
    let page = lines("tests/archive/pages/20260903g00197/20260903g001970073.pdf");
    assert!(has(&page, "正味財産の部計　△一、八六〇、〇九三"));
    let page = lines("tests/data/native-caption-scopes164/20260721g001610125.pdf");
    for line in ["特別損益　△四〇", "法人税等調整額　△一七"] {
        assert!(has(&page, line), "{line}");
    }
}
#[test]
fn the_mark_goes_to_the_amount_below_it_not_to_a_line_beside_it() {
    let page = lines("tests/data/native-caption-scopes164/20261005g002190068.pdf");
    assert!(has(&page, "その他の包括利益累計額　△一七、四九九"));
    // 「（単位千米ドル）」 stands level with the mark, twelve lines to its right.
    assert!(has(&page, "貸借対照表の要旨　（単位千米ドル）"));
    assert!(!page.iter().any(|l| l.contains("△（")));
}
