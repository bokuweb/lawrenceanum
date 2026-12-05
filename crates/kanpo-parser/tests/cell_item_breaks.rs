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

#[test]
fn sentence_ending_at_the_column_foot_continues_at_the_hanging_position() {
    // 「一　…実績。」が列末まで組まれ、次の列は項目の続きの位置（1 字下げ）から空きなしに
    // 「なお、…」と続く。同じ位置から始まる「イ　…」（頭の後に空き）は別の項目のまま。
    fn texts<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
        match v {
            serde_json::Value::String(s) => out.push(s),
            serde_json::Value::Array(a) => a.iter().for_each(|x| texts(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| texts(x, out)),
            _ => {}
        }
    }
    let pages = kanpo_parser::page_inputs(include_bytes!("data/workbook/case-15.pdf")).unwrap();
    let a = serde_json::to_value(kanpo_parser::analyze_item(&pages)).unwrap();
    let mut all = vec![];
    texts(&a, &mut all);
    let cell = all
        .into_iter()
        .find(|t| t.starts_with("一　中期計画の期間における医療情報化推進業務の実績。"))
        .expect("cell of item 一");
    let items: Vec<&str> = cell.split('\n').filter(|s| !s.is_empty()).collect();
    assert!(
        items[0].starts_with("一　中期計画の期間における医療情報化推進業務の実績。なお、当該業務の実績は、"),
        "{items:?}"
    );
    assert!(items[0].ends_with("を明らかにしたものでなければならない。"), "{items:?}");
    assert_eq!(items[1], "イ　中期計画の実施状況", "{items:?}");
}

#[test]
fn one_line_item_at_a_confirmed_hanging_head_starts_its_own_paragraph() {
    // 「一」で 2 行目以降が 1 字下がることを確かめた頭の高さから、1 行だけの「二」が列末まで組まれ、
    // 「三」が同じ頭の高さから始まる。
    let items = cell(
        include_bytes!("data/source-inserted-structure/20260729g001690098.pdf"),
        "一　サンプリング補助者講習の業務の全部又は一部を休止し",
    );
    assert_eq!(items[1], "二　休止し、又は廃止するサンプリング補助者講習の業務の範囲", "{items:?}");
    assert!(items[2].starts_with("三　サンプリング補助者講習の業務の全部又は一部を休止し"), "{items:?}");
    assert_eq!(items.len(), 4, "{items:?}");
}
