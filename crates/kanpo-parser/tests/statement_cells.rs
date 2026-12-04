//! Marks and labels of a statement form stay in the cell and on the line the
//! page prints them.
use kanpo_parser::{analyze_item, page_inputs, trace::Table};

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn tables(a: &kanpo_parser::Analysis, page: usize) -> Vec<&Table> {
    a.pages[page - 1].regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).collect()
}

#[test]
fn amount_column_triangles_share_the_row_of_their_account() {
    let a = analyze_item(&page_inputs(include_bytes!("data/workbook/case-17.pdf")).unwrap());
    // p12 連結貸借対照表: 「△」 in all five amount columns on the 貸倒引当金 and
    // 投資損失引当金 lines. Each Poppler box crosses the rule left of its column.
    let t = tables(&a, 12)
        .into_iter()
        .find(|t| t.cells.iter().any(|c| compact(&c.text) == "資産の部合計"))
        .expect("連結貸借対照表");
    for label in ["貸倒引当金", "投資損失引当金"] {
        let row = t
            .cells
            .iter()
            .find(|c| c.col == 0 && compact(&c.text) == label)
            .unwrap_or_else(|| panic!("{label} owns its row"))
            .row;
        let mut marks: Vec<_> = t.cells.iter().filter(|c| c.row == row && c.col > 0).map(|c| (c.col, c.text.as_str())).collect();
        marks.sort();
        assert_eq!(marks, [(1, "△"), (2, "△"), (3, "△"), (4, "△"), (5, "△")], "{label}");
    }
    assert!(t.cells.iter().filter(|c| c.col == 0).all(|c| !c.text.contains('△')));
    assert_eq!(t.cells.iter().map(|c| c.text.matches('△').count()).sum::<usize>(), 10);
}

#[test]
fn header_cells_span_the_header_rows_the_page_draws() {
    let a = analyze_item(&page_inputs(include_bytes!("data/workbook/case-17.pdf")).unwrap());
    // 株主資本等変動計算書 (p5, four header bands) and 連結株主資本等変動計算書
    // (p10, two bands): the blank stub and the columns without subdivisions
    // span every band.
    for (page, bands, spanning) in [
        (5, 4, &["", "株式引受権", "純資産合計"][..]),
        (10, 2, &["", "株式引受金", "新株予約券", "非支配株主持分", "純資産合計"][..]),
    ] {
        let t = tables(&a, page)
            .into_iter()
            .find(|t| t.cells.iter().any(|c| compact(&c.text) == "純資産合計"))
            .unwrap_or_else(|| panic!("p{page}: 変動計算書"));
        for text in spanning {
            let c = t
                .cells
                .iter()
                .find(|c| c.row == 0 && compact(&c.text) == *text)
                .unwrap_or_else(|| panic!("p{page}: {text:?} heads the table"));
            assert_eq!(c.rowspan, bands, "p{page}: {text:?}");
        }
    }
    // The 「—」 of 当期変動額合計 under その他資本剰余金 and ××積立金.
    let t = tables(&a, 5).into_iter().find(|t| t.cells.iter().any(|c| compact(&c.text) == "当期変動額合計")).unwrap();
    let row = t.cells.iter().find(|c| compact(&c.text) == "当期変動額合計").unwrap().row;
    let mut dashes: Vec<_> = t.cells.iter().filter(|c| c.row == row && c.text == "－").map(|c| c.col).collect();
    dashes.sort();
    assert_eq!(dashes, [3, 6]);
}

#[test]
fn labels_set_apart_in_one_cell_stay_apart() {
    let a = analyze_item(&page_inputs(include_bytes!("data/workbook/case-17.pdf")).unwrap());
    // p11 引当金: 「貸倒引当金」 at the top of the cell and 「計」 at its foot
    // reach the cell's right edge but are five lines apart.
    let t = tables(&a, 11).into_iter().find(|t| t.cells.iter().any(|c| compact(&c.text) == "計上理由及び算定方法")).unwrap();
    assert!(t.cells.iter().any(|c| c.text == "貸倒引当金\n計"));
}
