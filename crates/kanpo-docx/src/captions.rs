//! The printed 「改　正　後」「改　正　前」 captions of a 新旧 table: the blanks
//! between their letters and their place in the column.
//!
//! The parser sets the caption glyphs aside (`WordStatus::HeaderLabel`) and the
//! writer prints the caption text itself. Where the page prints the captions
//! of a table, they stand on one line across the reading axis just before the
//! table's first line, one glyph per Word: the 改正後 letters inside the column
//! of that field, the 改正前 letters inside the other. When those letters
//! spell the caption text, stand on whole em steps and are centred in their
//! columns, the caption is written with those blanks and centred. A field
//! whose own lines certify no column (an 改正前 side of 「（新設）」 and short
//! notes) is measured by the cell the page draws around its caption instead:
//! the nearest rules across the caption line on either side of its letters.
use crate::indents::Column;
use kanpo_parser::{trace::WordStatus, Analysis};

/// A blank between two letters is at most this many characters (D3a).
const MAX_BLANK: usize = 4;

/// The captions (after, before) as the page prints them above the table whose
/// first lines start the columns `columns` (after, before; `None` where the
/// field certifies none), with blanks in U+3000, or `None` when the page shows
/// no such pair of centred captions. `paint` is what each page draws.
pub(crate) fn printed(
    analysis: &Analysis,
    columns: [Option<Column>; 2],
    paint: &[Option<Vec<[f64; 4]>>],
    texts: [&str; 2],
) -> Option<[String; 2]> {
    let known = columns.iter().flatten().collect::<Vec<_>>();
    let first = **known.first()?;
    if known.iter().any(|c| c.page != first.page || c.axis != first.axis) {
        return None;
    }
    let page = analysis.pages.get(first.page)?;
    let axis = first.axis;
    let cross = 1 - axis;
    struct Glyph {
        start: f32,
        end: f32,
        cross: f32,
        text: char,
        em: f32,
    }
    // Every square one-letter caption glyph of the page.
    let glyphs = page
        .words
        .iter()
        .filter(|w| w.status == WordStatus::HeaderLabel)
        .filter_map(|w| {
            let mut letters = w.text.trim().chars();
            let text = letters.next().filter(|_| letters.next().is_none())?;
            let b = page.original_glyph_bounds(w.id)?;
            let (wd, ht) = (b[2] - b[0], b[3] - b[1]);
            ((wd / ht - 1.).abs() <= 0.1).then(|| Glyph {
                start: b[axis],
                end: b[axis + 2],
                cross: (b[cross] + b[cross + 2]) / 2.,
                text,
                em: wd,
            })
        })
        .collect::<Vec<_>>();
    let em = glyphs.iter().map(|g| g.em).reduce(f32::min)?;
    // The caption line just before the table's first line in reading order
    // (right of it in vertical text, above it in horizontal text), at most
    // four em from it: a caption further off heads another table.
    let before_first = |c: f32| if axis == 1 { c - first.cross } else { first.cross - c };
    let nearest = glyphs
        .iter()
        .map(|g| before_first(g.cross))
        .filter(|d| *d > 0.)
        .reduce(f32::min)
        .filter(|d| *d <= 4. * em)?;
    let mut line = glyphs
        .iter()
        .filter(|g| (before_first(g.cross) - nearest).abs() <= 0.3 * em)
        .collect::<Vec<_>>();
    line.sort_by(|a, b| a.start.total_cmp(&b.start));
    let inside = |g: &Glyph, (top, end): (f32, f32)| g.start >= top - 0.25 * em && g.end <= end + 0.25 * em;
    // A field without a certified column takes the caption letters outside
    // the other field's column, and the cell drawn around them.
    let cell = |other: (f32, f32)| {
        let letters = line.iter().filter(|g| !inside(g, other)).map(|g| (g.start, g.end, g.cross)).collect::<Vec<_>>();
        drawn(paint.get(first.page)?.as_deref()?, axis, &letters)
    };
    let extents = match columns.map(|c| c.map(|c| (c.top, c.end))) {
        [Some(a), Some(b)] => [a, b],
        [Some(a), None] => [a, cell(a)?],
        [None, Some(b)] => [cell(b)?, b],
        [None, None] => return None,
    };
    if line.iter().any(|g| !inside(g, extents[0]) && !inside(g, extents[1])) {
        return None;
    }
    let mut out = Vec::new();
    for (extent, text) in [(extents[0], texts[0]), (extents[1], texts[1])] {
        let run = line.iter().filter(|g| inside(g, extent)).collect::<Vec<_>>();
        if run.iter().map(|g| g.text).collect::<String>() != text {
            return None;
        }
        let (start, end) = (run.first()?.start, run.last()?.end);
        if ((start + end) / 2. - (extent.0 + extent.1) / 2.).abs() > 0.5 * em {
            return None;
        }
        let mut spaced = String::new();
        for (k, g) in run.iter().enumerate() {
            if k > 0 {
                let n = (g.start - run[k - 1].end) / em;
                if n < -0.2 || (n - n.round()).abs() > 0.2 {
                    return None;
                }
                spaced.push_str(&"\u{3000}".repeat((n.round().max(0.) as usize).min(MAX_BLANK)));
            }
            spaced.push(g.text);
        }
        out.push(spaced);
    }
    out.try_into().ok()
}

/// The cell the page draws around caption letters `(start, end, cross)` set
/// along `axis`: between the nearest thin rules that cross the caption line
/// before the first letter and after the last, as `(start, end)` along the
/// axis at the rules' middles. `None` when the letters are not on one line or
/// either side has no such rule.
fn drawn(paint: &[[f64; 4]], axis: usize, letters: &[(f32, f32, f32)]) -> Option<(f32, f32)> {
    let cross = 1 - axis;
    let start = letters.iter().map(|l| l.0).reduce(f32::min)? as f64;
    let end = letters.iter().map(|l| l.1).reduce(f32::max)? as f64;
    let at = letters[0].2 as f64;
    if letters.iter().any(|l| (l.2 as f64 - at).abs() > 1.) {
        return None;
    }
    let rules = paint
        .iter()
        .filter(|m| m[axis + 2] - m[axis] <= 3. && m[cross] <= at && m[cross + 2] >= at)
        .map(|m| (m[axis] + m[axis + 2]) / 2.)
        .collect::<Vec<_>>();
    let lo = rules.iter().copied().filter(|&r| r <= start).reduce(f64::max)?;
    let hi = rules.iter().copied().filter(|&r| r >= end).reduce(f64::min)?;
    Some((lo as f32, hi as f32))
}

#[cfg(test)]
mod tests {
    use super::drawn;

    #[test]
    fn the_cell_drawn_across_the_caption_line_bounds_its_letters() {
        // Horizontal captions at y 100 between rules at x 69.5, 425, 780.5
        // that cross the caption row; a rule beside the row (y 120..300)
        // and a rule along the row do not bound the cell.
        let paint = [
            [69.3, 93., 69.7, 354.],
            [424.8, 93., 425.2, 354.],
            [780.3, 93., 780.7, 354.],
            [500., 120., 500.4, 300.],
            [69.3, 93., 780.7, 93.4],
        ];
        let letters = [(534.6, 542.6, 102.6), (598.6, 606.6, 102.6), (662.6, 670.6, 102.6)];
        assert_eq!(drawn(&paint, 0, &letters), Some((425., 780.5)));
        // Letters past the last rule have no cell.
        assert_eq!(drawn(&paint[..2], 0, &letters), None);
    }
}
