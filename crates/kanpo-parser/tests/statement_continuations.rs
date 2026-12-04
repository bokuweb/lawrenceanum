//! A horizontal statement form continued past a column or page break stays a
//! table with the columns the page repeats.
use kanpo_parser::{analyze_item, model::Block, page_inputs, trace::Table};

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn statement_continuations_after_column_and_page_breaks_are_tables() {
    let a = analyze_item(&page_inputs(include_bytes!("data/workbook/case-17.pdf")).unwrap());
    // (page, first and last account of the continuation, closing rule drawn)
    for (page, first, last) in [
        // 損益計算書: p3 → p4 left column → top of p4 right column.
        (4, "政府交付金収入", "（又は経常損失）"),
        (4, "特別利益", "（又は当期純損失）"),
        // 連結損益計算書: p7 → p8 left column.
        (8, "経常費用", "（又は親会社株主に帰属する当期純損失）"),
        // 連結損益及び包括利益計算書: p9 left → p9 right column.
        (9, "特別損失", "非支配株主に係る包括利益"),
        // 連結キャッシュ・フロー計算書: p10 → p11 left column.
        (11, "財務活動によるキャッシュ・フロー", "現金及び現金同等物の期末残高"),
    ] {
        let p = &a.pages[page - 1];
        let tables: Vec<&Table> = p.regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).collect();
        let t = tables
            .iter()
            .find(|t| t.cells.iter().any(|c| c.row == 0 && c.col == 0 && compact(&c.text) == first))
            .unwrap_or_else(|| panic!("p{page}: {first} starts a table"));
        // The page repeats the 科目 (279pt) and 金額 (64pt) columns.
        let mut xs: Vec<f32> = t.cells.iter().flat_map(|c| [c.x0, c.x1]).collect();
        xs.sort_by(f32::total_cmp);
        xs.dedup();
        assert_eq!(xs.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>(), [279., 64.], "p{page}: {first}");
        // One row per account line, the amount column blank.
        let last_row = t.cells.iter().filter(|c| c.col == 0 && c.row + 1 == t.rows).map(|c| compact(&c.text)).collect::<Vec<_>>();
        assert_eq!(last_row, [last], "p{page}: {first}");
        assert!(t.cells.iter().all(|c| c.col == 0 || c.text.is_empty()), "p{page}: {first}");
        assert!(
            p.regions.iter().flat_map(|r| &r.lines).all(|l| l.table.is_some() || compact(&l.text) != first),
            "p{page}: {first} is not a plain line"
        );
    }
    // Each continuation joins the open table in the document: one table from
    // the 科目・金額 header through the last continued account.
    let tables: Vec<Vec<String>> = a.articles[0]
        .document
        .blocks
        .iter()
        .flat_map(|b| match b {
            Block::Paragraph { runs } => runs.as_slice(),
            _ => &[],
        })
        .filter_map(|r| r.table.as_ref())
        .map(|t| t.rows.iter().map(|row| compact(&row[0].iter().map(|r| r.text.as_str()).collect::<String>())).collect())
        .collect();
    for (first, last) in [
        ("政府交付金収入", "（又は当期純損失）"),
        ("経常費用", "（又は親会社株主に帰属する当期純損失）"),
        ("特別損失", "非支配株主に係る包括利益"),
        ("財務活動によるキャッシュ・フロー", "現金及び現金同等物の期末残高"),
    ] {
        assert!(
            tables.iter().any(|rows| rows[0] == "科目"
                && rows.last().is_some_and(|r| r == last)
                && rows.iter().any(|r| r == first)),
            "{first} … {last} continue the open table"
        );
    }
}
