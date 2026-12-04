//! A quoted table row whose frame breaks at the bottom of a tier and continues,
//! open at the top, at the top of the same tier is read as one row, and the
//! 「…」を「…」に改め text around the frames reads in page order.
use kanpo_parser::model::Block;
use kanpo_parser::{analyze_item, page_inputs};

const PDF: &[u8] = include_bytes!("data/workbook/case-13.pdf");

/// The article text with each inline table as `[cell|cell]`.
fn flow() -> String {
    let a = analyze_item(&page_inputs(PDF).unwrap());
    let mut out = String::new();
    for article in &a.articles {
        for block in &article.document.blocks {
            let Block::Paragraph { runs } = block else { continue };
            for run in runs {
                match &run.table {
                    Some(t) => {
                        let cells: Vec<String> = t.rows[0]
                            .iter()
                            .map(|cell| cell.iter().map(|r| r.text.as_str()).collect())
                            .collect();
                        out.push_str(&format!("[{}]", cells.join("|")));
                    }
                    None => out.push_str(&run.text),
                }
            }
            out.push('\n');
        }
    }
    out
}

#[test]
fn broken_frame_and_its_continuation_read_as_one_row_between_the_quotes() {
    // Page 8: the quoted row breaks at the upper tier's bottom; 配当所 and 譲渡所
    // continue its lines at the top of the next host line.
    let text = flow();
    assert!(
        text.contains(
            "第二百五十八条第一項第三号の項中「[総所得金額|総所得金額、上場株式等に係る配当所得等の金額、上場株式等に係る譲渡所得等の金額]」を「[の総所得金額|の総所得金額、上場株式等に係る配当所得等の金額、上場株式等に係る譲渡所得等の金額]」に改め、同表第"
        ),
        "{text}"
    );
}

#[test]
fn both_quotes_of_one_amendment_can_break_in_the_same_tier() {
    // Page 12: the old row breaks after 依頼 and continues with 書又は; the new row
    // breaks after its last line, so its continuation carries only the closing rule.
    let text = flow();
    assert!(
        text.contains("「[通知書、依頼書又は|依頼書又は]」を「[書類、通知書又は依頼書|依頼書又は書類]」に改め、同表前条第一項の項中"),
        "{text}"
    );
}

#[test]
fn continuation_starting_inside_the_first_cell_joins_that_cell() {
    // Page 20: only 「の総」 fits above the tier's bottom rule; 所得金額 continues the
    // first cell at the top of the tier, followed by the second cell.
    let text = flow();
    assert!(
        text.contains(
            "条第一項第三号の項中「[総所得金額|総所得金額、先物取引に係る雑所得等の金額]」を「[の総所得金額|の総所得金額、先物取引に係る雑所得等の金額]」に改め、同表第二百六十"
        ),
        "{text}"
    );
    assert!(
        text.contains("」を「[の総所得金額|の総所得金額、租税特別措置法第四十一条の十四第一項（先物取引に係る雑所得等の課税の特例）に規定する先物取引に係る雑所得等の金額（同法第四十一条の十五第一項（先物取引の差金等決済に係る損失の繰越控除）の規定の適用がある場合には、その適用後の金額）]」に改め、同表第二百六十一条第二"),
        "{text}"
    );
}

#[test]
fn closed_frames_of_long_quoted_text_are_tables_on_their_lines() {
    // Page 8: the old row closes the upper tier, its second cell set in many
    // lines of small text; the new row opens the lower tier between 「を」 and
    // 「に改める。」 on the same printed line.
    let text = flow();
    assert!(
        text.contains(
            "」に改め、同表第二百六十一条第一号の項中「[総所得金額|総所得金額、租税特別措置法第八条の四第一項（上場株式等に係る配当所得等の課税の特例）に規定する上場株式等に係る配当所得等の金額（同法第三十七条の十二の二第一項又は第五項（上場株式等に係る譲渡損失の損益通算及び繰越控除）の規定の適用がある場合には、その適用後の金額。以下「上場株式等に係る配当所得等の金額」という。）、同法第三十七条の十一第一項（上場株式等に係る譲渡所得等の課税の特例）に規定する上場株式等に係る譲渡所得等の金額（同法第三十七条の十二の二第五項の規定の適用がある場合には、その適用後の金額。以下「上場株式等に係る譲渡所得等の金額」という。）]」を「[の総所得金額|の総所得金額、"
        ),
        "{text}"
    );
    assert!(text.contains("以下「上場株式等に係る譲渡所得等の金額」という。）]」に改める。"), "{text}");
}
