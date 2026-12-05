//! The cubic-metre unit 「㎥」 is read where the page prints it.
fn lines(path: &str) -> Vec<String> {
    let pdf = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    kanpo_parser::analyze_item(&kanpo_parser::page_inputs(&pdf).unwrap()).text.lines().map(str::to_owned).collect()
}
#[test]
fn a_unit_set_apart_after_each_capacity_is_read_after_it() {
    let page = lines("tests/archive/pages/20260930g00215/20260930g002150471.pdf");
    assert!(page.iter().any(|l| l == "7281　バックホウ　ＫＸ085－５　山積容量　0.28　㎥　平積容量　0.218　㎥　㈱クボタ"));
    assert_eq!(page.iter().map(|l| l.matches('㎥').count()).sum::<usize>(), 16);
}
#[test]
fn a_unit_inside_a_word_is_read_in_it() {
    let page = lines("tests/archive/pages/20260930g00215/20260930g002150375.pdf");
    assert!(page.iter().any(|l| l == "ステンレス鋼の場合＝8000㎏／㎥"));
    assert!(page.iter().any(|l| l.ends_with("天秤の校正に用いる校正分銅の密度　（㎏／㎥）")));
    assert_eq!(page.iter().map(|l| l.matches('㎥').count()).sum::<usize>(), 12);
}
