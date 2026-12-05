//! DF Mincho parenthesized numbers printed as two overlaid font components.
use crate::normalize::word_text;
type Raw = (f32, f32, f32, f32, String);
/// Left components (opening parenthesis and tens digit) of the overlaid numbers: U+EAC1–U+EAC9
/// are tens 1–9. Tens 5 (U+EAC5) has no printed pair in the test pages and stays unknown.
fn left_half(c: char) -> Option<&'static str> {
    match c {
        '\u{EAC1}' => Some("（１"),
        '\u{EAC2}' => Some("（２"),
        // Checked against the printed (30), (31), (36), (41), (44)–(46), (61), (63), (64), (83),
        // (93) and (94).
        '\u{EAC3}' => Some("（３"),
        '\u{EAC4}' => Some("（４"),
        '\u{EAC6}' => Some("（６"),
        // CID 26147: the same outline as tens 6 and 8 with the digit 7.
        '\u{EAC7}' => Some("（７"),
        '\u{EAC8}' => Some("（８"),
        '\u{EAC9}' => Some("（９"),
        _ => None,
    }
}
/// Right components (units digit and closing parenthesis): U+EACB–U+EAD3 are
/// 1–9 and U+EAD4 is 0. Every pair was checked against the printed glyphs of a
/// complete (11)–(25) sequence, where U+EAC1/U+EAC2 give the tens.
fn right_half(raw: &str) -> Option<&'static str> {
    let mut c = raw.chars();
    let (Some(c), None) = (c.next(), c.next()) else {
        return None;
    };
    Some(match c {
        '\u{EACB}' => "１）",
        '\u{EACC}' => "２）",
        '\u{EACD}' => "３）",
        '\u{EACE}' => "４）",
        '\u{EACF}' => "５）",
        '\u{EAD0}' => "６）",
        '\u{EAD1}' => "７）",
        '\u{EAD2}' => "８）",
        '\u{EAD3}' => "９）",
        '\u{EAD4}' => "０）",
        _ => return None,
    })
}
/// The text of a left component's word before the component itself.
fn prefix_text(raw: &str) -> String {
    word_text(raw.char_indices().next_back().map_or("", |(n, _)| &raw[..n]))
}
/// Retain both source words and their IDs; assign each its visible half only
/// when the known left/right font components share the same final em square.
pub(crate) fn overlaid_private_numbers(raws: &[Raw]) -> Vec<Option<String>> {
    let mut out = vec![None; raws.len()];
    let mut pairs = Vec::new();
    for (i, a) in raws.iter().enumerate() {
        let Some(t) = a.4.chars().last() else {
            continue;
        };
        let Some(left) = left_half(t) else {
            continue;
        };
        let matching: Vec<_> = raws
            .iter()
            .enumerate()
            .filter_map(|(j, b)| {
                let halves = (left, right_half(&b.4)?);
                let em = b.2 - b.0;
                let near = |p: f32, q: f32| (p - q).abs() <= em * 0.05;
                // The right component sits on the left word's final cell: its right end in
                // horizontal text, its bottom end in vertical text.
                let horizontal = near(a.2, b.2) && near(a.1, b.1) && near(a.3, b.3) && a.2 - a.0 >= em * 0.9;
                let vertical = near(a.0, b.0) && near(a.2, b.2) && near(a.3, b.3) && a.3 - a.1 >= em * 0.9;
                if i == j || em <= 0. || !(em * 0.9..=em * 1.2).contains(&(b.3 - b.1)) || !(horizontal || vertical) {
                    return None;
                }
                Some((j, halves))
            })
            .collect();
        if let [(j, (left, right))] = matching.as_slice() {
            pairs.push((i, *j, *left, *right));
        }
    }
    for &(i, j, left, right) in &pairs {
        if pairs.iter().filter(|p| p.1 == j).count() != 1 {
            continue;
        }
        let prefix = prefix_text(&raws[i].4);
        // A standalone item marker needs an adjacent continuation on its own
        // baseline (its own column in vertical text): a run of words, or the next
        // overlaid number of a list or range (「⒂・⒃」, 「⒇〜㉒」). Otherwise a tier/table
        // boundary can assign it to the preceding record; leave such unanchored markers unchanged.
        let b = &raws[j];
        let em = b.2 - b.0;
        if prefix.is_empty()
            && !raws.iter().enumerate().any(|(k, c)| {
                let after_horizontally = c.0 >= b.2 - em * 0.05
                    && c.0 <= b.2 + em * 1.5
                    && (c.1 - b.1).abs() <= em * 0.1
                    && (c.3 - b.3).abs() <= em * 0.2;
                // A vertical continuation is a column of at least two cells; a one-line word
                // under the marker is the next horizontal line.
                let after_vertically = c.3 - c.1 >= em * 1.5
                    && c.1 >= b.3 - em * 0.05
                    && c.1 <= b.3 + em * 1.5
                    && (c.0 - b.0).abs() <= em * 0.1
                    && (c.2 - b.2).abs() <= em * 0.2;
                let words = word_text(&c.4)
                    .chars()
                    .filter(|c| ('\u{3040}'..='\u{30ff}').contains(c) || ('\u{3400}'..='\u{9fff}').contains(c))
                    .count()
                    >= 3;
                k != i
                    && k != j
                    && (after_horizontally || after_vertically)
                    && (words || pairs.iter().any(|p| p.0 == k && !prefix_text(&c.4).is_empty()))
            })
        {
            continue;
        }
        out[i] = Some(format!("{prefix}{left}"));
        out[j] = Some(right.into());
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    fn r(x: f32, y: f32, w: f32, t: &str) -> Raw {
        (x, y, x + w, y + 8.184, t.into())
    }
    #[test]
    fn three_visually_verified_pairs_restore_both_word_halves() {
        for (a, b, l, rh) in [
            ("\u{EAC1}", "\u{EACB}", "（１", "１）"),
            ("\u{EAC1}", "\u{EACC}", "（１", "２）"),
            ("\u{EAC2}", "\u{EACD}", "（２", "３）"),
            ("\u{EAC1}", "\u{EACE}", "（１", "４）"),
            ("\u{EAC1}", "\u{EACF}", "（１", "５）"),
            ("\u{EAC1}", "\u{EAD3}", "（１", "９）"),
            ("\u{EAC2}", "\u{EAD4}", "（２", "０）"),
            ("\u{EAC2}", "\u{EACB}", "（２", "１）"),
            ("\u{EAC3}", "\u{EAD4}", "（３", "０）"),
            ("\u{EAC4}", "\u{EACB}", "（４", "１）"),
            ("\u{EAC6}", "\u{EACD}", "（６", "３）"),
            ("\u{EAC8}", "\u{EACD}", "（８", "３）"),
            ("\u{EAC9}", "\u{EACE}", "（９", "４）"),
        ] {
            assert_eq!(
                overlaid_private_numbers(&[r(20., 30., 8., a), r(20., 30., 8., b), r(36., 30., 80., "比較推奨販売")]),
                vec![Some(l.into()), Some(rh.into()), None]
            );
        }
    }
    #[test]
    fn a_range_ending_in_the_seventies_restores_both_numbers() {
        // 「（６４）〜（７６）」 set down a vertical line: U+EAC6 U+EACE, then 〜 U+EAC7 with U+EAD0 on its last cell.
        let v = |y: f32, h: f32, t: &str| -> Raw { (47., y, 55.184, y + h, t.into()) };
        assert_eq!(
            overlaid_private_numbers(&[v(459., 8., "\u{EAC6}"), v(459., 8., "\u{EACE}"), v(467., 16., "〜\u{EAC7}"), v(475., 8., "\u{EAD0}")]),
            vec![Some("（６".into()), Some("４）".into()), Some("〜（７".into()), Some("６）".into())]
        );
    }
    #[test]
    fn a_prefix_keeps_its_text_and_both_source_ids() {
        assert_eq!(
            overlaid_private_numbers(&[r(12., 30., 16., "［\u{EAC1}"), r(20., 30., 8., "\u{EACC}")]),
            vec![Some("［（１".into()), Some("２）".into())]
        );
    }
    #[test]
    fn unverified_pairs_are_not_partially_restored() {
        for (a, b) in [
            ("\u{EAC1}", "\u{EAD5}"),
            ("\u{EAC2}", "\u{EACA}"),
            ("\u{EAC5}", "\u{EAD4}"),
            ("\u{EAC5}", "\u{EACB}"),
            ("\u{EAC1}", "\u{EACB}\u{EACC}"),
        ] {
            assert!(
                overlaid_private_numbers(&[r(20., 30., 8., a), r(20., 30., 8., b)])
                    .iter()
                    .all(Option::is_none)
            );
        }
    }
    #[test]
    fn components_at_different_positions_are_not_combined() {
        for b in [r(28., 30., 8., "\u{EACB}"), r(20., 39., 8., "\u{EACB}"), r(20., 30., 6., "\u{EACB}")] {
            assert!(overlaid_private_numbers(&[r(20., 30., 8., "\u{EAC1}"), b]).iter().all(Option::is_none));
        }
    }
    #[test]
    fn incomplete_components_stay_unmapped() {
        assert_eq!(overlaid_private_numbers(&[r(20., 30., 8., "\u{EAC1}")]), vec![None]);
    }
    #[test]
    fn ambiguous_duplicate_components_stay_unmapped() {
        let a = r(20., 30., 8., "\u{EAC1}");
        let b = r(20., 30., 8., "\u{EACB}");
        assert!(overlaid_private_numbers(&[a.clone(), a, b.clone(), b]).iter().all(Option::is_none));
    }
}

#[cfg(test)]
mod inline_guard_tests {
    use super::*;
    fn r(x: f32, y: f32, t: &str) -> Raw {
        (x, y, x + 8., y + 8.184, t.into())
    }
    #[test]
    fn unanchored_standalone_marker_does_not_enter_the_layout() {
        let raws = vec![r(20., 100., "\u{EAC1}"), r(20., 100., "\u{EACC}"), r(20., 112., "届出日")];
        assert!(overlaid_private_numbers(&raws).iter().all(Option::is_none));
    }
    #[test]
    fn a_list_or_range_partner_anchors_the_marker_before_it() {
        // 「⒂・⒃　…」: the first marker is followed only by the second one's word.
        let raws = vec![
            r(20., 100., "\u{EAC1}"),
            r(20., 100., "\u{EACF}"),
            (28., 100., 44., 108.184, "・\u{EAC1}".into()),
            r(36., 100., "\u{EAD0}"),
            (52., 100., 100., 108.184, "比較推奨販売".into()),
        ];
        let out = overlaid_private_numbers(&raws);
        assert_eq!(out[0].as_deref(), Some("（１"));
        assert_eq!(out[1].as_deref(), Some("５）"));
        assert_eq!(out[2].as_deref(), Some("・（１"));
        // In vertical text the partner is the column below the marker.
        let raws = vec![
            r(20., 100., "\u{EAC2}"),
            r(20., 100., "\u{EAD0}"),
            (20., 108.184, 28.184, 124.552, "〜\u{EAC4}".into()),
            (20., 116.368, 28.184, 124.552, "\u{EACB}".into()),
        ];
        let out = overlaid_private_numbers(&raws);
        assert_eq!(out[0].as_deref(), Some("（２"));
        assert_eq!(out[2].as_deref(), Some("〜（４"));
        assert_eq!(out[3].as_deref(), Some("１）"));
    }
    #[test]
    fn a_partner_without_a_connector_does_not_anchor() {
        let raws = vec![
            r(20., 100., "\u{EAC1}"),
            r(20., 100., "\u{EACF}"),
            r(28., 100., "\u{EAC1}"),
            r(28., 100., "\u{EAD0}"),
        ];
        assert!(overlaid_private_numbers(&raws).iter().all(Option::is_none));
    }
    #[test]
    fn a_distant_same_baseline_article_is_not_an_inline_anchor() {
        let raws = vec![r(20., 100., "\u{EAC1}"), r(20., 100., "\u{EACC}"), r(120., 100., "比較推奨販売")];
        assert!(overlaid_private_numbers(&raws).iter().all(Option::is_none));
    }
}
