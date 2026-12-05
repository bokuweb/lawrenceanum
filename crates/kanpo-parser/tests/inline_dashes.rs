//! A no-value dash printed between two amounts, or between two brackets, is read between them.
fn lines(path: &str) -> Vec<String> {
    let pdf = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    kanpo_parser::analyze_item(&kanpo_parser::page_inputs(&pdf).unwrap()).text.lines().map(str::to_owned).collect()
}
fn has(lines: &[String], line: &str) -> bool {
    lines.iter().any(|l| l == line)
}
#[test]
fn a_dash_between_two_amounts_of_a_line_is_read() {
    let page = lines("tests/data/native-amount-marks/20260731g001720301.pdf");
    for line in [
        "歳入7,894,751　－　9,533,850　9,533,850　1,639,099　120.7",
        "歳出6,878,861　－　4,519,411　4,519,411　2,359,449　65.6",
        // Already read before this rule, by the amounts of the line after it.
        "歳入　922,420,785　－　723,303,876　723,303,876　△199,116,908　78.4",
        // No dash is printed in this line.
        "歳出　934,775,795　1,686,061　565,772,863　567,458,925　367,316,870　60.7",
    ] {
        assert!(has(&page, line), "{line}");
    }
}
#[test]
fn dashes_in_one_gap_are_all_read_before_the_marked_amount() {
    let page = lines("tests/data/native-wrapped-amounts/20260731g001720302.pdf");
    assert!(has(&page, "法人税　20,696,000,000　－　－　－　△20,696,000,000"));
}
#[test]
fn a_dash_between_the_brackets_of_a_form_cell_is_read() {
    let page = lines("tests/archive/pages/20260723g00163/20260723g001630100.pdf");
    assert!(page.iter().any(|l| l.contains("〒（　－　）")));
    assert!(!page.iter().any(|l| l.contains("〒（　）")));
}
