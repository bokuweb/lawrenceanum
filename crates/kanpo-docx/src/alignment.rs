//! Conservative alignment in an original, completely matched table cell.
//! Geometry is evaluated along the original column axis, so vertical bottom
//! alignment becomes right alignment when text is reflowed horizontally.
use kanpo_parser::trace::{PageTrace, Table, WordStatus};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alignment {
    Left,
    Center,
    Right,
}
impl Alignment {
    pub fn value(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
}

/// One line of a cell along the axis: start, end, and whether its Words are
/// set solid (no gap wider than a fifth of an em between them; a label
/// spread across its cell with spaces between its letters is not; `source`
/// also clears it for a cell whose Words space their own glyphs).
type CellLine = (f32, f32, bool);

/// The lines of a cell along `axis`, with the em of its smallest glyph
/// across the axis. `None` when a glyph lies outside the cell.
fn lines(cell: [f32; 4], words: &[[f32; 4]], axis: usize) -> Option<(f32, Vec<CellLine>)> {
    if words.is_empty() || axis > 1 {
        return None;
    }
    let cross = 1 - axis;
    let em = words
        .iter()
        .map(|b| b[cross + 2] - b[cross])
        .reduce(f32::min)?;
    if !em.is_finite() || em <= 0. {
        return None;
    }
    let eps = em * 0.2;
    let mut words = words.to_vec();
    words.sort_by(|a, b| a[cross].total_cmp(&b[cross]));
    let mut lines: Vec<(f32, Vec<(f32, f32)>)> = vec![];
    for b in words {
        if b.iter().any(|v| !v.is_finite())
            || (0..2).any(|i| b[i] < cell[i] - eps || b[i + 2] > cell[i + 2] + eps)
        {
            return None;
        }
        if let Some(line) = lines
            .last_mut()
            .filter(|line| (line.0 - b[cross]).abs() <= eps)
        {
            line.1.push((b[axis], b[axis + 2]));
        } else {
            lines.push((b[cross], vec![(b[axis], b[axis + 2])]));
        }
    }
    let lines = lines.into_iter().map(|(_, mut spans)| {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let solid = spans.windows(2).all(|w| w[1].0 - w[0].1 <= eps);
        let lo = spans.iter().map(|s| s.0).fold(f32::INFINITY, f32::min);
        let hi = spans.iter().map(|s| s.1).fold(f32::NEG_INFINITY, f32::max);
        (lo, hi, solid)
    });
    Some((em, lines.collect()))
}

fn infer(cell: [f32; 4], words: &[[f32; 4]], axis: usize) -> Option<Alignment> {
    let (em, lines) = lines(cell, words, axis)?;
    let eps = em * 0.2;
    let mut agreed = None;
    for (lo, hi, _) in lines {
        let lead = lo - cell[axis];
        let trail = cell[axis + 2] - hi;
        // Filled lines do not distinguish alignment from ordinary wrapping.
        // Wide indents and mixed line anchors are also left unspecified.
        if lead + trail < 2. * em {
            return None;
        }
        let own = if (lead - trail).abs() <= eps {
            Alignment::Center
        } else if trail <= em * 0.75 && lead >= 2. * em {
            Alignment::Right
        } else if lead <= em * 0.75 && trail >= 2. * em {
            Alignment::Left
        } else {
            return None;
        };
        if agreed.is_some_and(|previous| previous != own) {
            return None;
        }
        agreed = Some(own);
    }
    agreed
}

/// A cell's bounds, the em of its smallest glyph, and its lines ([`lines`]).
type Measured = ([f32; 4], f32, Vec<CellLine>);

/// Which cells that look centred are set at an indent instead: a label set
/// one character in, in a column about two characters wider than it, is as
/// far from both cell edges. Such a cell continues the outline of its column
/// (the cells of one extent along `axis`, read in order):
///
/// - its lines are set solid and start together, whole ems in from the
///   column's inset (the least any line of the column keeps from the cell
///   edge), at least one;
/// - the cell before it in the column starts one em less or level with it,
///   and is not centred itself;
/// - it is one of two or more cells in a row of the column that start at
///   that place (the children of one heading), where a total centred
///   between the account above and below stands alone;
/// - a line of another length starts at the same place in another cell of
///   the column. Lines of two lengths centred in cells of one width cannot
///   start together.
fn indented(alignments: &[Option<Alignment>], cells: &[Measured], axis: usize) -> Vec<bool> {
    let n = cells.len();
    // Reading order across the lines: down a horizontal table, leftwards
    // across a vertical one.
    let at = |i: usize| if axis == 0 { cells[i].0[1] } else { -cells[i].0[2] };
    let mut order = (0..n).collect::<Vec<_>>();
    order.sort_by(|&a, &b| at(a).total_cmp(&at(b)));
    let same = |i: usize, j: usize| {
        let (a, b, eps) = (cells[i].0, cells[j].0, cells[i].1 * 0.2);
        (a[axis] - b[axis]).abs() <= eps && (a[axis + 2] - b[axis + 2]).abs() <= eps
    };
    let mut out = vec![false; n];
    for (k, &i) in order.iter().enumerate() {
        let (cell, em, lines) = &cells[i];
        let eps = em * 0.2;
        if alignments[i] != Some(Alignment::Center) || lines.iter().any(|l| !l.2 || (l.0 - lines[0].0).abs() > eps) {
            continue;
        }
        let column = (0..n).filter(|&j| same(i, j)).collect::<Vec<_>>();
        let Some(inset) = column
            .iter()
            .flat_map(|&j| cells[j].2.iter().map(move |l| l.0 - cells[j].0[axis]))
            .reduce(f32::min)
        else {
            continue;
        };
        let level = |j: usize| {
            let (c, em, lines) = &cells[j];
            let v = (lines.first()?.0 - c[axis] - inset) / em;
            ((v - v.round()).abs() <= 0.2).then_some(v.round() as i32)
        };
        let Some(prev) = order[..k].iter().rev().copied().find(|&j| same(i, j)) else {
            continue;
        };
        // The cells of the column in reading order that start where this
        // one does, next to it.
        let start = |j: usize| cells[j].2.first().map(|l| l.0 - cells[j].0[axis]);
        let level_with = |j: usize| start(j).is_some_and(|s| (s - (lines[0].0 - cell[axis])).abs() <= eps);
        let column_order = order.iter().copied().filter(|&j| same(i, j)).collect::<Vec<_>>();
        let at = column_order.iter().position(|&j| j == i).unwrap_or(0);
        let run = column_order[..at].iter().rev().take_while(|&&j| level_with(j)).count()
            + column_order[at..].iter().take_while(|&&j| level_with(j)).count();
        let (Some(own), Some(before)) = (level(i), level(prev)) else {
            continue;
        };
        let centred = alignments[prev] == Some(Alignment::Center) && !out[prev];
        out[i] = own >= 1
            && run >= 2
            && !centred
            && (before == own - 1 || before == own)
            && lines.iter().all(|&(lo, hi, _)| {
                column.iter().any(|&j| {
                    j != i
                        && cells[j].2.iter().any(|&(o_lo, o_hi, _)| {
                            ((o_lo - cells[j].0[axis]) - (lo - cell[axis])).abs() <= eps
                                && ((o_hi - o_lo) - (hi - lo)).abs() >= em * 0.5
                        })
                })
            });
    }
    out
}

pub(crate) fn source(
    table: &Table,
    page: &PageTrace,
    axis: usize,
) -> BTreeMap<(usize, usize), Alignment> {
    // Every cell whose glyphs place its lines, with its own alignment, and
    // its bounds, em and lines.
    let mut keys = vec![];
    let mut cells = vec![];
    for c in &table.cells {
        if c.text.trim().is_empty() {
            continue;
        }
        // Relocated amount signs and synthesized separators may not be owned
        // by these ordinary cell words. Do not align an entire value using
        // only the numeric suffix's geometry.
        let bag = |s: String| {
            let mut counts = BTreeMap::new();
            for ch in s.chars().filter(|c| !c.is_whitespace()) {
                *counts.entry(ch).or_insert(0usize) += 1;
            }
            counts
        };
        let original = c
            .words
            .iter()
            .map(|&id| page.words.get(id).map(|w| w.text.as_str()))
            .collect::<Option<Vec<_>>>();
        if original.is_none_or(|words| bag(words.concat()) != bag(c.text.clone())) {
            continue;
        }
        let words = c
            .words
            .iter()
            .map(|&id| {
                let w = page.words.get(id)?;
                (w.id == id && w.status == WordStatus::Used).then_some(())?;
                page.original_glyph_bounds(id)
            })
            .collect::<Option<Vec<_>>>();
        let bounds = [c.x0, c.y0, c.x1, c.y1];
        let Some(words) = words else { continue };
        // A Word whose glyphs stand further apart than their size is set
        // with spaces between its letters (「純　資　産　合　計」 spread
        // across its cell), not solid.
        let tracked = c.words.iter().zip(&words).any(|(&id, b)| {
            let n = page.words[id].text.chars().filter(|c| !c.is_whitespace()).count() as f32;
            let (along, across) = (b[axis + 2] - b[axis], b[3 - axis] - b[1 - axis]);
            n >= 2. && along > n * across * 1.05
        });
        if let Some((em, mut lines)) = lines(bounds, &words, axis) {
            if tracked {
                lines.iter_mut().for_each(|l| l.2 = false);
            }
            keys.push(((c.row, c.col), infer(bounds, &words, axis)));
            cells.push((bounds, em, lines));
        }
    }
    let alignments = keys.iter().map(|k| k.1).collect::<Vec<_>>();
    let indented = indented(&alignments, &cells, axis);
    keys.iter()
        .zip(indented)
        .filter_map(|(&(key, alignment), indented)| Some((key, alignment?)).filter(|_| !indented))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_anchors_work_in_both_writing_axes_under_translation_and_scaling() {
        for (word, expected) in [
            ([4., 12., 28., 20.], Alignment::Left),
            ([38., 12., 62., 20.], Alignment::Center),
            ([72., 12., 96., 20.], Alignment::Right),
        ] {
            for axis in [0, 1] {
                for (scale, dx, dy) in [(0.5, 30., 40.), (1., 0., 0.), (2., 150., 70.)] {
                    let transform = |mut b: [f32; 4]| {
                        if axis == 1 {
                            b.swap(0, 1);
                            b.swap(2, 3);
                        }
                        [
                            b[0] * scale + dx,
                            b[1] * scale + dy,
                            b[2] * scale + dx,
                            b[3] * scale + dy,
                        ]
                    };
                    assert_eq!(
                        infer(transform([0., 0., 100., 40.]), &[transform(word)], axis),
                        Some(expected)
                    );
                }
            }
        }
    }
    #[test]
    fn wrapped_ambiguous_and_outside_lines_do_not_supply_alignment() {
        let c = [0., 0., 100., 50.];
        for words in [
            vec![],
            vec![[4., 12., 96., 20.]],
            vec![[20., 12., 70., 20.]],
            vec![[38., 12., 62., 20.], [4., 24., 28., 32.]],
            vec![[-10., 12., 62., 20.]],
            vec![[38., 12., f32::NAN, 20.]],
        ] {
            assert_eq!(infer(c, &words, 0), None);
        }
    }

    /// Judge the cells of one column as `source` does: each cell's own
    /// anchor, then the column's outline.
    fn judge(cells: &[([f32; 4], Vec<[f32; 4]>)]) -> Vec<Option<Alignment>> {
        let own = cells.iter().map(|(c, w)| infer(*c, w, 0)).collect::<Vec<_>>();
        let measured = cells.iter().map(|(c, w)| {
            let (em, lines) = lines(*c, w, 0).unwrap();
            (*c, em, lines)
        });
        let indented = indented(&own, &measured.collect::<Vec<_>>(), 0);
        own.into_iter().zip(indented).map(|(a, i)| a.filter(|_| !i)).collect()
    }

    #[test]
    fn a_label_one_character_in_continues_its_column_outline_and_is_not_centred() {
        // A 63pt column of 8pt type: the parent label sits 3.5pt in, its
        // children one character further in. A five-character child is as
        // far from both edges; a six-character child wraps from the same
        // place.
        let row = |i: f32, h: f32| [69.5, i * 20., 132.5, i * 20. + h];
        let word = |i: f32, x0: f32, x1: f32, line: f32| [x0, i * 20. + 4. + line * 8., x1, i * 20. + 12. + line * 8.];
        let cells = vec![
            (row(0., 18.), vec![word(0., 73., 113., 0.)]),
            (row(1., 18.), vec![word(1., 81., 121., 0.)]),
            (row(2., 18.), vec![word(2., 81., 121., 0.)]),
            (row(3., 26.), vec![word(3., 81., 129., 0.), word(3., 81., 129., 1.)]),
        ];
        assert_eq!(infer(cells[1].0, &cells[1].1, 0), Some(Alignment::Center));
        assert_eq!(judge(&cells), [Some(Alignment::Left), None, None, None]);
    }

    #[test]
    fn a_centred_heading_and_children_of_one_length_stay_centred() {
        let row = |i: f32| [241., i * 20., 353., i * 20. + 18.];
        let word = |i: f32, x0: f32, x1: f32| [x0, i * 20. + 4., x1, i * 20. + 12.];
        // A heading centred under a centred column title starts where the
        // column's two-character indents start.
        let heading = vec![
            (row(0.), vec![word(0., 285., 309.)]),
            (row(1.), vec![word(1., 261., 333.)]),
            (row(2.), vec![word(2., 245., 269.)]),
            (row(3.), vec![word(3., 261., 301.)]),
        ];
        assert_eq!(judge(&heading)[1], Some(Alignment::Center));
        // Children of one length after their parent: no line of another
        // length starts with them, so they may be centred.
        let row = |i: f32| [69.5, i * 20., 132.5, i * 20. + 18.];
        let word = |i: f32, x0: f32, x1: f32| [x0, i * 20. + 4., x1, i * 20. + 12.];
        let children = vec![
            (row(0.), vec![word(0., 73., 113.)]),
            (row(1.), vec![word(1., 81., 121.)]),
            (row(2.), vec![word(2., 81., 121.)]),
        ];
        assert_eq!(judge(&children), [Some(Alignment::Left), Some(Alignment::Center), Some(Alignment::Center)]);
    }
}
