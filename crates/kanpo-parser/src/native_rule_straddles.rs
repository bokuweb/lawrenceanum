//! Native rectangles for lone horizontally advancing WMode-1 glyphs that
//! Poppler places across a drawn column rule.
//!
//! Poppler offsets a WMode-1 rectangle from the glyph by half an em. A page
//! set in WMode-1 throughout is offset as a whole and keeps its Poppler
//! rectangles. A lone WMode-1 glyph among other text (the private-use 「△」 of
//! a statement's amount column) then crosses the column rule to its left and
//! is read into the neighbouring cell. Its native rectangle is the glyph
//! itself. It is used only when the drawn rules decide the cell uniquely: the
//! Poppler rectangle crosses exactly one vertical rule, the native rectangle
//! crosses no rule and has a vertical rule to its right, the ruled cell
//! around it holds no other WMode-1 text and nothing else on the glyph's
//! line, a word without the offset prints on the native rectangle's line, no
//! amount follows it on that line, and the same glyph crosses the rule of
//! another column on that line.
use crate::lines::PageRules;
use std::collections::{HashMap, HashSet};

type Key = [u32; 4];

pub(crate) fn select(
    raws: &[(f32, f32, f32, f32, String)],
    native: &HashMap<Key, Vec<(String, [f32; 4])>>,
    rules: Option<&PageRules>,
) -> HashSet<(Key, String)> {
    let Some(rules) = rules else {
        return HashSet::new();
    };
    // (key, text, native line centre, em, column rule crossed)
    let mut found: Vec<(Key, String, f32, f32, f32)> = Vec::new();
    let bits = |x: f32, y: f32, x1: f32, y1: f32| [x.to_bits(), y.to_bits(), x1.to_bits(), y1.to_bits()];
    for (key, values) in native {
        for (text, n) in values {
            if text.chars().count() != 1 {
                continue;
            }
            let Some(p) = raws
                .iter()
                .find(|(x, y, x1, y1, t)| bits(*x, *y, *x1, *y1) == *key && t == text)
                .map(|(x, y, x1, y1, _)| [*x, *y, *x1, *y1])
            else {
                continue;
            };
            let em = n[2] - n[0];
            if em < 1. || ((n[3] - n[1]) - em).abs() > em * 0.1 || ((p[2] - p[0]) - em).abs() > em * 0.1 {
                continue;
            }
            let margin = em * 0.1;
            let ny = (n[1] + n[3]) / 2.;
            let py = (p[1] + p[3]) / 2.;
            let spans = |r: &&crate::lines::VRule, cy: f32| r.y0 <= cy && cy <= r.y1;
            let crossed: Vec<_> = rules
                .vertical
                .iter()
                .filter(|r| spans(r, py) && p[0] + margin < r.x && r.x < p[2] - margin)
                .collect();
            let [left] = crossed.as_slice() else {
                continue;
            };
            if rules.vertical.iter().any(|r| spans(&r, ny) && n[0] + margin < r.x && r.x < n[2] - margin) {
                continue;
            }
            let Some(right) = rules
                .vertical
                .iter()
                .filter(|r| spans(r, ny) && r.x >= n[2] - margin)
                .map(|r| r.x)
                .min_by(f32::total_cmp)
            else {
                continue;
            };
            if rules.horizontal.iter().any(|r| r.x0 < n[2] && n[0] < r.x1 && n[1] + margin < r.y && r.y < n[3] - margin) {
                continue;
            }
            // Other WMode-1 words are placed by their own glyph rectangles.
            let shares_line = raws.iter().any(|(x, y, x1, y1, t)| {
                let k = bits(*x, *y, *x1, *y1);
                let (x, x1) = native
                    .get(&k)
                    .and_then(|vs| vs.iter().find(|(s, _)| s == t))
                    .map_or((*x, *x1), |(_, b)| (b[0], b[2]));
                let cx = (x + x1) / 2.;
                (k != *key || t != text)
                    && left.x < cx
                    && cx < right
                    && *y < p[3].max(n[3]) - margin
                    && *y1 > p[1].min(n[1]) + margin
            });
            // A word Poppler places without the WMode-1 offset prints on the
            // native rectangle's line: the page is not offset as a whole.
            let confirmed = raws.iter().any(|(x, y, x1, y1, t)| {
                native.get(&bits(*x, *y, *x1, *y1)).is_none_or(|vs| !vs.iter().any(|(s, _)| s == t))
                    && ((y + y1) / 2. - ny).abs() <= em * 0.2
                    && ((y1 - y) - em).abs() <= em * 0.25
            });
            // No amount (a word opening with a figure or a bracket) within
            // twelve ems to its right on that line, and no other word within
            // one em: a lone sign there is read as that word's prefix.
            let followed = raws.iter().any(|(x, y, x1, y1, t)| {
                let figure = t.trim_start().starts_with(|c: char| {
                    c.is_ascii_digit() || ('０'..='９').contains(&c) || matches!(c, '(' | '（' | '×')
                });
                t != text
                    && *x >= n[2] - margin
                    && *x - n[2] <= em * if figure { 12. } else { 1. }
                    && y1.min(n[3]) - y.max(n[1]) >= em * 0.3
                    && *x1 > *x
            });
            // The ruled cell around the native rectangle holds no WMode-1 text
            // other than such glyphs: the cell's own lines are not offset.
            let covers = |r: &&crate::lines::HRule| r.x0 <= left.x + margin && right - margin <= r.x1;
            let top = rules.horizontal.iter().filter(|r| covers(r) && r.y <= n[1] + margin).map(|r| r.y).max_by(f32::total_cmp);
            let bottom = rules.horizontal.iter().filter(|r| covers(r) && r.y >= n[3] - margin).map(|r| r.y).min_by(f32::total_cmp);
            let (Some(top), Some(bottom)) = (top, bottom) else {
                continue;
            };
            let offset_text = raws.iter().any(|(x, y, x1, y1, t)| {
                let (cx, cy) = ((x + x1) / 2., (y + y1) / 2.);
                t != text
                    && left.x < cx
                    && cx < right
                    && top < cy
                    && cy < bottom
                    && native.get(&bits(*x, *y, *x1, *y1)).is_some_and(|vs| vs.iter().any(|(s, _)| s == t))
            });
            if !shares_line && confirmed && !followed && !offset_text {
                found.push((*key, text.clone(), ny, em, left.x));
            }
        }
    }
    // The offset shows the same on another column of the same printed line.
    found
        .iter()
        .filter(|(_, t, y, em, x)| found.iter().any(|(_, u, v, _, z)| u == t && (v - y).abs() <= em * 0.2 && z != x))
        .map(|(k, t, ..)| (*k, t.clone()))
        .collect()
}
