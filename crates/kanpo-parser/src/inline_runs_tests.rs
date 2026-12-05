use super::*;
use crate::vertical::column_groups;

type Evidence = (Vec<NativeAxis>, Vec<NativeBounds>, Vec<Option<AxisFlow>>);

/// One source word: its axis, glyph box, and glyph range in drawing order.
fn evidence(words: &[(&str, [f32; 4], usize, usize)]) -> Evidence {
    let mut out: Evidence = Default::default();
    for &(axis, b, first, after) in words {
        let (mode, start, baseline, end) = match axis {
            "right" => (0, b[0], (b[1] + b[3]) / 2.0, b[2]),
            _ => (1, b[1], -(b[0] + b[2]) / 2.0, b[3]),
        };
        let html = scraper::Html::parse_fragment(&format!(
            "<word xmin='{}' ymin='{}' xmax='{}' ymax='{}' data-wmode='{mode}' data-native-xmin='{}' data-native-ymin='{}' \
             data-native-xmax='{}' data-native-ymax='{}' data-native-axis='{axis}' data-native-flow-start='{start}' \
             data-native-flow-baseline='{baseline}' data-native-flow-end='{end}' data-native-flow-leading='{}' \
             data-native-flow-trailing='0' data-native-flow-prefix='0' data-native-flow-first-glyph='{first}' \
             data-native-flow-after-glyph='{after}'>x</word>",
            b[0], b[1], b[2], b[3], b[0], b[1], b[2], b[3], (b[2] - b[0]).min(b[3] - b[1]),
        ));
        let word = html.select(&scraper::Selector::parse("word").unwrap()).next().unwrap();
        out.0.push(crate::native_word_axes::from_word(word));
        out.1.push(crate::native_word_bounds::from_word(word));
        out.2.push(crate::native_column_flow::from_word(word, Some(100)));
        assert!(out.2.last().unwrap().is_some(), "{axis} {b:?}");
    }
    out
}

/// The line 「…ジン」「I」「２」「製剤…」 as the page sets it: an 8pt column
/// whose words carry the half-em shift of a vertical font's box, a narrow
/// letter and a half-size digit side by side in one slot.
const LINE: [(&str, [f32; 4], usize, usize); 4] = [
    ("down", [120.5755, 91.0899, 128.5755, 211.0899], 0, 15),
    ("right", [121.1435, 212.2739, 124.1355, 220.4579], 15, 16),
    ("right", [124.0714, 215.662, 128.0714, 219.754], 16, 17),
    ("down", [120.5715, 219.0899, 128.5715, 419.0899], 17, 42),
];

fn cols(words: &[(&str, [f32; 4], usize, usize)]) -> Vec<Col> {
    words
        .iter()
        .enumerate()
        .map(|(id, &(axis, b, first, _))| {
            let shift = if axis == "down" { 4.0 } else { 0.0 };
            let text = match first { 0 => "ジン", 15 => "I", 16 => "２", _ => "製剤" };
            Col { id, x: b[0] + shift, x1: b[2] + shift, y: b[1], y1: b[3], text: text.into() }
        })
        .collect()
}

fn read(words: &[(&str, [f32; 4], usize, usize)]) -> Vec<String> {
    let (axes, bounds, flows) = evidence(words);
    let mut cols = cols(words);
    seat(&mut cols, &axes, &bounds, &flows);
    column_groups(cols).into_iter().map(|g| g.into_iter().map(|c| c.text).collect()).collect()
}

#[test]
fn a_letter_and_a_small_digit_set_across_one_slot_stay_where_the_line_prints_them() {
    assert_eq!(read(&LINE), ["ジンI２製剤"]);
    // At the head and at the foot of a line the one bordering word decides.
    assert_eq!(read(&LINE[1..]), ["I２製剤"]);
    assert_eq!(read(&LINE[..3]), ["ジンI２"]);
    // A wider letter makes the pair wider than the column; it is still centred on it.
    let mut wide = LINE;
    wide[1].1[0] -= 2.0;
    wide[1].1[2] += 2.0;
    wide[2].1[0] += 2.0;
    wide[2].1[2] += 2.0;
    assert_eq!(read(&wide), ["ジンI２製剤"]);
}

#[test]
fn words_that_do_not_form_one_group_in_one_slot_of_the_line_are_left_alone() {
    let unchanged = |words: &[(&str, [f32; 4], usize, usize)]| {
        let (axes, bounds, flows) = evidence(words);
        let place = |cols: &[Col]| cols.iter().map(|c| (c.id, c.x, c.x1, c.y, c.y1)).collect::<Vec<_>>();
        let mut seated = cols(words);
        seat(&mut seated, &axes, &bounds, &flows);
        assert_eq!(place(&seated), place(&cols(words)));
    };
    // A gap between the two words.
    let mut apart = LINE;
    apart[1].1[0] -= 1.0;
    apart[1].1[2] -= 1.0;
    unchanged(&apart);
    // Not consecutive in drawing order.
    let mut later = LINE;
    later[2].2 = 60;
    later[2].3 = 61;
    unchanged(&later);
    // The pair is not centred on the column.
    let mut beside = LINE;
    for k in [1, 2] {
        beside[k].1[0] -= 5.0;
        beside[k].1[2] -= 5.0;
    }
    unchanged(&beside);
    // More than a character away from the words drawn before and after it.
    let mut far = LINE;
    for k in [1, 2] {
        far[k].1[1] += 20.0;
        far[k].1[3] += 20.0;
    }
    far[3].1[1] += 40.0;
    unchanged(&far);
    // One word alone, and a pair with no vertical word drawn next to it.
    unchanged(&[LINE[0], LINE[1], LINE[3]]);
    let mut alone = LINE;
    alone[0].3 = 14;
    alone[3].2 = 18;
    unchanged(&alone);
}

#[test]
fn the_workbook_page_reads_the_letters_inside_their_lines() {
    let pdf = include_bytes!("../tests/data/workbook/case-10-listed-3.pdf");
    let analysis = crate::analyze_item(&crate::page_inputs(pdf).unwrap());
    assert_eq!(analysis.text.matches("プロスタグランジンI２製剤").count(), 2);
    assert_eq!(analysis.text.matches("、H２遮断剤").count(), 2);
    assert!(analysis.text.lines().all(|line| !matches!(line.trim(), "I" | "H")));
}
