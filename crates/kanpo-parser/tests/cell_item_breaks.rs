//! 表のセルの中の項目（号・イロハ・（１）など）は、原本が行を改めている位置で段落を分け、
//! 項目の中の折り返しはつなぐ。
fn cell(pdf: &[u8], head: &str) -> Vec<String> {
    let a = kanpo_parser::analyze_item(&kanpo_parser::page_inputs(pdf).unwrap());
    let text = a
        .pages
        .iter()
        .flat_map(|p| &p.regions)
        .flat_map(|r| &r.lines)
        .filter_map(|l| l.table.as_ref())
        .flat_map(|t| &t.cells)
        .find(|c| c.text.starts_with(head))
        .unwrap_or_else(|| panic!("cell starting with {head}"))
        .text
        .clone();
    text.split('\n').filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

#[test]
fn item_after_hanging_wrap_starts_its_own_paragraph() {
    // 「２」の 2 行目は 1 字下がり、「３」は「２」の頭の高さから始まる。
    let items = cell(
        include_bytes!("archive/pages/20260814t00041/20260814t000410002.pdf"),
        "２　１以外の無線局",
    );
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(
        items[0],
        "２　１以外の無線局であって、令和八年十月二十八日から令和九年四月二十八日までの間に免許の有効期間が満了するもの"
    );
    assert!(items[1].starts_with("３　１及び２の規定にかかわらず、"), "{items:?}");
}

#[test]
fn item_after_a_two_line_hanging_item_starts_its_own_paragraph() {
    // 「一」は 2 行目が 1 字下がって列末まで組まれ、「二」は「一」の頭の高さから始まる。
    let items = cell(
        include_bytes!("data/source-inserted-structure/20260729g001690098.pdf"),
        "一　変更前及び変更後の登録サンプリング補助者講習機関の氏名",
    );
    assert_eq!(
        items,
        [
            "一　変更前及び変更後の登録サンプリング補助者講習機関の氏名又は名称及び住所並びに法人にあつては、その代表者の氏名",
            "二　変更した年月日",
        ]
    );
}

#[test]
fn hanging_wrap_inside_an_item_stays_joined() {
    let items = cell(
        include_bytes!("data/source-inserted-structure/20260729g001690094.pdf"),
        "一　学校教育法による大学又は高等専門学校において理科系統",
    );
    assert_eq!(
        items,
        [
            "一　学校教育法による大学又は高等専門学校において理科系統の正規の課程を修めて卒業した者であつて、その後三年以上労働衛生に関する実務又は研究に従事した経験を有するもの",
            "二　前号に掲げる者と同等以上の知識経験を有する者",
        ]
    );
}
