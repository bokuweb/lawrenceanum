//! The printed 「改　正　後」「改　正　前」 captions of a 新旧 table: the blanks
//! between their letters and their place in the column.
//!
//! The parser sets the caption glyphs aside (`WordStatus::HeaderLabel`) and the
//! writer prints the caption text itself. Where the page prints the captions
//! of a table, they stand on one line across the reading axis just before the
//! table's first line, one glyph per Word: the 改正後 letters inside the column
//! of that field, the 改正前 letters inside the other. When those letters
//! spell the caption text, stand on whole em steps and are centred in their
//! columns, the caption is written with those blanks and centred.
use crate::indents::Column;
use kanpo_parser::{trace::WordStatus, Analysis};

/// A blank between two letters is at most this many characters (D3a).
const MAX_BLANK: usize = 4;

/// The captions (after, before) as the page prints them above the table whose
/// first lines start the columns `after` and `before`, with blanks in U+3000,
/// or `None` when the page shows no such pair of centred captions.
pub(crate) fn printed(analysis: &Analysis, after: Column, before: Column, texts: [&str; 2]) -> Option<[String; 2]> {
    if after.page != before.page || after.axis != before.axis {
        return None;
    }
    let page = analysis.pages.get(after.page)?;
    let axis = after.axis;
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
    let before_first = |c: f32| if axis == 1 { c - after.cross } else { after.cross - c };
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
    let inside = |g: &Glyph, c: &Column| g.start >= c.top - 0.25 * em && g.end <= c.end + 0.25 * em;
    if line.iter().any(|g| !inside(g, &after) && !inside(g, &before)) {
        return None;
    }
    let mut out = Vec::new();
    for (column, text) in [(&after, texts[0]), (&before, texts[1])] {
        let run = line.iter().filter(|g| inside(g, column)).collect::<Vec<_>>();
        if run.iter().map(|g| g.text).collect::<String>() != text {
            return None;
        }
        let (start, end) = (run.first()?.start, run.last()?.end);
        if ((start + end) / 2. - (column.top + column.end) / 2.).abs() > 0.5 * em {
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
