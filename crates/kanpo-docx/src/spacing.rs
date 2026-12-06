//! Source gaps in structural prose, certified by original Word rectangles.
use kanpo_parser::{
    trace::{Word, WordStatus},
    Analysis,
};

#[derive(Default)]
pub(crate) struct Spacing {
    gaps: Vec<Gap>,
    spans: Vec<Span>,
    /// The fields where a two-letter prose line is set letter-spaced
    /// (「附　則」) and where it is set together (a contents entry 「附則」).
    spaced: std::collections::BTreeSet<(usize, String)>,
    tight: std::collections::BTreeSet<(usize, String)>,
}

/// The field a region's prose belongs to: 0 body, 1 改正後, 2 改正前.
fn slot(role: kanpo_parser::trace::Role) -> usize {
    match role {
        kanpo_parser::trace::Role::After => 1,
        kanpo_parser::trace::Role::Before => 2,
        _ => 0,
    }
}
struct Gap {
    prefix: String,
    label: String,
    offset: usize,
    prose_only: bool,
    spaces: Option<usize>,
    /// The gap applies only to a paragraph whose whole text is `prefix`.
    whole: bool,
}
struct Span {
    prefix: String,
    start: usize,
    end: usize,
    prose_only: bool,
}
const N: &str = "〇零一二三四五六七八九十百千万億0123456789０１２３４５６７８９";
fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// An article label (「第二条の三」), or a whole range of them set at the head
/// of a deleted provision (「第八条及び第九条　削除」「第二十二条から第二十六条まで　削除」)
/// when that range is the entire original Word.
fn label(text: &str) -> Option<&str> {
    let first = article(text)?;
    let rest = &text[first.len()..];
    let range = rest
        .strip_prefix("及び")
        .and_then(|r| article(r).filter(|l| l.len() == r.len()))
        .or_else(|| {
            rest.strip_prefix("から")
                .and_then(|r| r.strip_suffix("まで"))
                .and_then(|r| article(r).filter(|l| l.len() == r.len()))
        });
    Some(if range.is_some() { text } else { first })
}

fn article(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('第')?;
    let n = rest
        .chars()
        .take_while(|c| N.contains(*c))
        .map(char::len_utf8)
        .sum::<usize>();
    if n == 0 || !rest[n..].starts_with('条') {
        return None;
    }
    let mut end = '第'.len_utf8() + n + '条'.len_utf8();
    while let Some(tail) = text[end..].strip_prefix('の') {
        let n = tail
            .chars()
            .take_while(|c| N.contains(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if n == 0 {
            break;
        }
        end += 'の'.len_utf8() + n;
    }
    Some(&text[..end])
}
/// Roman numerals numbering the levels below （１） (「（i）」「（ii）」).
const ROMAN: &str = "ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩivx";
/// Item subdivision labels (号の細分) of Japanese statutes, in iroha order.
const IROHA: &str = "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス";

fn prose_label(text: &str) -> Option<&str> {
    // A note heading, a one-letter item subdivision or a parenthesized
    // number (「（１）」「（ii）」) is a label only as a whole original Word;
    // the measured gap after it decides any space.
    let mut letters = text.chars();
    if text == "備考"
        || matches!((letters.next(), letters.next()), (Some(c), None) if IROHA.contains(c))
        || text
            .strip_prefix('（')
            .and_then(|t| t.strip_suffix('）'))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| N.contains(c) || ROMAN.contains(c)))
    {
        return Some(text);
    }
    let (start, rest) = text
        .strip_prefix('第')
        .map_or((0, text), |s| ('第'.len_utf8(), s));
    let n = rest
        .chars()
        .take_while(|c| N.contains(*c))
        .map(char::len_utf8)
        .sum::<usize>();
    if n == 0 {
        return None;
    }
    let mut end = start + n;
    if start > 0 {
        if let Some(c) = text[end..]
            .chars()
            .next()
            .filter(|c| "編章節款目部項号".contains(*c))
        {
            end += c.len_utf8();
        }
    }
    // Branch numbers (「第二条の三」「一の二」) belong to the label.
    while let Some(tail) = text[end..].strip_prefix('の') {
        let n = tail
            .chars()
            .take_while(|c| N.contains(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if n == 0 {
            break;
        }
        end += 'の'.len_utf8() + n;
    }
    Some(&text[..end])
}

/// A two-letter heading set one letter per original Word (「附　則」「備　考」).
/// The gap must be measured, so ordinary prose split into one-letter Words
/// without space is never letter-spaced. Longer lines set one letter per
/// Word (the promulgation 「御　名　　御　璽」) are measured by `line_gaps`
/// (`one_glyph_gaps`).
fn spaced_heading(words: &[Word], ids: &[usize]) -> Option<(String, Vec<(usize, usize)>)> {
    if ids.len() != 2 {
        return None;
    }
    let ws = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.status == WordStatus::Used))
        .collect::<Option<Vec<_>>>()?;
    if ws.iter().any(|w| compact(&w.text).chars().count() != 1) {
        return None;
    }
    let mut text = String::new();
    let mut gaps = Vec::new();
    for (i, w) in ws.iter().enumerate() {
        text.push_str(&compact(&w.text));
        if let Some(next) = ws.get(i + 1) {
            gaps.push((i + 1, line_gap(w, next).filter(|&n| n > 0)?));
        }
    }
    Some((text, gaps))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_character_names_can_follow_a_directional_office_word() {
        for horizontal in [false,true] {
            let mut w=words(1.,0.,0.,8.,horizontal);
            w[1].text="任".into();w[1].raw="任".into();
            let axis=if horizontal {0}else{1};
            w[1].source_box[axis+2]=w[1].source_box[axis]+8.;
            assert_eq!(measured(&w[0],&w[1]),Some(1));
            w[0].source_box[axis+2]=w[0].source_box[axis]+8.;
            assert_eq!(measured(&w[0],&w[1]),None,"two square glyphs do not prove the writing axis");
        }
    }
    /// Vertical original Words: `(text, top, bottom)` in an 8 pt column.
    fn column(spec: &[(&str, f32, f32)]) -> Vec<Word> {
        spec.iter()
            .enumerate()
            .map(|(id, &(text, a, b))| Word {
                id,
                x0: 0.,
                y0: a,
                x1: 8.,
                y1: b,
                source_box: [0., a, 8., b],
                raw: text.into(),
                text: text.into(),
                status: WordStatus::Used,
            })
            .collect()
    }
    #[test]
    fn branch_items_subdivisions_and_notes_keep_their_measured_gap() {
        for (label, body) in [
            ("一の二", "法第六条に規定する者"),
            ("イ", "非常災害廃棄物の処理"),
            ("備考", "国籍等については"),
            ("（１）", "博士の学位を授与された者"),
            ("（ii）", "法第三十七条に規定する"),
            ("14", "法第十条第八項第九号に規定する"),
        ] {
            let n = label.chars().count() as f32 * 8.;
            let mut s = Spacing::default();
            s.observe(&column(&[(label, 0., n), (body, n + 8., n + 88.)]), &[0, 1], true);
            let text = format!("{label}{body}");
            assert_eq!(s.gaps(&text, true), vec![(label.chars().count(), 1)], "{text}");
            let mut tight = Spacing::default();
            tight.observe(&column(&[(label, 0., n), (body, n, n + 80.)]), &[0, 1], true);
            assert!(tight.gaps(&text, true).is_empty(), "no source gap: {text}");
        }
        // A parenthesized number inside a longer Word is a reference, not a label.
        let mut s = Spacing::default();
        s.observe(
            &column(&[("（１）から（３）まで", 0., 80.), ("に掲げる", 88., 120.)]),
            &[0, 1],
            true,
        );
        assert!(s.gaps("（１）から（３）までに掲げる", true).is_empty());
        // A one-letter Word that merely starts a longer Word is not a label.
        let mut s = Spacing::default();
        s.observe(&column(&[("イ、第四号", 0., 40.), ("ロ", 48., 56.)]), &[0, 1], true);
        assert!(s.gaps("イ、第四号ロ", true).is_empty());
    }
    /// 縦中横「14」 (a horizontal run, its rectangle already the glyph frame)
    /// before vertical prose whose Poppler rectangle sits half an em right and
    /// one em above its glyphs (case-13 p2: 「14　法第十条…」).
    #[test]
    fn a_horizontal_number_in_a_vertical_line_meets_prose_in_the_glyph_frame() {
        let number = Word {
            id: 0,
            x0: 287.5,
            y0: 429.9,
            x1: 295.5,
            y1: 438.0,
            source_box: [287.5, 429.9, 295.5, 438.0],
            raw: "14".into(),
            text: "14".into(),
            status: WordStatus::Used,
        };
        let src = [291.5f32, 436.8, 299.5, 780.8];
        let em = src[2] - src[0];
        let prose = Word {
            id: 1,
            x0: src[0] - em / 2.,
            y0: src[1] + em,
            x1: src[2] - em / 2.,
            y1: src[3] + em,
            source_box: src,
            raw: "法第十条".into(),
            text: "法第十条".into(),
            status: WordStatus::Used,
        };
        assert_eq!(measured(&number, &prose), Some(1));
        let mut s = Spacing::default();
        s.observe(&[number.clone(), prose.clone()], &[0, 1], true);
        assert_eq!(s.gaps("14法第十条", true), vec![(2, 1)]);
        // A display box moved any other way is not the documented correction:
        // the two frames stay unrelated and authorize nothing.
        let mut moved = prose;
        moved.y0 += 1.;
        assert_eq!(measured(&number, &moved), None);
    }
    #[test]
    fn two_one_cell_words_are_measured_along_their_line() {
        // 「（２）　（１）に規定する」: two single-glyph numbers, one em apart.
        let mut s = Spacing::default();
        s.observe(
            &column(&[
                ("（２）", 0., 8.),
                ("（１）", 16., 24.),
                ("に規定する", 24., 64.),
            ]),
            &[0, 1, 2],
            true,
        );
        assert_eq!(s.gaps("（２）（１）に規定する", true), vec![(3, 1)]);
        let mut tight = Spacing::default();
        tight.observe(
            &column(&[
                ("（２）", 0., 8.),
                ("（１）", 8., 16.),
                ("に規定する", 16., 56.),
            ]),
            &[0, 1, 2],
            true,
        );
        assert!(tight.gaps("（２）（１）に規定する", true).is_empty());
    }
    #[test]
    fn a_line_of_one_glyph_words_counts_its_blanks_in_glyphs() {
        // 「御　名　　御　璽」: one, two and one em between the letters.
        let w = column(&[("御", 0., 8.), ("名", 16., 24.), ("御", 40., 48.), ("璽", 56., 64.)]);
        assert_eq!(one_glyph_gaps(&w, &[0, 1, 2, 3]), Some(vec![1, 2, 1]));
        // Touching letters count none; two letters alone are left to
        // `spaced_heading`.
        let w = column(&[("〔", 0., 8.), ("公", 8., 16.), ("告", 32., 40.), ("〕", 40., 48.)]);
        assert_eq!(one_glyph_gaps(&w, &[0, 1, 2, 3]), Some(vec![0, 2, 0]));
        assert_eq!(one_glyph_gaps(&w, &[0, 1]), None);
        // Letters spread to fill a width off the em grid are not measured.
        let w = column(&[("合", 0., 8.), ("計", 19., 27.), ("額", 38., 46.)]);
        assert_eq!(one_glyph_gaps(&w, &[0, 1, 2]), None);
    }
    #[test]
    fn a_wide_alignment_gap_and_a_narrow_digit_are_measured_along_the_line() {
        // A contents entry and its page number twelve em down the column.
        let w = column(&[("三七四）", 0., 32.), ("三", 128., 136.)]);
        assert_eq!(measured(&w[0], &w[1]), None, "wider than measured takes");
        assert_eq!(aligned(&w[0], &w[1]), Some(4));
        assert_eq!(blank_width(&w, &[0, 1], &w[0], &w[1]), 4);
        // A horizontal unit and a half-width digit three and a half em on.
        let row = |spec: &[(&str, f32, f32)]| {
            spec.iter()
                .enumerate()
                .map(|(id, &(text, a, b))| Word {
                    id,
                    x0: a,
                    y0: 0.,
                    x1: b,
                    y1: 8.2,
                    source_box: [a, 0., b, 8.2],
                    raw: text.into(),
                    text: text.into(),
                    status: WordStatus::Used,
                })
                .collect::<Vec<_>>()
        };
        let w = row(&[("10㎎１錠", 0., 32.), ("6", 60., 64.)]);
        assert_eq!(measured(&w[0], &w[1]), None, "the digit shows no axis");
        assert_eq!(aligned(&w[0], &w[1]), Some(3));
        // Two square letters show no line; Words on no common line are apart.
        let w = column(&[("合", 0., 8.), ("計", 40., 48.)]);
        assert_eq!(aligned(&w[0], &w[1]), None);
        let mut w = row(&[("10㎎１錠", 0., 32.), ("6", 60., 64.)]);
        w[1].source_box = [60., 20., 64., 28.2];
        assert_eq!(aligned(&w[0], &w[1]), None);
    }
    #[test]
    fn paint_or_a_glyph_between_two_words_fills_their_gap() {
        // 「資本剰余金」 and 「600」 on one vertical line, 40 pt apart.
        let (fa, fb) = ([0., 0., 8., 40.], [0., 80., 8., 104.]);
        let paint = |m: &[[f64; 4]]| filled(m, &[], fa, fb);
        // A cell rule across the line, also when drawn in two pieces that
        // meet inside the line, or drawn against the first Word's end.
        assert!(paint(&[[-20., 59.8, 28., 60.2]]));
        assert!(paint(&[[-20., 59.8, 4., 60.2], [4., 59.8, 28., 60.2]]));
        assert!(paint(&[[-20., 40.2, 28., 40.8]]));
        // A dash drawn inside the gap.
        assert!(paint(&[[3., 50., 5., 70.]]));
        // A line beside the text (an underline, a cell edge), the page's
        // ground under both Words and a rule past the second Word do not.
        assert!(!paint(&[[7.5, 0., 8.5, 104.]]));
        assert!(!paint(&[[-300., -100., 300., 900.]]));
        assert!(!paint(&[[-20., 119.8, 28., 120.2]]));
        // A glyph the text lost stands in the gap; the Words' own glyphs and
        // the next line's do not.
        assert!(filled(&[], &[[0., 56., 8., 64.]], fa, fb));
        assert!(!filled(&[], &[[0., 32., 8., 40.], [0., 80., 8., 88.], [10., 56., 18., 64.]], fa, fb));
    }
    #[test]
    fn a_blank_counts_whole_characters_of_the_line_pitch() {
        // 「総務大臣　林　　芳正」 in an 8 pt column: two em between the names.
        let w = column(&[("総務大臣", 0., 32.), ("林", 40., 48.), ("芳正", 64., 80.)]);
        assert_eq!(blank_width(&w, &[0, 1, 2], &w[1], &w[2]), 2);
        assert_eq!(blank_width(&w, &[0, 1, 2], &w[0], &w[1]), 1);
        // A gap a quarter short of three characters is three; half way
        // between one and two (a framed quotation's edge) stays one.
        let w = column(&[("法律第", 0., 24.), ("号）", 46., 62.)]);
        assert_eq!(blank_width(&w, &[0, 1], &w[0], &w[1]), 3);
        let w = column(&[("法律第", 0., 24.), ("号）", 36., 52.)]);
        assert_eq!(blank_width(&w, &[0, 1], &w[0], &w[1]), 1);
        // The same two em on a line spread to a 12 pt pitch is one step
        // of its own pitch, one character.
        let w = column(&[("均等に割る", 0., 56.), ("語", 72., 80.)]);
        assert_eq!(blank_width(&w, &[0, 1], &w[0], &w[1]), 1);
    }
    #[test]
    fn letter_spaced_headings_apply_only_to_the_whole_paragraph() {
        let mut s = Spacing::default();
        s.observe(&column(&[("附", 0., 8.), ("則", 16., 24.)]), &[0, 1], true);
        assert_eq!(s.gaps("附則", true), vec![(1, 1)]);
        assert!(s.gaps("附則第一条第二号に掲げる規定", true).is_empty());
        assert!(s.gaps("附則", false).is_empty(), "table cells are not prose headings");
        let mut tight = Spacing::default();
        tight.observe(&column(&[("附", 0., 8.), ("則", 8., 16.)]), &[0, 1], true);
        assert!(tight.gaps("附則", true).is_empty());
        // The same two letters set together in a comparison field (a
        // contents entry 「附則」) keep no blank there; the body heading
        // keeps its own. A field that sets them both ways is left as it was.
        s.observe_in(&column(&[("附則", 0., 16.)]), &[0], Some(1));
        use kanpo_parser::media::Field;
        assert!(s.gaps_in("附則", true, Field::After).is_empty());
        assert_eq!(s.gaps_in("附則", true, Field::Paragraph), vec![(1, 1)]);
        s.observe_in(&column(&[("附", 0., 8.), ("則", 16., 24.)]), &[0, 1], Some(1));
        assert_eq!(s.gaps_in("附則", true, Field::After), vec![(1, 1)]);
    }
    fn words(scale: f32, dx: f32, dy: f32, gap: f32, horizontal: bool) -> Vec<Word> {
        [
            ("第一条", 0., 24.),
            ("本文を定める。", 24. + gap, 80. + gap),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (text, a, b))| {
            let rect = if horizontal {
                [dx + a * scale, dy, dx + b * scale, dy + 8. * scale]
            } else {
                [dx, dy + a * scale, dx + 8. * scale, dy + b * scale]
            };
            Word {
                id,
                x0: rect[0],
                y0: rect[1],
                x1: rect[2],
                y1: rect[3],
                source_box: rect,
                raw: text.into(),
                text: text.into(),
                status: WordStatus::Used,
            }
        })
        .collect()
    }
    #[test]
    fn article_space_uses_measured_em_in_both_axes_and_at_arbitrary_scale() {
        for horizontal in [false, true] {
            for (scale, dx, dy) in [(1., 0., 0.), (0.7, 42., 73.), (1.8, 93., 23.)] {
                let mut s = Spacing::default();
                s.observe(&words(scale, dx, dy, 8., horizontal), &[0, 1], false);
                assert_eq!(s.gap("第一条本文を定める。"), Some(("第一条", 1)));
                assert_eq!(s.gap("第一条　本文を定める。"), None);
                assert_eq!(s.gap("第一条第一項中の参照"), None);
            }
        }
    }
    #[test]
    fn absent_or_conflicting_original_gaps_never_authorize_insertions() {
        let mut s = Spacing::default();
        s.observe(&words(1., 0., 0., 0., false), &[0, 1], false);
        assert_eq!(s.gap("第一条本文を定める。"), None);
        s.observe(&words(1., 0., 0., 8., false), &[0, 1], false);
        assert_eq!(s.gap("第一条本文を定める。"), None);
        let mut bad = words(1., 0., 0., 8., false);
        bad[1].source_box[0] += 50.;
        bad[1].source_box[2] += 50.;
        let mut s = Spacing::default();
        s.observe(&bad, &[0, 1], false);
        assert_eq!(s.gap("第一条本文を定める。"), None);
        assert_eq!(label("第１２条の３の二本文"), Some("第１２条の３の二"));
        assert_eq!(label("第八条及び第九条"), Some("第八条及び第九条"));
        assert_eq!(
            label("第二十二条から第二十六条まで"),
            Some("第二十二条から第二十六条まで")
        );
        assert_eq!(label("第八条及び第九条の規定"), Some("第八条"));
        assert_eq!(
            label("第二十二条から第二十六条までの規定"),
            Some("第二十二条")
        );
    }
    #[test]
    fn numbered_prose_keeps_each_measured_label_and_definition_gap() {
        for horizontal in [false, true] {
            for (scale, dx, dy) in [(1., 0., 0.), (0.7, 42., 73.), (1.8, 93., 23.)] {
                let source = [
                    ("一", 0., 8.),
                    ("定義語", 16., 40.),
                    ("定義の本文。", 48., 96.),
                ]
                .into_iter()
                .enumerate()
                .map(|(id, (text, a, b))| {
                    let rect = if horizontal {
                        [dx + a * scale, dy, dx + b * scale, dy + 8. * scale]
                    } else {
                        [dx, dy + a * scale, dx + 8. * scale, dy + b * scale]
                    };
                    Word {
                        id,
                        x0: rect[0],
                        y0: rect[1],
                        x1: rect[2],
                        y1: rect[3],
                        source_box: rect,
                        raw: text.into(),
                        text: text.into(),
                        status: WordStatus::Used,
                    }
                })
                .collect::<Vec<_>>();
                let mut s = Spacing::default();
                s.observe(&source, &[0, 1, 2], true);
                assert_eq!(s.gaps("一定義語定義の本文。", true), vec![(1, 1), (4, 1)]);
                assert!(s.gaps("一定義語定義の本文。", false).is_empty());
                let mut table = Spacing::default();
                table.observe(&source, &[0, 1, 2], false);
                assert!(table.gaps("一定義語定義の本文。", true).is_empty());
                let mut uninterrupted = source[0].clone();
                uninterrupted.text = "一定義語定義の本文。".into();
                uninterrupted.raw = uninterrupted.text.clone();
                s.observe(&[uninterrupted], &[0], true);
                assert!(s.gaps("一定義語定義の本文。", true).is_empty());
            }
        }
    }

    #[test]
    fn one_cell_words_in_a_line_that_shows_its_axis_stand_whole_glyphs_apart() {
        // 「第11部」「追」「補」「⑺」 on one horizontal line, 32 pt apart.
        let word = |id: usize, text: &str, x0: f32, x1: f32| Word {
            id,
            x0,
            y0: 156.,
            x1,
            y1: 164.,
            source_box: [x0, 156., x1, 164.],
            raw: text.into(),
            text: text.into(),
            status: WordStatus::Used,
        };
        let words = vec![word(0, "第11部", 175.3, 199.3), word(1, "追", 231.3, 239.3), word(2, "補", 271.3, 279.3), word(3, "（７）", 311.3, 319.3)];
        let ids = [0, 1, 2, 3];
        assert_eq!(spaced_pair(&words, &ids, &words[1], &words[2]), Some(4));
        assert_eq!(spaced_pair(&words, &ids, &words[2], &words[3]), Some(4));
        // The first pair is measured by its long Word, not here.
        assert_eq!(spaced_pair(&words, &ids, &words[0], &words[1]), None);
        // A long Word of whole cells may belong to the spread word itself.
        let cells = vec![word(0, "（資", 89.5, 105.5), word(1, "産", 113.5, 121.5), word(2, "の", 129.5, 137.5), word(3, "部）", 145.5, 161.5)];
        assert_eq!(spaced_pair(&cells, &ids, &cells[1], &cells[2]), None);
        // Letters spread to fill a width stand no whole glyphs apart, and
        // one-cell Words alone show no axis.
        let spread = vec![word(0, "第11部", 175.3, 199.3), word(1, "追", 231.3, 239.3), word(2, "補", 260., 268.)];
        assert_eq!(spaced_pair(&spread, &[0, 1, 2], &spread[1], &spread[2]), None);
        assert_eq!(spaced_pair(&words[1..], &[1, 2, 3], &words[1], &words[2]), None);
    }

    #[test]
    fn a_rule_beside_a_line_runs_across_a_blank_or_stops_at_it() {
        // 「品」 and 「名」 on a horizontal line with rule glyphs set one line
        // off, repeated from under the first to under the second.
        let (fa, fb) = ([115.3, 181.4, 123.3, 189.6], [227.3, 181.4, 235.3, 189.6]);
        let run = |from: f64, to: f64| {
            let n = ((to - from - 8.) / 7.5).ceil() as usize;
            (0..=n).map(|i| (from + (to - from - 8.) * i as f64 / n as f64, '\u{E005}')).map(|(x, c)| ([x, 187.1, x + 8., 195.3], c)).collect::<Vec<_>>()
        };
        assert_eq!(ruled(&[], &run(115.3, 235.3), fa, fb), Some(true));
        // Two rules, one under each Word.
        let apart = [run(100., 123.3), run(227.3, 260.)].concat();
        assert_eq!(ruled(&[], &apart, fa, fb), Some(false));
        // No rule under the second Word, a rule of the line before (above
        // the line), one glyph of the next line, or a rule ending inside
        // the blank: not shown.
        assert_eq!(ruled(&[], &run(100., 123.3), fa, fb), None);
        let above = run(115.3, 235.3).into_iter().map(|(b, c)| ([b[0], b[1] - 12.7, b[2], b[3] - 12.7], c)).collect::<Vec<_>>();
        assert_eq!(ruled(&[], &above, fa, fb), None);
        assert_eq!(ruled(&[], &[([115.3, 194., 123.3, 202.2], '\u{E7B8}'), ([227.3, 194., 235.3, 202.2], '\u{E7B8}')], fa, fb), None);
        assert_eq!(ruled(&[], &[run(100., 150.), run(227.3, 260.)].concat(), fa, fb), None);
        // A stroke drawn under the line, and one drawn beside a vertical
        // line at its left; the rule at its right is the next line's.
        assert_eq!(ruled(&[[110., 190.2, 240., 190.6]], &[], fa, fb), Some(true));
        assert_eq!(ruled(&[[110., 190.2, 123.3, 190.6], [227.3, 190.2, 240., 190.6]], &[], fa, fb), Some(false));
        let (va, vb) = ([100., 50., 108., 90.], [100., 122., 108., 160.]);
        assert_eq!(ruled(&[[99.5, 40., 99.9, 170.]], &[], va, vb), Some(true));
        assert_eq!(ruled(&[[99.5, 40., 99.9, 90.], [99.5, 122., 99.9, 170.]], &[], va, vb), Some(false));
        assert_eq!(ruled(&[[108.8, 40., 109.2, 170.]], &[], va, vb), None);
    }

    #[test]
    fn a_rule_set_with_glyphs_stands_at_the_right_of_a_vertical_line() {
        // case-03 p2: 「…十人未満の場合」 ends at 571.1 and 「十人」 starts at
        // 579.1 in a vertical line from 46.0 to 54.0. The rule is set with
        // 8pt glyphs 5.5 right of the line, stepping 7.4.
        let (fa, fb) = ([46.0, 459.1, 54.0, 571.1], [46.0, 579.1, 54.0, 595.1]);
        let run = |from: f64, to: f64, x: f64| {
            let n = ((to - from - 8.) / 7.5).ceil() as usize;
            (0..=n).map(|i| from + (to - from - 8.) * i as f64 / n.max(1) as f64).map(|y| ([x, y, x + 8., y + 8.], '娣')).collect::<Vec<_>>()
        };
        // It ends with the first Word (571.3) and starts again at the
        // second (579.2); or runs on across the blank.
        let stops = [run(459.2, 571.3, 51.5), run(579.2, 595.3, 51.5)].concat();
        assert_eq!(ruled_at(&[], &stops, fa, fb, true), Some(false));
        assert_eq!(ruled_at(&[], &run(459.2, 595.3, 51.5), fa, fb, true), Some(true));
        // The rule of the next line, one line to the left, and the rule of
        // the line before, one line to the right, are not this line's.
        assert_eq!(ruled_at(&[], &run(459.2, 595.3, 39.25), fa, fb, true), None);
        assert_eq!(ruled_at(&[], &run(459.2, 595.3, 63.5), fa, fb, true), None);
        // Under a line of horizontal type on a turned page the same glyphs
        // would be the rule of the line before.
        assert_eq!(ruled(&[], &stops, fa, fb), None);
    }

    #[test]
    fn letters_spread_whole_characters_apart_beside_long_words_of_whole_cells_are_measured() {
        let word = |id: usize, text: &str, raw: &str, x0: f32, x1: f32, y0: f32| Word {
            id,
            x0,
            y0,
            x1,
            y1: y0 + 8.,
            source_box: [x0, y0, x1, y0 + 8.],
            raw: raw.into(),
            text: text.into(),
            status: WordStatus::Used,
        };
        let plain = |id: usize, text: &str, x0: f32, x1: f32| word(id, text, text, x0, x1, 156.);
        let ids = [0, 1, 2, 3];
        // case-17 p2 「（資　産　の　部）」: brackets tight, 16pt from one
        // letter to the next in 8pt type.
        let cells = vec![plain(0, "（資", 89.5, 105.5), plain(1, "産", 113.5, 121.5), plain(2, "の", 129.5, 137.5), plain(3, "部）", 145.5, 161.5)];
        assert_eq!(lettered_pair(&cells, &ids, &cells[1], &cells[2]), Some(1));
        // 「（純　資　産　の　部）」 half a character apart: spread to fill a
        // width, no whole glyphs.
        let half = vec![plain(0, "（純", 89.5, 105.5), plain(1, "資", 109.5, 117.5), plain(2, "産", 121.5, 129.5), plain(3, "の部）", 133.5, 157.5)];
        assert_eq!(lettered_pair(&half, &ids, &half[1], &half[2]), None);
        // One-cell Words alone show no axis; a sign set alone is no letter.
        assert_eq!(lettered_pair(&cells[1..3], &[1, 2], &cells[1], &cells[2]), None);
        let signed = vec![plain(0, "郵便番号", 89.5, 121.5), plain(1, "（", 145.5, 153.5), word(2, "－", "\u{E61C}", 161.5, 169.5, 156.), plain(3, "）", 177.5, 185.5)];
        assert_eq!(lettered_pair(&signed, &ids, &signed[1], &signed[2]), None);
        assert_eq!(lettered_pair(&signed, &ids, &signed[2], &signed[3]), None);
        // Words of a second row in the line: the line is not one line of
        // centres, and no tall bracket stacks the rows.
        let rows = vec![plain(0, "科目の名称", 89.5, 129.5), plain(1, "年", 145.5, 153.5), plain(2, "月", 169.5, 177.5), word(3, "日まで", "日まで", 145.5, 169.5, 164.)];
        assert_eq!(lettered_pair(&rows, &ids, &rows[1], &rows[2]), None);
    }

    #[test]
    fn two_rows_stacked_inside_a_tall_bracket_are_measured_row_by_row_and_kept_apart() {
        // case-17 p3: 「第　　　期（　　　　年　　月　　日から」 over
        // 「年　　月　　日まで）」 before 「損益計算書」: the title's own row
        // at 298.4, the two rows 4pt above and below it, read one after the
        // other. 「（」 is the upper half of the tall bracket (U+EAED).
        let word = |id: usize, text: &str, raw: &str, x0: f32, x1: f32, y0: f32| Word {
            id,
            x0,
            y0,
            x1,
            y1: y0 + 8.,
            source_box: [x0, y0, x1, y0 + 8.],
            raw: raw.into(),
            text: text.into(),
            status: WordStatus::Used,
        };
        let title = |open: &str| {
            vec![
                word(0, "第", "第", 509., 517., 298.4),
                word(1, "期", "期", 541., 549., 298.4),
                word(2, "（", open, 549., 557., 294.4),
                word(3, "年", "年", 589., 597., 294.4),
                word(4, "月", "月", 613., 621., 294.4),
                word(5, "日から", "日から", 637., 669., 294.4),
                word(6, "年", "年", 589., 597., 302.4),
                word(7, "月", "月", 613., 621., 302.4),
                word(8, "日まで）", "日まで）", 637., 669., 302.4),
                word(9, "損益計算書", "損益計算書", 669., 709., 298.4),
            ]
        };
        let ids = (0..10).collect::<Vec<_>>();
        let w = title("\u{EAED}");
        assert_eq!(stacked(&w, &ids).map(|s| s.0), Some(0));
        // 「第」 and 「期」 stand on the title's own row; the bracket and
        // 「年」 on the first of the stacked rows.
        let stack = stacked(&w, &ids).unwrap();
        assert!(on_own_row(stack, &w[0]) && on_own_row(stack, &w[1]));
        assert!(!on_own_row(stack, &w[2]) && !on_own_row(stack, &w[3]));
        // Inside a row: four characters after the bracket, two between
        // 「年」 and 「月」 of either row.
        assert_eq!(lettered_pair(&w, &ids, &w[2], &w[3]), Some(4));
        assert_eq!(lettered_pair(&w, &ids, &w[3], &w[4]), Some(2));
        assert_eq!(lettered_pair(&w, &ids, &w[6], &w[7]), Some(2));
        // The second row starts after 「日から」, under the first 「年」.
        assert_eq!(lane_break(&w, &ids, &w[5], &w[6]), Some(Some(3)));
        assert_eq!(lane_break(&w, &ids, &w[4], &w[5]), None);
        assert_eq!(lane_break(&w, &ids, &w[8], &w[9]), None);
        // Without the tall bracket the rows are not known to be stacked (a
        // label wrapped onto two rows beside a Word set between them).
        let plain = title("（");
        assert_eq!(stacked(&plain, &ids), None);
        assert_eq!(lettered_pair(&plain, &ids, &plain[3], &plain[4]), None);
        assert_eq!(lane_break(&plain, &ids, &plain[5], &plain[6]), None);
    }
}

/// The original rectangle of a Word in the glyph frame. Poppler reports a
/// vertical (WMode 1) Word half an em right and one em above its glyphs; the
/// parser's display box undoes exactly that offset (`vertical.rs`). A
/// horizontal run set inside a vertical line (縦中横「14」) has no such offset,
/// so a pair mixing the two frames is compared only after this exact,
/// documented correction. Any other display box keeps the source rectangle.
fn glyph_frame(w: &Word) -> [f32; 4] {
    let s = w.source_box;
    let em = s[2] - s[0];
    let legacy = [s[0] - em / 2., s[1] + em, s[2] - em / 2., s[3] + em];
    if [w.x0, w.y0, w.x1, w.y1] == legacy {
        legacy
    } else {
        s
    }
}

/// Gap between two Words the parser placed in one line. One-letter Words are
/// square, so the line, not the glyph shape, gives the axis: the pair must
/// share a cross-axis center and follow each other along the other axis.
fn line_gap(a: &Word, b: &Word) -> Option<usize> {
    let [ax, ay, ar, ab] = glyph_frame(a);
    let [bx, by, br, bb] = glyph_frame(b);
    if ![ax, ay, ar, ab, bx, by, br, bb].iter().all(|v| v.is_finite()) || ar <= ax || ab <= ay || br <= bx || bb <= by {
        return None;
    }
    let em = (ar - ax).max(ab - ay).min((br - bx).max(bb - by));
    let vertical = ((ax + ar) - (bx + br)).abs() / 2. <= em * 0.3;
    let horizontal = ((ay + ab) - (by + bb)).abs() / 2. <= em * 0.3;
    let gap = match (vertical, horizontal) {
        (true, false) => by - ab,
        (false, true) => bx - ar,
        _ => return None,
    };
    if em <= 0. || gap < 0. || gap > em * 4.5 {
        return None;
    }
    Some(if gap < em * 0.5 { 0 } else { (gap / em).round().clamp(1., 4.) as usize })
}

/// The blank between two Words of one parser line that `measured` leaves
/// open: wider than its 4.5 em (the alignment gap before a contents page
/// number or between the fields of an unruled list, four characters at most
/// by D3a), or beside a half-width digit too narrow to show the line's axis
/// (「6」 of 「6,941.00」). The line, not the shapes, gives the axis: the two
/// Words share a centre across exactly one axis, follow each other along it,
/// and neither is set across it (a Word along the axis is at least four
/// tenths of its type size long). The gap counts in their common type size.
/// Two square Words show no line (letters spread one per Word); they are
/// left to `one_glyph_gaps`.
fn aligned(a: &Word, b: &Word) -> Option<usize> {
    if square(a) && square(b) {
        return None;
    }
    let (fa, fb) = (glyph_frame(a), glyph_frame(b));
    if !fa.iter().chain(&fb).all(|v| v.is_finite()) || (0..2).any(|i| fa[i + 2] <= fa[i] || fb[i + 2] <= fb[i]) {
        return None;
    }
    let size = |f: &[f32; 4], i: usize| f[i + 2] - f[i];
    let centre = |f: &[f32; 4], i: usize| (f[i] + f[i + 2]) / 2.;
    let on_line = |axis: usize| {
        let cross = 1 - axis;
        let em = size(&fa, cross).min(size(&fb, cross));
        (centre(&fa, cross) - centre(&fb, cross)).abs() <= 0.3 * em
            && size(&fa, axis) >= 0.4 * size(&fa, cross)
            && size(&fb, axis) >= 0.4 * size(&fb, cross)
    };
    let axis = match (on_line(0), on_line(1)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return None,
    };
    let em = size(&fa, 1 - axis).min(size(&fb, 1 - axis));
    let gap = fb[axis] - fa[axis + 2];
    (em > 0. && gap >= 0.).then(|| if gap < em * 0.5 { 0 } else { (gap / em).round().clamp(1., 4.) as usize })
}

/// Whether the page holds anything in the space between two Words that
/// follow each other on a line, given the boxes `fa` and `fb` of the Words'
/// own glyphs in the frame of the page's paint and glyphs
/// (`kanpo_pdf::bbox::display_boxes`; the display box of a Word can stand a
/// glyph off them). Paint counts anywhere between the two boxes (a cell rule
/// drawn against a Word's end, a dash drawn inside a form's blank), a source
/// glyph a quarter em inside them (a glyph the parser dropped or could not
/// read: a set 「—」, a unit sign, a brace). Paint is sought in the middle
/// half of the line and a glyph where its box covers the line's centre, so
/// a line along the text (an underline or a cell edge beside it, drawn or
/// set with rule glyphs one line off) and the next line's glyphs do not
/// count. A fill laid under both Words (the page's ground, a shaded cell)
/// is not in between.
fn filled(paint: &[[f64; 4]], glyphs: &[[f64; 4]], fa: [f64; 4], fb: [f64; 4]) -> bool {
    let axis = if fb[1] >= fa[3] { 1 } else { 0 };
    let cross = 1 - axis;
    let inset = (0..2).flat_map(|i| [fa[i + 2] - fa[i], fb[i + 2] - fb[i]]).fold(f64::INFINITY, f64::min) / 4.;
    let (start, end) = (fa[axis + 2], fb[axis]);
    let (lo, hi) = (fa[cross].max(fb[cross]), fa[cross + 2].min(fb[cross + 2]));
    let (lo, hi) = (lo + (hi - lo) / 4., hi - (hi - lo) / 4.);
    let centre = (lo + hi) / 2.;
    let between = |m: &[f64; 4], inset: f64| m[axis] < end - inset && m[axis + 2] > start + inset;
    let under = |m: &[f64; 4], f: &[f64; 4]| m[0] <= f[0] && m[1] <= f[1] && m[2] >= f[2] && m[3] >= f[3];
    paint.iter().any(|m| between(m, 0.) && m[cross] < hi && m[cross + 2] > lo && !(under(m, &fa) && under(m, &fb)))
        || glyphs.iter().any(|m| between(m, inset) && m[cross] < centre && m[cross + 2] > centre)
}

/// A one-cell Word that is one sign among the source's private-use glyphs
/// (a 「—」 set alone, a unit 「㎥」), not a letter.
fn sign(w: &Word) -> bool {
    let mut raw = w.raw.chars();
    square(w) && matches!((raw.next(), raw.next()), (Some(c), None) if ('\u{E000}'..='\u{F8FF}').contains(&c)) && compact(&w.text).chars().count() == 1
}

/// A one-cell Word (「（２）」 set as one glyph): its shape shows no writing
/// axis, so a pair of them is measured along the line the parser built.
fn square(w: &Word) -> bool {
    let [x0, y0, x1, y1] = glyph_frame(w);
    let (w, h) = (x1 - x0, y1 - y0);
    w > 0. && h > 0. && (w / h - 1.).abs() <= 0.1
}

pub(crate) fn measured(a: &Word, b: &Word) -> Option<usize> {
    let [ax, ay, ar, ab] = glyph_frame(a);
    let [bx, by, br, bb] = glyph_frame(b);
    if !a
        .source_box
        .iter()
        .chain(&b.source_box)
        .all(|v| v.is_finite())
        || ar <= ax
        || ab <= ay
        || br <= bx
        || bb <= by
    {
        return None;
    }
    let (aw, ah, bw, bh) = (ar - ax, ab - ay, br - bx, bb - by);
    let (em, gap) = if ah >= aw * 0.5 && bh >= bw * 0.5
        && (ah > aw * 1.5 || bh > bw * 1.5)
        && ((ax + ar - bx - br) / 2.).abs() <= aw.min(bw) * 0.3
    {
        (bw, by - ab)
    } else if aw >= ah * 0.5 && bw >= bh * 0.5
        && (aw > ah * 1.5 || bw > bh * 1.5)
        && ((ay + ab - by - bb) / 2.).abs() <= ah.min(bh) * 0.3
    {
        (bh, bx - ar)
    } else {
        return None;
    };
    if em <= 0. || gap < 0. || gap > em * 4.5 {
        return None;
    }
    Some(if gap < em * 0.5 {
        0
    } else {
        (gap / em).round().clamp(1., 4.) as usize
    })
}

/// A blank printed between two Words of one original line: `spaces` U+3000
/// before the scalar at `position` of the field, which must still sit between
/// `before` and `after` where it is written.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineGap {
    pub field: kanpo_parser::media::Field,
    pub position: usize,
    pub spaces: usize,
    pub before: char,
    pub after: char,
    /// Whether a rule set beside the line (an underline, a 傍線) runs on
    /// across the blank ([`ruled`]); `None` where the page does not show it.
    pub ruled: Option<bool>,
    /// The column this blank opens, where it lines up with the same column
    /// of the lines around it (D25): written as a tab to that column's stop.
    pub tab: Option<crate::tabs::Tab>,
}

/// Whether a rule set beside a line runs on across the space between two
/// Words that follow each other on it, given the boxes `fa` and `fb` of the
/// Words' own glyphs (as [`filled`] takes them), what the page paints, and
/// the glyphs that may set a rule (`glyphs`: those of one private-use
/// character, or of a glyph the underline analysis bound to a character as
/// a piece of its rule), each with its character. A rule beside the line
/// stands under a horizontal line or at the left of a vertical one (a line
/// of horizontal type on a page turned a quarter, its baseline at its
/// left): a stroke thinner than a quarter of the line, at most four tenths
/// of it outside the line or in its outer quarter, or a run of one such
/// glyph repeated without a break, centred there or up to one line further
/// out (官報 sets an underline with rule glyphs one line off). `Some(true)` when the rule
/// beside the end of the first Word reaches the start of the second;
/// `Some(false)` when it stops at the first Word's end and another starts at
/// the second; `None` when either Word has no rule beside it, or the rule
/// stops elsewhere.
fn ruled(paint: &[[f64; 4]], glyphs: &[([f64; 4], char)], fa: [f64; 4], fb: [f64; 4]) -> Option<bool> {
    ruled_at(paint, glyphs, fa, fb, false)
}

/// [`ruled`], with the side of a vertical line its rule stands at: the left
/// (a line of horizontal type on a turned page), or with `right` the right,
/// where vertical writing sets its 傍線 (case-03 p2: rule glyphs of the
/// vertical font, their boxes centred 0.19 of the line right of it; the
/// rule at the left of the line is the next line's).
fn ruled_at(paint: &[[f64; 4]], glyphs: &[([f64; 4], char)], fa: [f64; 4], fb: [f64; 4], right: bool) -> Option<bool> {
    let axis = if fb[1] >= fa[3] { 1 } else { 0 };
    let cross = 1 - axis;
    let (start, end) = (fa[axis + 2], fb[axis]);
    let (lo, hi) = (fa[cross].min(fb[cross]), fa[cross + 2].max(fb[cross + 2]));
    let em = hi - lo;
    if em.partial_cmp(&0.) != Some(std::cmp::Ordering::Greater) || end < start {
        return None;
    }
    let centre = |m: &[f64; 4]| (m[cross] + m[cross + 2]) / 2.;
    // Under a horizontal line and at the left of a vertical one: a rule
    // on the other side belongs to the line before.
    let beside = |c: f64, reach: f64| if axis == 0 || right { c >= hi - em / 4. && c <= hi + reach } else { c <= lo + em / 4. && c >= lo - reach };
    // Pieces of rules beside the line: (place across the line in tenths of
    // the line, the repeated glyph or none for a stroke, start, end).
    let mut pieces = paint
        .iter()
        .filter(|m| m[cross + 2] - m[cross] <= em / 4. && m[axis + 2] - m[axis] > em / 4. && beside(centre(m), 0.4 * em))
        .map(|m| (((centre(m) - lo) / em * 10.).round() as i64, None, m[axis], m[axis + 2]))
        .chain(
            glyphs
                .iter()
                .filter(|(m, _)| beside(centre(m), em) && m[axis + 2] > m[axis])
                .map(|(m, c)| (((centre(m) - lo) / em * 10.).round() as i64, Some(*c), m[axis], m[axis + 2])),
        )
        .collect::<Vec<_>>();
    pieces.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2)));
    let mut rules: Vec<(i64, Option<char>, f64, f64, usize)> = vec![];
    for (place, glyph, s, e) in pieces {
        match rules.last_mut().filter(|r| (r.0, r.1) == (place, glyph) && s <= r.3 + 0.1 * em) {
            Some(r) => {
                r.3 = r.3.max(e);
                r.4 += 1;
            }
            None => rules.push((place, glyph, s, e, 1)),
        }
    }
    // One glyph alone is a character of the next line, not a rule.
    rules.retain(|r| r.1.is_none() || r.4 >= 2);
    let q = em / 4.;
    let mut under_first = rules.iter().filter(|r| r.2 <= start - q && r.3 >= start - 0.1 * em);
    let mut under_second = rules.iter().filter(|r| r.2 <= end + 0.1 * em && r.3 >= end + q);
    let (Some(first), None, Some(second), None) = (under_first.next(), under_first.next(), under_second.next(), under_second.next()) else {
        return None;
    };
    if first.3 >= end + q {
        Some(true)
    } else if first.3 <= start + 0.1 * em && second.2 >= end - 0.1 * em {
        Some(false)
    } else {
        None
    }
}

/// The blanks inside original lines, at any place in the line. Each is bound
/// by the source line/cell stream (`ruby::offsets`), never by spelling: the two
/// Words must be consecutive in their line and in the field stream, and their
/// rectangles must share a writing axis (`measured`). The returned streams are
/// the complete fields those positions index.
pub(crate) fn line_gaps(
    analysis: &Analysis,
    paint: &[Option<Vec<[f64; 4]>>],
    sources: &[kanpo_pdf::Page],
    rule_glyphs: &[std::collections::BTreeSet<(usize, u32)>],
    documents: &[kanpo_parser::media::Document],
) -> ([String; 3], Vec<LineGap>) {
    let (streams, offsets) = kanpo_parser::media::ruby::offsets(analysis);
    // The Word paragraphs of each field: only a line written as a paragraph
    // of its own can take tab stops (`crate::tabs`).
    use kanpo_parser::media::Field;
    let paragraphs = [Field::Paragraph, Field::After, Field::Before]
        .map(|f| crate::indents::paragraphs(documents, f).into_iter().collect::<std::collections::BTreeSet<_>>());
    let own = |field: Field, head: usize, len: usize| {
        let i = match field {
            Field::Paragraph => 0,
            Field::After => 1,
            Field::Before => 2,
        };
        paragraphs[i].contains(&(head, len))
    };
    let mut out = Vec::new();
    for (pi, page) in analysis.pages.iter().enumerate() {
        // What the page paints, every glyph it sets that is not a space, and
        // the box of each Word's own glyphs among them. An alignment gap is
        // written only where all are known and nothing is in it.
        let ink = paint.get(pi).and_then(|p| p.as_deref()).zip(sources.get(pi)).map(|(paint, source)| {
            let set = |g: &&kanpo_pdf::Glyph| !g.invisible && !(!g.text.is_empty() && g.text.chars().all(char::is_whitespace));
            let glyphs = source.glyphs.iter().filter(set).map(|g| g.bbox).collect::<Vec<_>>();
            let boxes = page.words.iter().map(|w| w.source_box.map(f64::from)).collect::<Vec<_>>();
            // The glyphs that may set a rule beside a line ([`ruled`]), each
            // with its one character: a private-use character, or a glyph
            // the underline analysis bound to a character as a piece of its
            // rule (官報 also sets the rule with a glyph that carries the
            // text of an ordinary character).
            let certified = rule_glyphs.get(pi);
            let signs = source
                .glyphs
                .iter()
                .filter(set)
                .filter_map(|g| {
                    let mut text = g.text.chars();
                    let c = text.next().filter(|_| text.next().is_none())?;
                    (('\u{E000}'..='\u{F8FF}').contains(&c) || certified.is_some_and(|r| r.contains(&(g.font, g.cid)))).then_some((g.vertical, (g.bbox, c)))
                });
            // Rule glyphs of a vertical font set a 傍線 at the right of a
            // vertical line; any other rule stands under its line.
            let (upright, signs): (Vec<_>, Vec<_>) = signs.partition(|(vertical, _)| *vertical);
            let side = |s: Vec<(bool, ([f64; 4], char))>| s.into_iter().map(|(_, g)| g).collect::<Vec<_>>();
            (paint, glyphs, kanpo_pdf::bbox::display_boxes(source, &boxes), side(signs), side(upright))
        });
        let empty = |a: &Word, b: &Word| {
            ink.as_ref().is_some_and(|(paint, glyphs, boxes, _, _)| {
                let own = |w: &Word| boxes.get(w.id).copied().flatten();
                own(a).zip(own(b)).is_some_and(|(fa, fb)| !filled(paint, glyphs, fa, fb))
            })
        };
        let rule = |a: &Word, b: &Word| {
            let (paint, _, boxes, signs, upright) = ink.as_ref()?;
            let own = |w: &Word| boxes.get(w.id).copied().flatten();
            let (fa, fb) = (own(a)?, own(b)?);
            ruled(paint, signs, fa, fb).or_else(|| ruled_at(&[], upright, fa, fb, true))
        };
        let runs = |ids: &[usize], out: &mut Vec<LineGap>| {
            // Each blank found, and whether its space is known to be empty.
            let mut found = Vec::new();
            // Whether the line's blanks are kept only because an alignment
            // gap is now known (a blank of unknown width used to drop them
            // all): its other blanks are then held to the same emptiness
            // (a name's 外字, painted or set but lost to the text, stands
            // between its neighbours).
            let mut rescued = false;
            let spread = one_glyph_gaps(&page.words, ids);
            let stack = stacked(&page.words, ids);
            for (k, pair) in ids.windows(2).enumerate() {
                let (Some(a), Some(b)) = (page.words.get(pair[0]), page.words.get(pair[1])) else {
                    continue;
                };
                let (Some(&(field, start)), Some(&(next_field, next))) =
                    (offsets.get(&(pi, a.id)), offsets.get(&(pi, b.id)))
                else {
                    continue;
                };
                let own = compact(&a.text);
                let (Some(before), Some(after)) = (own.chars().last(), compact(&b.text).chars().next()) else {
                    continue;
                };
                if a.id != pair[0]
                    || b.id != pair[1]
                    || a.status != WordStatus::Used
                    || b.status != WordStatus::Used
                    || field != next_field
                    || start + own.chars().count() != next
                {
                    continue;
                }
                // As for labels (`Spacing::observe`), only a line's first
                // two Words may both be one square cell (「注　九kHz…」),
                // measured along the line the parser built, and only when
                // more follows: two letters alone (a table heading 「合　計」
                // spread across its cell) are not a label and its text.
                // A line set one glyph per Word on whole glyph steps is
                // measured by its glyphs (`one_glyph_gaps`).
                // Two Words of the title's own row beside the stacked rows
                // (「第」「期」 before the bracket) stay as the parser wrote
                // them: their blank is not told apart from a spread word.
                if stack.is_some_and(|s| on_own_row(s, a) && on_own_row(s, b)) {
                    continue;
                }
                // The second of two rows stacked in the line starts here:
                // the two are kept apart by the blank the first row sets
                // before the Word `b` stands under, or by one.
                if let Some(above) = lane_break(&page.words, ids, a, b) {
                    let lead = above
                        .and_then(|id| offsets.get(&(pi, id)))
                        .and_then(|&(f, p)| found.iter().find(|(g, _, _): &&(LineGap, bool, (usize, bool))| g.field == f && g.position == p))
                        .map_or(1, |(g, _, _)| g.spaces.max(1));
                    found.push((LineGap { field, position: next, spaces: lead, before, after, ruled: None, tab: None }, true, (k, false)));
                    continue;
                }
                let width = |n: usize| if n == 0 { 0 } else { blank_width(&page.words, ids, a, b) };
                // Whether the blank parts two fields of the line (measured
                // between Words that show the line's axis), not a label of
                // one square cell or letters of a word spread apart: only
                // such a blank may open a column.
                let mut column = false;
                let spaces = match &spread {
                    Some(gaps) => Some(gaps[k]),
                    None => measured(a, b)
                        .inspect(|_| column = true)
                        .or_else(|| {
                            (k == 0 && ids.len() > 2 && square(a) && square(b)).then(|| line_gap(a, b)).flatten()
                        })
                        .map(width)
                        // Two one-cell Words of a line whose axis another
                        // Word shows, where the page is empty between them.
                        // The line's blanks used to be dropped with this
                        // one: its other blanks are held to the same
                        // emptiness (a rule between a label and its amount).
                        .or_else(|| {
                            let n = spaced_pair(&page.words, ids, a, b).filter(|&n| n == 0 || empty(a, b))?;
                            rescued |= n > 0;
                            Some(n)
                        })
                        // The same between two letters of a word spread
                        // one character apart, the line's long Words being
                        // parts of it (D21).
                        .or_else(|| {
                            let n = lettered_pair(&page.words, ids, a, b).filter(|&n| n == 0 || empty(a, b))?;
                            rescued |= n > 0;
                            Some(n)
                        })
                        // An alignment gap `measured` leaves open, empty on
                        // the page: no Word, paint or source glyph in it
                        // (unknown ink leaves it open too). Its Words may be set
                        // across the line (「(855)」 upright in a vertical
                        // line), which the line's pitch does not measure,
                        // so the gap is no wider than either count.
                        .or_else(|| {
                            let n = aligned(a, b).filter(|_| !occupied(&page.words, a, b) && empty(a, b))?;
                            rescued |= line_gap(a, b).is_some_and(|n| n > 0);
                            column = true;
                            Some(n.min(width(n)))
                        }),
                };
                match spaces {
                    Some(0) => {}
                    // A blank must be empty on the page: a Word set inside
                    // it (an inline framed pair, a sideways run) is content
                    // the stream carries elsewhere, not a printed space.
                    Some(spaces) if !occupied(&page.words, a, b) => {
                        found.push((LineGap { field, position: next, spaces, before, after, ruled: rule(a, b), tab: None }, empty(a, b), (k, column)))
                    }
                    Some(_) => return None,
                    // Letters spread to fill a width (「（純　資　産　の　部）」
                    // half a character apart) or two square Words with no
                    // measurable axis: the line's blanks are not all known.
                    // Keep none.
                    // A sign set alone (`sign`) is no letter of such a word:
                    // the blank beside it stays as the parser wrote it and
                    // the line keeps its other blanks.
                    None if line_gap(a, b).is_some_and(|n| n > 0) && !sign(a) && !sign(b) => return None,
                    None => {}
                }
            }
            // The blanks kept: the pair of Words each stands between, the
            // gap written for it, its whole characters, and whether it parts
            // two fields.
            let mut blanks = vec![];
            for (gap, _, (k, column)) in found.into_iter().filter(|&(_, empty, _)| empty || !rescued) {
                blanks.push((k, out.len(), gap.spaces, column && spread.is_none() && stack.is_none()));
                out.push(gap);
            }
            tab_line(&page.words, ids, blanks, |id| offsets.get(&(pi, id)).copied(), &own)
        };
        for region in &page.regions {
            // The region's lines in reading order. A cell of a ruled table
            // is a column already, and the table parts the lines around it;
            // a line whose place along its axis is not known (no two glyphs
            // on one line) is left out.
            let mut lines = vec![];
            for line in &region.lines {
                match &line.table {
                    Some(table) => {
                        table.cells.iter().for_each(|c| {
                            runs(&c.words, &mut out);
                        });
                        lines.push(crate::tabs::Line::barrier());
                    }
                    None => lines.extend(runs(&line.words, &mut out)),
                }
            }
            for (gap, tab) in crate::tabs::assign(&lines) {
                out[gap].tab = Some(tab);
            }
        }
        for region in &page.regions {
            out.extend(line_end_blanks(&page.words, &region.lines, |id| offsets.get(&(pi, id)).copied()));
        }
    }
    (streams, out)
}

/// A printed line along one axis for [`crate::tabs`]: its Words and the
/// blanks kept between them (`blanks`: the pair of Words each stands
/// between, the gap written for it, its whole characters, and whether it
/// parts two fields), with the line's own field position and length
/// (`offset`), and whether it is a Word paragraph of its own (`own`).
fn tab_line(
    words: &[Word],
    ids: &[usize],
    blanks: Vec<(usize, usize, usize, bool)>,
    offset: impl Fn(usize) -> Option<(kanpo_parser::media::Field, usize)>,
    own: impl Fn(kanpo_parser::media::Field, usize, usize) -> bool,
) -> Option<crate::tabs::Line> {
    let (axis, _, _, em) = line_extent(words, ids)?;
    let (field, head) = offset(*ids.first()?)?;
    let line = ids.iter().map(|&id| words.get(id)).collect::<Option<Vec<_>>>()?;
    let len = line.iter().map(|w| compact(&w.text).chars().count()).sum();
    Some(crate::tabs::Line {
        axis,
        em,
        words: line
            .iter()
            .map(|w| {
                let f = glyph_frame(w);
                let text = compact(&w.text);
                let narrow = text.chars().filter(char::is_ascii).count();
                (f[axis], f[axis + 2], matches!(text.as_str(), "." | "．"), [narrow, text.chars().count() - narrow])
            })
            .collect(),
        blanks,
        head,
        len,
        own: own(field, head, len),
    })
}

/// A line's extent along its writing axis: `(axis, start, end, em)`, with
/// `axis` 1 for a vertical line. Only a line of two glyphs or more shows its
/// axis.
fn line_extent(words: &[Word], ids: &[usize]) -> Option<(usize, f32, f32, f32)> {
    let frames = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used).map(glyph_frame))
        .collect::<Option<Vec<_>>>()?;
    let [x0, y0, x1, y1] = frames
        .iter()
        .copied()
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return None;
    }
    let axis = if y1 - y0 > 1.5 * (x1 - x0) {
        1
    } else if x1 - x0 > 1.5 * (y1 - y0) {
        0
    } else {
        return None;
    };
    let cross = 1 - axis;
    let em = frames.iter().map(|f| f[cross + 2] - f[cross]).fold(f32::INFINITY, f32::min);
    // One printed line: every Word centred on the same line across the axis
    // (a line the parser joined from Words of several printed lines is not).
    let center = |f: &[f32; 4]| (f[cross] + f[cross + 2]) / 2.;
    if frames.iter().any(|f| (center(f) - center(&frames[0])).abs() > 0.3 * em) {
        return None;
    }
    let b = [x0, y0, x1, y1];
    (em > 0.).then_some((axis, b[axis], b[axis + 2], em))
}

/// A blank set at the end of an original line, before the sentence goes on
/// at the head of the next line (「三　…一般課程　」 then 「次に掲げる事項」):
/// the line belongs to a labelled item (its first line's first Word is set
/// apart by a measured blank), it stops exactly one em short of the column
/// end, which two other nearby lines of its region reach, and the next line
/// follows it in the field stream at the hanging indent, one em in from the
/// label, and does not end level with it. The line is the item's first line,
/// or a later one (「…六月に満たない場合　」 then 「次に掲げる日…」) when it
/// and every line back to the first stand at that hanging indent. One empty em is what a blank
/// leaves; a line wrapped inside a sentence runs to the column end
/// (punctuation hangs past it). Lines of a block set to a narrower measure
/// (an address over a company name, signers set toward the foot) or the next
/// entry of a list set level with the label are not continuations.
/// Only vertical lines: the vertical body sets every glyph on the em grid,
/// while horizontal pages (forms and statements set as submitted) wrap
/// inside words one em short of the measure (「…区分に応」「じ当該…」).
/// Where Word starts a new paragraph at the next line no blank is written
/// (`place_gaps` needs a character before it on its line). Latin text,
/// digits and a line head that may not begin a line (「」」「、」) are left
/// alone: their wraps leave room for other reasons.
fn line_end_blanks(
    words: &[Word],
    lines: &[kanpo_parser::trace::Line],
    offset: impl Fn(usize) -> Option<(kanpo_parser::media::Field, usize)>,
) -> Vec<LineGap> {
    const NO_HEAD: &str = "、。，．,.」』）)〕］】〉》・：；ー々ゝゞぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ";
    let used = |id: usize| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used && !compact(&w.text).is_empty());
    let extents = lines
        .iter()
        .map(|l| l.table.is_none().then(|| line_extent(words, &l.words)).flatten())
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    for k in 0..lines.len().saturating_sub(1) {
        let (Some((axis, start, end, em)), Some((next_axis, next_start, next_end, next_em))) = (extents[k], extents[k + 1]) else {
            continue;
        };
        // The next line ending level with this one shares its measure (a
        // signer's block set toward the foot), so the room is no blank.
        if axis != 1
            || next_axis != 1
            || em.max(next_em) > 1.2 * em.min(next_em)
            || (next_end - end).abs() <= 0.25 * em
        {
            continue;
        }
        let labelled = |j: usize| {
            let mut heads = lines[j].words.iter().filter_map(|&id| used(id));
            heads.next().zip(heads.next()).is_some_and(|(label, text)| {
                measured(label, text)
                    .or_else(|| (square(label) && square(text)).then(|| line_gap(label, text)).flatten())
                    .is_some_and(|n| n > 0)
            })
        };
        let level = |a: f32, b: f32, steps: f32| ((b - a) / em - steps).abs() <= 0.25;
        // The first line of the item, with the next line at the hanging
        // indent; or a later line at that indent, the next line going on at
        // the same indent, every line back to the item's labelled first line
        // (one em out) at it too.
        let item = if level(start, next_start, 1.) {
            labelled(k)
        } else if level(start, next_start, 0.) {
            let mut j = k;
            while j > 0 && extents[j - 1].is_some_and(|(a, s, _, e)| a == axis && e.max(em) <= 1.2 * e.min(em) && level(start, s, 0.)) {
                j -= 1;
            }
            j > 0
                && extents[j - 1].is_some_and(|(a, s, _, e)| a == axis && e.max(em) <= 1.2 * e.min(em) && level(s, start, 1.))
                && labelled(j - 1)
        } else {
            false
        };
        if !item {
            continue;
        }
        let near = (k.saturating_sub(6)..(k + 7).min(lines.len()))
            .filter(|&j| j != k)
            .filter_map(|j| extents[j])
            .filter(|&(a, _, _, e)| a == axis && e.max(em) <= 1.2 * e.min(em))
            .map(|(_, _, e, _)| e)
            .collect::<Vec<_>>();
        // The column end: where most nearby lines end (a line whose closing
        // punctuation hangs past the end reaches further alone).
        let reach = |c: f32| near.iter().filter(|&&e| (c - e).abs() <= 0.25 * em).count();
        let Some(column) = near.iter().copied().max_by(|a, b| reach(*a).cmp(&reach(*b)).then(a.total_cmp(b))) else {
            continue;
        };
        if reach(column) < 2 || near.iter().any(|&e| e > column + 1.5 * em) {
            continue;
        }
        let room = (column - end) / em;
        if (room - 1.).abs() > 0.25 {
            continue;
        }
        let (Some(a), Some(b)) = (
            lines[k].words.iter().rev().find_map(|&id| used(id)),
            lines[k + 1].words.iter().find_map(|&id| used(id)),
        ) else {
            continue;
        };
        let (Some((field, start)), Some((next_field, next))) = (offset(a.id), offset(b.id)) else {
            continue;
        };
        let own = compact(&a.text);
        let (Some(before), Some(after)) = (own.chars().last(), compact(&b.text).chars().next()) else {
            continue;
        };
        let latin = |c: char| c.is_ascii_alphanumeric() || ('０'..='９').contains(&c) || ('Ａ'..='ｚ').contains(&c);
        if field != next_field
            || start + own.chars().count() != next
            || latin(before)
            || latin(after)
            || NO_HEAD.contains(after)
            || "「『（(〔［【〈《".contains(before)
        {
            continue;
        }
        out.push(LineGap { field, position: next, spaces: 1, before, after, ruled: None, tab: None });
    }
    out
}

/// How many full-width characters wide the blank between `a` and `b` is,
/// given that `measured` already found one: the step from the start of `a`'s
/// last glyph to the start of `b`, in the line's own glyph pitch, less the
/// glyph itself. A line spread to fill its column (均等割り) has a pitch wider
/// than its glyphs, so its ordinary steps never count as blanks. A gap is
/// as many characters as it reaches to within a quarter of one: the measured
/// blanks of the 18 workbook cases sit within 0.1 of a whole pitch, and a
/// gap half way between (1.5 at a framed quotation's edge) stays at the
/// lower count. The first blank keeps the half-em threshold of `measured`.
fn blank_width(words: &[Word], ids: &[usize], a: &Word, b: &Word) -> usize {
    let ([ax, ay, ar, ab], [bx, by, br, bb]) = (glyph_frame(a), glyph_frame(b));
    let vertical = ((ax + ar) - (bx + br)).abs() < ((ay + ab) - (by + bb)).abs();
    // (start, end, cross center, glyph width) along the line's axis.
    let along = |[x0, y0, x1, y1]: [f32; 4]| {
        if vertical {
            (y0, y1, (x0 + x1) / 2., x1 - x0)
        } else {
            (x0, x1, (y0 + y1) / 2., y1 - y0)
        }
    };
    let (_, a_end, _, a_em) = along([ax, ay, ar, ab]);
    let (b_start, _, _, em) = along([bx, by, br, bb]);
    // The line's pitch: the narrowest mean advance inside its Words of two
    // or more glyphs, which Poppler groups only when they are set together
    // (a Word stretched by a gap inside it, 「日から」 of a stacked date in a
    // form heading, must not widen it). A line spread one glyph per Word off
    // the em grid has none (on it, `one_glyph_gaps` measures the line); its
    // pitch is then the narrowest step from one Word to the next along it.
    let line = ids
        .iter()
        .filter_map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used))
        .map(|w| (along(glyph_frame(w)), compact(&w.text).chars().count()))
        .collect::<Vec<_>>();
    let mut steps = line
        .iter()
        .filter(|&&(_, n)| n >= 2)
        .map(|&((start, end, _, e), n)| (end - start - e) / (n - 1) as f32)
        .collect::<Vec<_>>();
    if steps.is_empty() {
        steps = line
            .windows(2)
            .filter_map(|pair| {
                let (((_, end, center, e), _), ((start, _, next, _), _)) = (pair[0], pair[1]);
                ((center - next).abs() <= e.min(em) * 0.3).then_some(start - (end - e))
            })
            .collect();
    }
    // Proportional digits and Latin letters step less than an em; the
    // pitch of a line is never narrower than its glyphs.
    let pitch = steps.into_iter().filter(|s| s.is_finite()).fold(f32::INFINITY, f32::min);
    let pitch = if pitch.is_finite() { pitch.max(em) } else { em };
    let k = (b_start - (a_end - a_em)) / pitch - 1.;
    ((k + 0.25).floor() as usize).clamp(1, 4)
}

/// The blanks of a line set one glyph per Word (「御　名　　御　璽」): three or
/// more square one-glyph Words on one line of centers, whose gaps along it are
/// all whole numbers of their glyph size. The glyphs themselves give the
/// pitch, so each gap counts its blank characters (0 where two glyphs touch),
/// four at most (D3a). A line whose gaps are not all whole (letters spread
/// to fill a width) is not measured.
fn one_glyph_gaps(words: &[Word], ids: &[usize]) -> Option<Vec<usize>> {
    if ids.len() < 3 {
        return None;
    }
    let ws = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used))
        .collect::<Option<Vec<_>>>()?;
    if ws.iter().any(|w| compact(&w.text).chars().count() != 1 || !square(w)) {
        return None;
    }
    let frames = ws.iter().map(|w| glyph_frame(w)).collect::<Vec<_>>();
    let em = frames.iter().map(|f| f[2] - f[0]).reduce(f32::min)?;
    let center = |f: &[f32; 4], axis: usize| (f[axis] + f[axis + 2]) / 2.;
    // The axis along which the centers advance: across it they all agree.
    let axis = [1, 0].into_iter().find(|&axis| {
        let cross = 1 - axis;
        frames.iter().all(|f| (center(f, cross) - center(&frames[0], cross)).abs() <= 0.3 * em)
    })?;
    frames
        .windows(2)
        .map(|p| {
            let n = (p[1][axis] - p[0][axis + 2]) / em;
            (n > -0.2 && (n - n.round()).abs() <= 0.2).then(|| (n.round().max(0.) as usize).min(4))
        })
        .collect()
}

/// The blank between two one-cell Words inside a line another of its Words
/// shows the axis of (「第11部」 before 「追」 and 「補」 set four characters
/// apart): a Word of the line is longer along one axis than across it and
/// holds glyphs narrower than a character cell (digits, Latin letters), so
/// that it is an ordinary word and no part of a word spread letter by
/// letter; every Word of the line stands on one line of centres across that
/// axis, and the two follow each other along it a whole number of their
/// glyph size apart (0 where they touch; four at most, D3a). Two one-cell
/// Words show no axis themselves, letters spread to fill a width stand no
/// whole glyphs apart, and the blank beside a sign set alone (`sign`) stays
/// as the parser wrote it. A line whose long Words are all whole cells
/// (「（資」「産」「の」「部）」) is measured by [`lettered_pair`].
fn spaced_pair(words: &[Word], ids: &[usize], a: &Word, b: &Word) -> Option<usize> {
    if !square(a) || !square(b) || sign(a) || sign(b) {
        return None;
    }
    let line = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used))
        .collect::<Option<Vec<_>>>()?;
    let frames = line.iter().map(|w| glyph_frame(w)).collect::<Vec<_>>();
    let (fa, fb) = (glyph_frame(a), glyph_frame(b));
    let size = |f: &[f32; 4], i: usize| f[i + 2] - f[i];
    let centre = |f: &[f32; 4], i: usize| (f[i] + f[i + 2]) / 2.;
    let shown = |axis: usize| {
        line.iter().zip(&frames).any(|(w, f)| {
            let cells = compact(&w.text).chars().count() as f32;
            size(f, axis) > 1.5 * size(f, 1 - axis) && (size(f, axis) - cells * size(f, 1 - axis)).abs() > 0.2 * size(f, 1 - axis)
        })
    };
    let axis = match (shown(0), shown(1)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return None,
    };
    let em = size(&fa, axis).min(size(&fb, axis));
    if em <= 0. || frames.iter().any(|f| (centre(f, 1 - axis) - centre(&fa, 1 - axis)).abs() > 0.3 * em) {
        return None;
    }
    let n = (fb[axis] - fa[axis + 2]) / em;
    (n > -0.2 && (n - n.round()).abs() <= 0.2).then(|| (n.round().max(0.) as usize).min(4))
}

/// The blank between two one-cell Words of a line any of whose Words shows
/// the axis (D21: 「（資」「産」「の」「部）」 set one character apart inside
/// tight brackets): [`spaced_pair`] with the long Word free to be whole
/// character cells, a part of the spread word itself. The line still stands
/// on one line of centres, or stacks two rows inside a tall bracket and the
/// pair shares one of them, and the two Words stand a whole number of their
/// glyph size apart, four at most; letters spread to fill a width (「（純　資
/// 産　の　部）」 half a character apart) stand no whole glyphs apart. The
/// half of a tall bracket stands in its cell like a letter (「（　　　　年」).
fn lettered_pair(words: &[Word], ids: &[usize], a: &Word, b: &Word) -> Option<usize> {
    if !square(a) || !square(b) || (sign(a) && !bracket(a)) || (sign(b) && !bracket(b)) {
        return None;
    }
    let line = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used))
        .collect::<Option<Vec<_>>>()?;
    let frames = line.iter().map(|w| glyph_frame(w)).collect::<Vec<_>>();
    let (fa, fb) = (glyph_frame(a), glyph_frame(b));
    let size = |f: &[f32; 4], i: usize| f[i + 2] - f[i];
    let centre = |f: &[f32; 4], i: usize| (f[i] + f[i + 2]) / 2.;
    let shown = |axis: usize| frames.iter().any(|f| size(f, axis) > 1.5 * size(f, 1 - axis));
    let axis = match (shown(0), shown(1)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return None,
    };
    let em = size(&fa, axis).min(size(&fb, axis));
    // The line stands on one line of centres. A line that stacks two rows
    // inside a tall bracket ([`stacked`]) is measured row by row: the pair
    // shares a row that shows the axis itself.
    let in_row = |f: &[f32; 4]| (centre(f, 1 - axis) - centre(&fa, 1 - axis)).abs() <= 0.3 * em;
    let one_row = frames.iter().all(in_row);
    let own_row = || in_row(&fb) && frames.iter().any(|f| in_row(f) && size(f, axis) > 1.5 * size(f, 1 - axis)) && stacked(words, ids).is_some();
    if em <= 0. || !(one_row || own_row()) {
        return None;
    }
    let n = (fb[axis] - fa[axis + 2]) / em;
    (n > -0.2 && (n - n.round()).abs() <= 0.2).then(|| (n.round().max(0.) as usize).min(4))
}

/// The two rows a line stacks about its own row inside a tall bracket (a
/// form title's 「　年　月　日から」 over 「　年　月　日まで」 between
/// 「第　期（」 and 「）損益計算書」, read one after the other; D12):
/// `(axis, [first row, second row])` as centres across the axis. The line
/// shows one axis; a Word of it is the opening half of a tall bracket the
/// source sets with a private-use glyph, on the first row; every Word stands
/// on the first row, on a second row after it (below in horizontal text, to
/// the left in vertical text), or on the line's own row half way between
/// them, which holds a Word. A label wrapped onto two rows beside a Word set
/// between them has no such bracket.
fn stacked(words: &[Word], ids: &[usize]) -> Option<(usize, [f32; 2])> {
    let line = ids
        .iter()
        .map(|&id| words.get(id).filter(|w| w.id == id && w.status == WordStatus::Used))
        .collect::<Option<Vec<_>>>()?;
    let frames = line.iter().map(|w| glyph_frame(w)).collect::<Vec<_>>();
    let size = |f: &[f32; 4], i: usize| f[i + 2] - f[i];
    let centre = |f: &[f32; 4], i: usize| (f[i] + f[i + 2]) / 2.;
    let shown = |axis: usize| frames.iter().any(|f| size(f, axis) > 1.5 * size(f, 1 - axis));
    let axis = match (shown(0), shown(1)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return None,
    };
    let cross = 1 - axis;
    let open = line.iter().zip(&frames).find(|(w, _)| sign(w) && compact(&w.text) == "（")?.1;
    let (first, em) = (centre(open, cross), size(open, cross));
    let on = |f: &[f32; 4], row: f32| (centre(f, cross) - row).abs() <= 0.2 * em;
    // Rows follow each other downwards in horizontal text and leftwards in
    // vertical text.
    let after = |f: &[f32; 4]| if axis == 0 { centre(f, cross) - first } else { first - centre(f, cross) };
    let step = frames.iter().map(after).fold(0., f32::max);
    if em <= 0. || !(0.7 * em..=1.6 * em).contains(&step) {
        return None;
    }
    let second = if axis == 0 { first + step } else { first - step };
    let own = (first + second) / 2.;
    (frames.iter().any(|f| on(f, own)) && frames.iter().any(|f| on(f, second)) && frames.iter().all(|f| on(f, first) || on(f, second) || on(f, own)))
        .then_some((axis, [first, second]))
}

/// Whether a Word stands on the line's own row, half way between the two
/// rows it stacks ([`stacked`]).
fn on_own_row((axis, [first, second]): (usize, [f32; 2]), w: &Word) -> bool {
    let f = glyph_frame(w);
    let cross = 1 - axis;
    let em = f[cross + 2] - f[cross];
    ((f[cross] + f[cross + 2]) / 2. - (first + second) / 2.).abs() <= 0.2 * em
}

/// Whether `b` opens the second of the two rows a line stacks ([`stacked`]),
/// `a` closing the first: `b` starts before `a` ends along the line. Returns
/// the Word of the first row that starts where `b` does, if one does: the
/// two stand one above the other.
fn lane_break(words: &[Word], ids: &[usize], a: &Word, b: &Word) -> Option<Option<usize>> {
    let (axis, [first, second]) = stacked(words, ids)?;
    let (fa, fb) = (glyph_frame(a), glyph_frame(b));
    let cross = 1 - axis;
    let em = (fa[cross + 2] - fa[cross]).min(fb[cross + 2] - fb[cross]);
    let on = |f: &[f32; 4], row: f32| ((f[cross] + f[cross + 2]) / 2. - row).abs() <= 0.2 * em;
    if !on(&fa, first) || !on(&fb, second) || fb[axis] > fa[axis + 2] - 0.5 * em {
        return None;
    }
    Some(
        ids.iter()
            .filter_map(|&id| words.get(id))
            .find(|w| {
                let f = glyph_frame(w);
                on(&f, first) && (f[axis] - fb[axis]).abs() <= 0.1 * em
            })
            .map(|w| w.id),
    )
}

/// A one-cell Word that is a bracket the source sets with a private-use
/// glyph (the half of a tall bracket around two stacked rows, D12): it
/// stands in its character cell like a letter, unlike a sign set alone.
fn bracket(w: &Word) -> bool {
    matches!(compact(&w.text).as_str(), "（" | "）")
}

/// Whether another used Word overlaps the space between `a` and `b`.
fn occupied(words: &[Word], a: &Word, b: &Word) -> bool {
    let [ax, ay, ar, ab] = glyph_frame(a);
    let [bx, by, br, bb] = glyph_frame(b);
    let (x0, y0, x1, y1) = (ax.min(bx), ay.min(by), ar.max(br), ab.max(bb));
    // The space strictly between the two Words, trimmed by a quarter em so
    // touching neighbors in other lines do not count.
    let em = (ar - ax).min(ab - ay).min((br - bx).min(bb - by)) / 4.;
    let gap = if by >= ab { [x0, ab, x1, by] } else { [ar, y0, bx, y1] };
    let gap = [gap[0] + em, gap[1] + em, gap[2] - em, gap[3] - em];
    words.iter().any(|w| {
        let [x, y, r, d] = glyph_frame(w);
        w.id != a.id && w.id != b.id && w.status == WordStatus::Used && !w.text.trim().is_empty()
            && x < gap[2] && r > gap[0] && y < gap[3] && d > gap[1]
    })
}

impl Spacing {
    pub fn new(analysis: &Analysis) -> Self {
        let mut s = Self::default();
        for p in &analysis.pages {
            for r in &p.regions {
                let field = slot(r.role);
                for l in &r.lines {
                    s.observe_in(&p.words, &l.words, l.table.is_none().then_some(field));
                    if let Some(t) = &l.table {
                        for c in &t.cells {
                            s.observe_in(&p.words, &c.words, None);
                        }
                    }
                }
            }
        }
        s
    }
    #[cfg(test)]
    fn observe(&mut self, words: &[Word], ids: &[usize], prose: bool) {
        self.observe_in(words, ids, prose.then_some(0));
    }
    #[cfg(test)]
    fn gaps(&self, text: &str, prose: bool) -> Vec<(usize, usize)> {
        self.gaps_in(text, prose, kanpo_parser::media::Field::Paragraph)
    }
    /// `field`: the field of a prose line (0 body, 1 改正後, 2 改正前), `None`
    /// for a table cell.
    fn observe_in(&mut self, words: &[Word], ids: &[usize], field: Option<usize>) {
        let prose = field.is_some();
        if let Some(field) = field {
            if let Some((text, gaps)) = spaced_heading(words, ids) {
                self.spaced.insert((field, text.clone()));
                for (offset, n) in gaps {
                    self.gaps.push(Gap {
                        prefix: text.clone(),
                        label: text.clone(),
                        offset,
                        prose_only: true,
                        spaces: Some(n),
                        whole: true,
                    });
                }
                return;
            }
            let text = ids
                .iter()
                .filter_map(|&id| words.get(id).filter(|w| w.status == WordStatus::Used))
                .map(|w| compact(&w.text))
                .collect::<String>();
            // Two letters set together: one Word, or two touching ones.
            let together = match ids {
                [_] => true,
                [a, b] => words.get(*a).zip(words.get(*b)).is_some_and(|(a, b)| line_gap(a, b) == Some(0)),
                _ => false,
            };
            if together && text.chars().count() == 2 {
                self.tight.insert((field, text));
            }
        }
        for (i, &id) in ids.iter().enumerate() {
            let Some(a) = words.get(id).filter(|w| w.status == WordStatus::Used) else {
                continue;
            };
            let raw = compact(&a.text);
            let article = label(&raw);
            let Some(l) =
                article.or_else(|| (prose && i == 0).then(|| prose_label(&raw)).flatten())
            else {
                continue;
            };
            let prose_only = article.is_none();
            if l != raw {
                self.spans.push(Span {
                    prefix: raw.clone(),
                    start: 0,
                    end: raw.chars().count(),
                    prose_only,
                });
                self.gaps.push(Gap {
                    prefix: raw.clone(),
                    label: l.into(),
                    offset: l.chars().count(),
                    prose_only,
                    spaces: None,
                    whole: false,
                });
                continue;
            }
            let mut prefix = String::new();
            let mut end = 0;
            for j in i..ids.len() {
                let Some(a) = words
                    .get(ids[j])
                    .filter(|w| w.status == WordStatus::Used && !w.text.is_empty())
                else {
                    break;
                };
                let start = end;
                let own = compact(&a.text);
                end += own.chars().count();
                prefix.push_str(&own);
                self.spans.push(Span {
                    prefix: prefix.clone(),
                    start,
                    end,
                    prose_only,
                });
                let Some(b) = ids
                    .get(j + 1)
                    .and_then(|&id| words.get(id))
                    .filter(|w| w.status == WordStatus::Used && !w.text.is_empty())
                else {
                    break;
                };
                self.gaps.push(Gap {
                    prefix: format!("{}{}", prefix, compact(&b.text)),
                    label: l.into(),
                    offset: end,
                    prose_only,
                    // Only the label itself may be a one-cell Word measured
                    // along the line; letters spread one per Word further on
                    // (「運　輸　省　令」 of a 割書き) keep their established rendering.
                    spaces: measured(a, b).or_else(|| {
                        (j == i && square(a) && square(b))
                            .then(|| line_gap(a, b))
                            .flatten()
                    }),
                    whole: false,
                });
            }
        }
    }
    /// The gaps of a paragraph of `field`; `prose` is false in a table cell.
    pub fn gaps_in(&self, text: &str, prose: bool, field: kanpo_parser::media::Field) -> Vec<(usize, usize)> {
        use kanpo_parser::trace::Role;
        let text = compact(text);
        let field = slot(match field {
            kanpo_parser::media::Field::After => Role::After,
            kanpo_parser::media::Field::Before => Role::Before,
            kanpo_parser::media::Field::Paragraph => Role::Body,
        });
        // A letter-spaced heading lends its blank to a paragraph spelled the
        // same, unless that paragraph's field sets those letters together
        // and never spaced (the contents in a comparison cell ending in
        // 「附則」 while only the body's own heading is 「附　則」).
        let together = |g: &Gap| {
            self.tight.contains(&(field, g.prefix.clone())) && !self.spaced.contains(&(field, g.prefix.clone()))
        };
        let mut at = std::collections::BTreeMap::<usize, Vec<&Gap>>::new();
        for gap in self
            .gaps
            .iter()
            .filter(|g| {
                (prose || !g.prose_only)
                    && if g.whole { text == g.prefix && !together(g) } else { text.starts_with(&g.prefix) }
            })
        {
            at.entry(gap.offset).or_default().push(gap);
        }
        at.into_iter()
            .filter_map(|(offset, matches)| {
                if self.spans.iter().any(|s| {
                    (prose || !s.prose_only)
                        && s.start < offset
                        && offset < s.end
                        && text.starts_with(&s.prefix)
                }) {
                    return None;
                }
                let max = matches.iter().map(|g| g.prefix.len()).max()?;
                let selected = matches
                    .into_iter()
                    .filter(|g| g.prefix.len() == max)
                    .collect::<Vec<_>>();
                let first = selected.first()?;
                let n = first.spaces.filter(|&n| n > 0)?;
                selected
                    .iter()
                    .all(|g| g.spaces == Some(n) && g.label == first.label)
                    .then_some((offset, n))
            })
            .collect()
    }
    #[cfg(test)]
    fn gap<'a>(&'a self, text: &str) -> Option<(&'a str, usize)> {
        let l = label(text)?;
        if text[l.len()..].starts_with(char::is_whitespace) {
            return None;
        }
        let n = self
            .gaps(text, false)
            .into_iter()
            .find(|&(i, _)| i == l.chars().count())?
            .1;
        let own = self.gaps.iter().find(|g| g.label == l)?;
        Some((own.label.as_str(), n))
    }
}
