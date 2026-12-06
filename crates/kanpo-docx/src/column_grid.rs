//! The column grid of a table set in vertical writing.
//!
//! The parser turns such a table: its rows are the page's vertical strips
//! from right to left and its columns run down the page, so the rules
//! between its columns are the horizontal ones and their positions are the
//! cells' `y` bounds. Word writes the cell text along the column width, the
//! direction the page writes it along the column's height, so a column's
//! share of the table width is its share of the printed height.
//!
//! Word gives a table another width than the page does and its own cell
//! margins. Where its columns still hold every printed line, the cells
//! break as printed. Where they do not, the grid is fitted to the printed
//! lines ([`fitted`]): each column keeps the characters of its longest
//! line, the columns a cell spans keep its longest line together, and only
//! the room beyond them is scaled, for tables read across the page too.
//! Where the width cannot hold the lines at all, the printed shares are
//! used only when they make the table no longer than equal shares do.
use super::{column_edges, scale_columns, supports_prefix, Layout};
use kanpo_parser::{
    model::NestedTable,
    trace::{PageTrace, Table},
};
use kanpo_pdf::rules::HRule;

/// The bounds of the columns of `source` down the page, when every cell
/// gives the same bounds for its columns.
fn edges_down_the_page(source: &Table) -> Option<Vec<f32>> {
    let mut turned = source.clone();
    for c in &mut turned.cells {
        c.x0 = c.y0;
        c.x1 = c.y1;
    }
    column_edges(&turned)
}

/// Whether the page draws a rule at height `y` all the way from `x0` to
/// `x1`, in one stroke or in pieces that meet.
fn drawn(rules: &[HRule], y: f32, x0: f32, x1: f32) -> bool {
    let mut pieces = rules.iter().filter(|h| (h.y - y).abs() <= 1.).collect::<Vec<_>>();
    pieces.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let mut reach = x0 + 1.;
    for h in pieces {
        if h.x0 <= reach + 0.5 {
            reach = reach.max(h.x1);
        }
    }
    reach >= x1 - 1.
}

/// Whether the page draws a rule within `near` of height `y` over `x0` to
/// `x1`, less `near` at both ends.
fn drawn_near(rules: &[HRule], y: f32, near: f32, x0: f32, x1: f32) -> bool {
    let at = rules.iter().filter(|h| (h.y - y).abs() <= near).copied().collect::<Vec<_>>();
    drawn(&at, y, x0 + near, x1 - near)
}

/// How far a bound the parser gives a table may stand from the rule it
/// names: the parser sets a bound between the table's own rule and the
/// dashed frame drawn two points outside it, at a third of the way from
/// either.
const FRAME_PULL: f32 = 1.5;

/// The column bounds of `source` where each is a rule the page draws along
/// every cell it bounds. A table cut at the end of its tier has an end no
/// rule closes: the cut is not the place of a column rule.
fn ruled_edges(source: &Table, rules: &[HRule]) -> Option<Vec<f32>> {
    let edges = edges_down_the_page(source)?;
    source
        .cells
        .iter()
        .all(|c| drawn(rules, c.y0, c.x0, c.x1) && drawn(rules, c.y1, c.x0, c.x1))
        .then_some(edges)
}

/// The column bounds of `source`, each moved to the one rule the page draws
/// along its cells within [`FRAME_PULL`] of it. Of two such rules at the
/// first or last bound, the frame is the outer and the table's own the
/// inner one. `None` when a bound has no such rule, or an inner bound two.
fn rules_at_edges(source: &Table, rules: &[HRule]) -> Option<Vec<f32>> {
    let edges = edges_down_the_page(source)?;
    let last = edges.len() - 1;
    let moved = edges
        .iter()
        .enumerate()
        .map(|(k, &edge)| {
            let mut found: Vec<f32> = vec![];
            for h in rules.iter().filter(|h| (h.y - edge).abs() <= FRAME_PULL) {
                if found.iter().all(|y| (y - h.y).abs() > 0.3)
                    && source
                        .cells
                        .iter()
                        .filter(|c| c.col == k || c.col + c.colspan == k)
                        .all(|c| drawn_near(rules, h.y, 0.3, c.x0 + FRAME_PULL, c.x1 - FRAME_PULL))
                {
                    found.push(h.y);
                }
            }
            match &found[..] {
                &[y] => Some(y),
                [_, _, ..] if k == 0 => found.into_iter().reduce(f32::max),
                [_, _, ..] if k == last => found.into_iter().reduce(f32::min),
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    moved.windows(2).all(|p| p[1] > p[0]).then_some(moved)
}

/// The column bounds of a box of one row with a cell broken at the foot of
/// its tier, which goes on at the head of the next line (the line to the
/// left). Either the last cell is broken: the cells before it stand in one
/// line between rules, it begins at the rule that ends them, runs to the
/// foot of the column with no rule to close it, and ends at the first rule
/// the page draws across the next line. Or the first cell is: it begins at
/// the last rule across its line, and goes on from the head of the next
/// line, with no rule before the one that begins the other cells there.
/// The broken cell is as long as its two pieces together, so the bounds
/// are given as if the box stood in one line.
///
/// Returned with the column of the broken cell. The parser bounds that
/// cell by both lines and the whole column, which are not rules: its
/// length counts only with a closed box as long ([`closed_box`]).
fn broken_box_edges(source: &Table, rules: &[HRule]) -> Option<(Vec<f32>, usize)> {
    if source.rows != 1 || source.cols < 2 || source.cells.len() != source.cols {
        return None;
    }
    let mut cells = source.cells.iter().collect::<Vec<_>>();
    cells.sort_by_key(|c| c.col);
    if cells.iter().enumerate().any(|(i, c)| c.col != i || c.colspan != 1) {
        return None;
    }
    let same = |a: f32, b: f32| (a - b).abs() <= 1.;
    // Cells that stand in one line, each between rules, one after another.
    let in_line = |whole: &[&kanpo_parser::trace::TableCell]| {
        whole.iter().all(|c| same(c.x0, whole[0].x0) && same(c.x1, whole[0].x1) && drawn(rules, c.y0, c.x0, c.x1) && drawn(rules, c.y1, c.x0, c.x1))
            && whole.windows(2).all(|p| same(p[0].y1, p[1].y0))
    };
    // The rules across the line from `x0` to `x1` between heights `y0` and `y1`.
    let across = |x0: f32, x1: f32, y0: f32, y1: f32| {
        rules.iter().filter(move |h| h.y > y0 + 1. && h.y < y1 - 1. && h.x0 >= x0 - 1. && h.x1 <= x1 + 1. && h.x1 - h.x0 >= 0.8 * (x1 - x0)).map(|h| h.y)
    };
    let (last, before) = cells.split_last()?;
    let (first, after) = cells.split_first()?;
    let (edges, broken) = if in_line(before) && same(last.x1, before[0].x1) && last.x0 < before[0].x0 - 1. && last.y0 < before[0].y0 {
        let divider = before[before.len() - 1].y1;
        // Nothing closes the first piece before the foot of the column.
        if last.y1 <= divider || across(before[0].x0, before[0].x1, divider, last.y1 + 2.).next().is_some() {
            return None;
        }
        let end = across(last.x0, before[0].x0, last.y0, last.y1).reduce(f32::min)?;
        let mut edges = before.iter().map(|c| c.y0).collect::<Vec<_>>();
        edges.extend([divider, divider + (last.y1 - divider) + (end - last.y0)]);
        (edges, source.cols - 1)
    } else if in_line(after) && same(first.x0, after[0].x0) && first.x1 > after[0].x1 + 1. && first.y1 > after[after.len() - 1].y1 {
        let divider = after[0].y0;
        // Nothing begins the second piece after the head of the column.
        if first.y0 >= divider || across(after[0].x0, after[0].x1, first.y0 - 2., divider).next().is_some() {
            return None;
        }
        let start = across(after[0].x1, first.x1, first.y0, first.y1).reduce(f32::max)?;
        let mut edges = vec![divider - (first.y1 - start) - (divider - first.y0), divider];
        edges.extend(after.iter().map(|c| c.y1));
        (edges, 0)
    } else {
        return None;
    };
    edges.windows(2).all(|p| p[1] > p[0]).then_some((edges, broken))
}

/// Whether the document prints a closed box of one row and `cols` cells
/// whose cell `col` is `length` long, to a point (`pages` with the
/// `drawn_on` rules of each).
fn closed_box(pages: &[PageTrace], drawn_on: &[Vec<HRule>], cols: usize, col: usize, length: f32) -> bool {
    pages.iter().zip(drawn_on).any(|(page, rules)| {
        page.regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).any(|other| {
            other.rows == 1 && other.cols == cols && ruled_edges(other, rules).is_some_and(|e| (e[col + 1] - e[col] - length).abs() <= 1.)
        })
    })
}

/// The longest printed line of a column's own cells and the size of the
/// glyphs most of its text is set in.
#[derive(Clone, Copy, Debug)]
pub(super) struct Printed {
    line: f32,
    em: f32,
}

/// The printed lines of a table: per column, those of its own cells
/// (`None` for a column without text of its own), and those of each cell
/// across more than one column, with the columns it spans.
#[derive(Clone, Debug)]
pub(super) struct Lines {
    columns: Vec<Option<Printed>>,
    spans: Vec<(std::ops::Range<usize>, Printed)>,
}

impl Lines {
    pub(super) fn len(&self) -> usize {
        self.columns.len()
    }

    /// The lines of the columns' own cells only. A grid is fitted to these
    /// where it cannot hold the lines of the spanning cells as well.
    fn own(&self) -> Lines {
        Lines { columns: self.columns.clone(), spans: vec![] }
    }
}

/// The printed lines of `source` from the glyphs the page sets along `axis`
/// (0 across the page, 1 down it). `body` is the size of the document's
/// text in points, 0 when unknown. Nothing is known when a glyph of a
/// column's own cells has no original bounds; a spanning cell with such a
/// glyph is left out.
///
/// The line of a column is as long as the page prints it, from its first
/// glyph to its last. A cell across columns, often a heading spaced out
/// over them (「区　　　分」), needs only the length of its words on the
/// line, without the space the page puts between them.
fn printed_columns(source: &Table, page: &PageTrace, axis: usize, body: f32) -> Option<Lines> {
    // The longest line of a cell from its first glyph to its last, the
    // length of its words in its longest line, and the size and length of
    // each of its words.
    let cell_lines = |c: &kanpo_parser::trace::TableCell| -> Option<(f32, f32, Vec<(f32, f32)>)> {
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        let mut sizes = vec![];
        // Each word's place across the line and its length along it.
        let mut placed = vec![];
        for w in c.words.iter().filter_map(|id| page.words.get(*id)).filter(|w| !w.text.trim().is_empty()) {
            let b = page.original_glyph_bounds(w.id)?;
            top = top.min(b[axis]);
            bottom = bottom.max(b[axis + 2]);
            // A word set sideways in its line (「MHz」 in vertical writing)
            // is as wide as its letters together and one glyph long.
            let (across, along) = (b[3 - axis] - b[1 - axis], b[axis + 2] - b[axis]);
            sizes.push((across.min(along), across.max(along)));
            placed.push((b[1 - axis], b[3 - axis], along));
        }
        // Words on one line overlap across it by more than half.
        placed.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut words, mut longest, mut line) = (0f32, 0f32, (f32::MIN, f32::MIN));
        for &(from, to, along) in &placed {
            if from < line.1 - 0.5 * (to - from).min(line.1 - line.0) {
                line.1 = line.1.max(to);
                words += along;
            } else {
                line = (from, to);
                words = along;
            }
            longest = longest.max(words);
        }
        Some(((bottom - top).max(0.), longest, sizes))
    };
    let mut lines = vec![0f32; source.cols];
    // Per column, the size and length of each of its words.
    let mut sizes = vec![vec![]; source.cols];
    let mut spans = vec![];
    for c in &source.cells {
        if c.colspan == 1 {
            let (line, _, own) = cell_lines(c)?;
            *lines.get_mut(c.col)? = lines.get(c.col)?.max(line);
            sizes.get_mut(c.col)?.extend(own);
        } else if let Some((_, words, own)) = cell_lines(c).filter(|(_, words, _)| *words > 0.) {
            spans.push((c.col..c.col + c.colspan, words, own));
        }
    }
    // The box of a glyph is up to a tenth taller than its em in some
    // fonts, and differs between them: columns set in about the size of
    // the table's text are set in that size, and text of about the
    // document's size in that.
    let table = crate::indents::body_em(sizes.iter().flatten().copied());
    let like = |em: f32, to: f32| if to > 0. && (em - to).abs() <= 0.1 * to { to } else { em };
    let printed = |line: f32, sizes: Vec<(f32, f32)>| {
        let em = like(like(crate::indents::body_em(sizes.into_iter())?, table?), body);
        Some(Printed { line, em }).filter(|p| p.line > 0. && p.em > 0.)
    };
    Some(Lines {
        columns: lines.into_iter().zip(sizes).map(|(line, sizes)| printed(line, sizes)).collect(),
        spans: spans
            .into_iter()
            .filter(|(cols, ..)| cols.end <= source.cols)
            .filter_map(|(cols, line, sizes)| Some((cols, printed(line, sizes)?)))
            .collect(),
    })
}

/// Per column and per spanned range of columns, the longest line and
/// largest glyph any of `tables` prints.
fn longest(tables: &[Lines]) -> Lines {
    let cols = tables.iter().map(Lines::len).max().unwrap_or(0);
    let wider = |a: Printed, b: Printed| Printed { line: a.line.max(b.line), em: a.em.max(b.em) };
    let mut spans: Vec<(std::ops::Range<usize>, Printed)> = vec![];
    for (cols, p) in tables.iter().flat_map(|t| &t.spans) {
        match spans.iter_mut().find(|(c, _)| c == cols) {
            Some((_, q)) => *q = wider(*q, *p),
            None => spans.push((cols.clone(), *p)),
        }
    }
    Lines {
        columns: (0..cols).map(|c| tables.iter().filter_map(|t| *t.columns.get(c)?).reduce(wider)).collect(),
        spans: spans.into_iter().filter(|(c, _)| c.end <= cols).collect(),
    }
}

/// The printed lines of the columns of `t` along `axis`, over the original
/// tables that open it and, down the page, its later fragments.
pub(super) fn printed(layout: &Layout<'_>, t: &NestedTable, axis: usize) -> Option<Lines> {
    let mut tables = vec![];
    for page in layout.pages? {
        for source in page.regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).filter(|s| supports_prefix(s, t)) {
            let along = if column_edges(source).is_some() { 0 } else { 1 };
            if along == axis {
                tables.push(printed_columns(source, page, axis, layout.em.get())?);
            }
        }
    }
    // A header set on the grid of its next page prints its lines in the
    // columns of that grid too.
    if let Some((header, page, along)) = layout.origin_on_grid(t).filter(|o| o.2 == axis) {
        tables.push(printed_columns(&header, page, along, layout.em.get())?);
    }
    if axis == 1 {
        for (start, source, page, along) in layout.fragments(t) {
            if start > 0 && along == 1 && edges_down_the_page(source).is_some() {
                tables.push(printed_columns(source, page, 1, layout.em.get())?);
            }
        }
    }
    (!tables.is_empty()).then(|| longest(&tables))
}

/// The least margin a fitted grid leaves at the sides of a cell, in twips:
/// a point and a half. With less, the text touches the rules, where the
/// page leaves it about four points.
const LEAST_MARGIN: usize = 30;

/// The characters of a column's longest printed line. A line that ends
/// half a character past a whole one ends in punctuation hung outside the
/// measure, as Word hangs it.
fn characters(p: Printed) -> f32 {
    (p.line / p.em - 0.05).round()
}

/// The twips a column's longest printed line takes in Word.
fn needed(p: Printed) -> f32 {
    characters(p) * p.em * 20.
}

/// A grid of `width` for columns printed between `edges` (in points) that
/// holds, in every column, the longest line the page prints in it, where a
/// grid in the printed shares would not: Word gives the table another
/// width than the page, and a column a few points narrower loses a
/// character of every line. A cell across columns needs its line in them
/// together; what its line needs beyond theirs is taken from the room the
/// page gives each of them, as the page sets that line in that room. The
/// room a column has beyond what it needs is what the page gives it too,
/// and only that room is scaled, alike in every column. `None` when the
/// page itself gives a column or cell less than its line, when `width`
/// leaves the cells less than [`LEAST_MARGIN`] at their sides, or when it
/// is no narrower than the page.
fn fitted(edges: &[f32], printed: &Lines, width: usize) -> Option<Vec<usize>> {
    let widths = edges.windows(2).map(|b| (b[1] - b[0]) * 20.).collect::<Vec<_>>();
    // Whether every line in `lines` leaves the least margin at both sides.
    let roomy = |lines: &Lines, grid: &[usize]| left(lines, grid).reduce(f32::min).is_some_and(|l| l >= (2 * LEAST_MARGIN) as f32);
    let own = printed.columns.iter().map(|p| p.map_or(0., needed)).collect::<Vec<_>>();
    // Spanning cells that the columns fitted to their own lines hold take
    // nothing from them.
    if let Some(grid) = scaled(&widths, &own, width).filter(|g| roomy(printed, g)) {
        return Some(grid);
    }
    let mut own = own;
    for (cols, p) in &printed.spans {
        let (page, have) = (widths.get(cols.clone())?, own.get(cols.clone())?);
        let short = needed(*p) - have.iter().sum::<f32>();
        if needed(*p) > page.iter().sum::<f32>() + 0.5 {
            return None;
        }
        let rooms = page.iter().zip(have).map(|(w, n)| (w - n).max(0.)).collect::<Vec<_>>();
        let total = rooms.iter().sum::<f32>();
        if short > 0. && total > 0. {
            for (n, room) in own[cols.clone()].iter_mut().zip(rooms) {
                *n += short * room / total;
            }
        }
    }
    scaled(&widths, &own, width).filter(|g| roomy(printed, g))
}

/// Columns of `widths` twips on the page, each needing `own` of them, in a
/// grid of `width` that keeps what each needs and scales the room beyond.
/// `None` when the page gives a column less than it needs, or when `width`
/// is no narrower than the page.
fn scaled(widths: &[f32], own: &[f32], width: usize) -> Option<Vec<usize>> {
    // Columns the page prints alike (to half a point) come out alike: each
    // keeps the longest line of any of them, and so the same room.
    let alike = |w: f32| widths.iter().zip(own).filter(|(v, _)| (*v - w).abs() <= 10.).map(|(_, n)| *n).fold(0f32, f32::max);
    let mut need = vec![];
    let mut room = vec![];
    for &printed_width in widths {
        let own = alike(printed_width);
        if own > printed_width + 0.5 {
            return None;
        }
        need.push(own);
        room.push((printed_width - own).max(0.));
    }
    let (needs, rooms) = (need.iter().sum::<f32>(), room.iter().sum::<f32>());
    let spare = width as f32 - needs;
    if rooms <= 0. || spare >= rooms {
        return None;
    }
    // Columns printed alike come out alike: each is rounded by itself and
    // the one with the most room takes what the rounding leaves over.
    let mut grid = need.iter().zip(&room).map(|(need, room)| (need + room * spare / rooms).round() as usize).collect::<Vec<_>>();
    let roomiest = (0..grid.len()).max_by(|&a, &b| room[a].total_cmp(&room[b]))?;
    grid[roomiest] = (grid[roomiest] + width).checked_sub(grid.iter().sum())?;
    (!grid.contains(&0)).then_some(grid)
}

/// What each column and spanning cell of `grid` leaves beside the longest
/// line the page prints in it, in twips.
fn left<'p>(printed: &'p Lines, grid: &'p [usize]) -> impl Iterator<Item = f32> + 'p {
    let columns = printed.columns.iter().zip(grid).filter_map(|(p, &w)| Some(w as f32 - needed((*p)?)));
    let spans = printed.spans.iter().filter_map(|(cols, p)| Some(grid.get(cols.clone())?.iter().sum::<usize>() as f32 - needed(*p)));
    columns.chain(spans)
}

/// The side margin of the cells of a table with columns `grid`, where the
/// margin the page shows (`given`, or Word's own when `None`) would cost a
/// column a character of its longest printed line: the widest margin with
/// which every column holds its line, when that is [`LEAST_MARGIN`] or
/// more. `given` otherwise.
pub(super) fn margin(printed: &Lines, grid: &[usize], given: Option<usize>) -> Option<usize> {
    let wanted = given.unwrap_or(DEFAULT_MARGIN);
    for lines in [printed, &printed.own()] {
        if holds(lines, grid, wanted) {
            return given;
        }
        let Some(most) = left(lines, grid).reduce(f32::min).map(|l| (l / 2.).floor()) else { continue };
        let margin = (most as usize).min(wanted);
        if most >= LEAST_MARGIN as f32 && holds(lines, grid, margin) {
            return Some(margin);
        }
    }
    given
}

/// The grid of a table whose originals give `grid` in the printed shares of
/// `edges`: that grid where its columns hold their printed lines, else one
/// [`fitted`] to them.
pub(super) fn holding(layout: &Layout<'_>, t: &NestedTable, edges: &[f32], grid: Vec<usize>, width: usize) -> Vec<usize> {
    let Some(printed) = printed(layout, t, 0).or_else(|| printed(layout, t, 1)).filter(|p| p.len() == grid.len()) else { return grid };
    let margin = layout.padding(t, width).unwrap_or(DEFAULT_MARGIN);
    for lines in [&printed, &printed.own()] {
        if holds(lines, &grid, margin) {
            return grid;
        }
        if let Some(fit) = fitted(edges, lines, width) {
            return fit;
        }
    }
    grid
}

/// The characters of size `em` Word sets to the line in a cell `width`
/// twips wide with `margin` at both sides.
fn held(width: usize, margin: usize, em: f32) -> f32 {
    (width.saturating_sub(2 * margin) as f32 / 20. / em + 1e-3).floor()
}

/// Whether every column and spanning cell of `grid` holds the longest line
/// the page prints in it.
fn holds(printed: &Lines, grid: &[usize], margin: usize) -> bool {
    let holding = |w: usize, p: Printed| held(w, margin, p.em) >= characters(p);
    printed.columns.iter().zip(grid).all(|(p, &w)| p.is_none_or(|p| holding(w, p)))
        && printed.spans.iter().all(|(cols, p)| grid.get(cols.clone()).is_some_and(|g| holding(g.iter().sum(), *p)))
}

/// The lines the rows of `t` take in columns of `grid`: a paragraph of a
/// cell takes its characters over the characters the cell holds to the line
/// (a Latin letter or digit set in half a character), a row is as long as
/// its longest cell, and the rows a cell spans are together as long as it.
/// `ems` are the glyph sizes of the columns; a column the page sets no text
/// of its own in takes the largest of the table. Nothing is known for a
/// cell that holds a table.
fn lines(t: &NestedTable, ems: &[Option<f32>], grid: &[usize], margin: usize) -> Option<f32> {
    let largest = ems.iter().flatten().copied().reduce(f32::max)?;
    let mut rows = vec![1f32; t.rows.len()];
    let mut spanning = vec![];
    for (r, row) in t.rows.iter().enumerate() {
        for (c, runs) in row.iter().enumerate() {
            if runs.iter().any(|r| r.table.is_some()) {
                return None;
            }
            let text = runs.iter().map(|r| r.text.as_str()).collect::<String>();
            if text.trim().is_empty() {
                continue;
            }
            let merge = t.merges.iter().find(|m| m.row == r && m.col == c);
            let (down, across) = merge.map_or((1, 1), |m| (m.rowspan.max(1), m.colspan.max(1)));
            let em = ems.get(c..c + across)?.iter().flatten().copied().reduce(f32::max).unwrap_or(largest);
            let held = held(grid.get(c..c + across)?.iter().sum(), margin, em);
            if held < 1. {
                return Some(f32::INFINITY);
            }
            let cell = text
                .split('\n')
                .map(|p| p.chars().map(|c| if c.is_ascii() { 0.5 } else { 1. }).sum::<f32>())
                .map(|n| (n / held).ceil().max(1.))
                .sum::<f32>();
            if down == 1 {
                rows[r] = rows[r].max(cell);
            } else {
                spanning.push((r, (r + down).min(t.rows.len()), cell));
            }
        }
    }
    for (from, to, cell) in spanning {
        let short = cell - rows[from..to].iter().sum::<f32>();
        if short > 0. {
            rows[to - 1] += short;
        }
    }
    Some(rows.iter().sum())
}

/// The side margin Word gives the cells of a table that declares none.
const DEFAULT_MARGIN: usize = 108;

/// The grid of `t` from the column rules of its original tables, scaled to
/// `width`. Every original that opens `t` must draw the rules of all its
/// columns, and those and every later fragment of `t` whose columns are
/// known must agree on the grid.
pub(super) fn columns(layout: &Layout<'_>, t: &NestedTable, width: usize) -> Option<Vec<usize>> {
    let pages = layout.pages?;
    let rules = layout.rules.borrow();
    // Per original: its bounds as the parser gives them, where they stand
    // on rules or the original is a later fragment, and moved to the rules.
    let mut bounds = vec![];
    let mut printed = vec![];
    for (i, page) in pages.iter().enumerate() {
        for source in page
            .regions
            .iter()
            .flat_map(|r| &r.lines)
            .filter_map(|l| l.table.as_ref())
            .filter(|source| supports_prefix(source, t))
        {
            let rules = rules.get(i)?;
            let found = (ruled_edges(source, rules).or_else(|| {
                let (edges, col) = broken_box_edges(source, rules)?;
                closed_box(pages, &layout.rules.borrow(), source.cols, col, edges[col + 1] - edges[col]).then_some(edges)
            }), rules_at_edges(source, rules));
            if found.0.is_none() && found.1.is_none() {
                return None;
            }
            bounds.push(found);
            printed.push(printed_columns(source, page, 1, layout.em.get())?);
        }
    }
    for (start, source, page, axis) in layout.fragments(t) {
        if start > 0 && axis == 1 {
            if let Some(edges) = edges_down_the_page(source) {
                let moved = pages.iter().position(|p| std::ptr::eq(p, page)).and_then(|i| rules_at_edges(source, rules.get(i)?));
                bounds.push((Some(edges), moved));
                printed.push(printed_columns(source, page, 1, layout.em.get())?);
            }
        }
    }
    // The originals agree on the grid as the parser bounds them, or else
    // all at the rules themselves.
    let agreed = |grids: Vec<Vec<usize>>| grids.first().filter(|first| grids.iter().all(|g| g == *first)).cloned();
    let given = bounds.iter().map(|(given, moved)| scale_columns(given.as_ref().or(moved.as_ref())?, width)).collect::<Option<Vec<_>>>()?;
    let (grid, edges) = match agreed(given) {
        Some(grid) => (grid, bounds[0].0.as_ref().or(bounds[0].1.as_ref())?),
        None => (agreed(bounds.iter().map(|(_, moved)| scale_columns(moved.as_ref()?, width)).collect::<Option<Vec<_>>>()?)?, bounds[0].1.as_ref()?),
    };
    let margin = layout.padding(t, width).unwrap_or(DEFAULT_MARGIN);
    let own = printed.iter().map(Lines::own).collect::<Vec<_>>();
    for printed in [&printed, &own] {
        if printed.iter().all(|p| holds(p, &grid, margin)) {
            return Some(grid);
        }
        if let Some(grid) = fitted(edges, &longest(printed), width) {
            return Some(grid);
        }
    }
    let cols = grid.len();
    let equal = (0..cols).map(|c| width * (c + 1) / cols - width * c / cols).collect::<Vec<_>>();
    let ems = (0..cols)
        .map(|c| printed.iter().filter_map(|p| Some(p.columns.get(c)?.as_ref()?.em)).reduce(f32::max))
        .collect::<Vec<_>>();
    (lines(t, &ems, &grid, margin)? <= lines(t, &ems, &equal, margin)?).then_some(grid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanpo_parser::trace::TableCell;

    /// One vertical strip from x 100 to 130 with an upper column from y 10
    /// to 50 and a lower one from 50 to 120.
    fn strip() -> Table {
        let cell = |col: usize, y0: f32, y1: f32| TableCell {
            row: 0,
            col,
            rowspan: 1,
            colspan: 1,
            x0: 100.,
            x1: 130.,
            y0,
            y1,
            text: "字".into(),
            words: vec![],
        };
        Table { x0: 100., y0: 10., x1: 130., y1: 120., rows: 1, cols: 2, cells: vec![cell(0, 10., 50.), cell(1, 50., 120.)] }
    }

    fn rule(y: f32, x0: f32, x1: f32) -> HRule {
        HRule { y, x0, x1 }
    }

    #[test]
    fn column_bounds_are_the_rules_the_page_draws_along_every_cell() {
        let whole = [rule(10., 100., 130.), rule(50.4, 99.5, 130.5), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &whole), Some(vec![10., 50., 120.]));
        // A rule drawn in pieces that meet is one rule.
        let pieces = [rule(10., 100., 130.), rule(50., 100., 115.), rule(50., 115., 130.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &pieces), Some(vec![10., 50., 120.]));
        // A table cut at the end of its tier: nothing closes its last column.
        assert_eq!(ruled_edges(&strip(), &whole[..2]), None);
        // A rule that stops short of the cell, or leaves a gap, is not its bound.
        let short = [rule(10., 100., 130.), rule(50., 100., 120.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &short), None);
        let gap = [rule(10., 100., 130.), rule(50., 100., 110.), rule(50., 118., 130.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &gap), None);
        // A rule of another table at the same height does not count.
        let elsewhere = [rule(10., 100., 130.), rule(50., 200., 260.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&strip(), &elsewhere), None);
    }

    #[test]
    fn a_column_holds_its_printed_lines_when_it_sets_as_many_characters_to_the_line() {
        // Lines of 4 and 28 characters of 8pt; the third column is empty.
        let printed = Lines { columns: vec![Some(Printed { line: 32., em: 8. }), Some(Printed { line: 224., em: 8. }), None], spans: vec![] };
        assert!(holds(&printed, &[800, 4600, 100], 55));
        // (466 - 84) twips hold two characters of the four.
        assert_eq!(held(466, 42, 8.), 2.);
        assert!(!holds(&printed, &[466, 4600, 100], 42));
        // (4400 - 216) twips hold 26 of the 28.
        assert!(!holds(&printed, &[800, 4400, 100], 108));
    }

    #[test]
    fn a_bound_set_between_a_frame_and_the_table_s_rule_moves_to_the_rule() {
        // The first bound stands at 9.1, between a dashed frame at 8 and
        // the table's own rule at 10; the strip's side is given 1.3 too far
        // out as well.
        let mut pulled = strip();
        for c in &mut pulled.cells {
            c.x1 = 131.3;
        }
        pulled.cells[0].y0 = 8.67;
        let rules = [rule(8., 100., 132.), rule(10., 100., 130.), rule(50., 100., 130.), rule(120., 100., 130.)];
        assert_eq!(ruled_edges(&pulled, &rules), None);
        assert_eq!(rules_at_edges(&pulled, &rules), Some(vec![10., 50., 120.]));
        // Two rules at an inner bound name no one bound.
        let double = [rule(10., 100., 130.), rule(49.4, 100., 130.), rule(50.6, 100., 130.), rule(120., 100., 130.)];
        assert_eq!(rules_at_edges(&strip(), &double), None);
        // No rule within reach of a bound.
        assert_eq!(rules_at_edges(&strip(), &rules[..3]), None);
    }

    #[test]
    fn a_grid_fitted_to_the_printed_lines_scales_only_the_room_beyond_them() {
        // Columns of 32, 64, 64 and 168pt printing lines of 3, 7, 7 and 20
        // characters of 8pt, the last two with hung punctuation.
        let edges = [83.25, 115.25, 179.25, 243.25, 411.25];
        let columns = [24., 56., 60., 164.].map(|line| Some(Printed { line, em: 8. }));
        assert_eq!(columns.map(|p| characters(p.unwrap())), [3., 7., 7., 20.]);
        let printed = Lines { columns: columns.to_vec(), spans: vec![] };
        // In the printed shares 6178 twips cost every column a character.
        assert!(!holds(&printed, &[603, 1205, 1206, 3164], 75));
        let grid = fitted(&edges, &printed, 6178).unwrap();
        assert_eq!(grid, [545, 1185, 1185, 3263]);
        // The margin the page shows (75) is cut to what the columns leave.
        assert_eq!(margin(&printed, &grid, Some(75)), Some(31));
        assert!(holds(&printed, &grid, 31));
        // A margin that costs nothing stays; so does one no cut can help.
        assert_eq!(margin(&printed, &[640, 1280, 1280, 3360], Some(75)), Some(75));
        assert_eq!(margin(&printed, &[400, 1205, 1206, 3164], Some(75)), Some(75));
        // Word's own margin (none declared) is cut the same way.
        assert_eq!(margin(&printed, &grid, None), Some(31));
        // No fit where the lines alone need more than the width, and none
        // needed where Word's table is as wide as the page's.
        assert_eq!(fitted(&edges, &printed, 5930), None);
        assert_eq!(fitted(&edges, &printed, 6560), None);
    }

    #[test]
    fn a_grid_fitted_to_the_printed_lines_holds_the_lines_of_cells_across_columns() {
        // Case 09 p2, 改正後: columns of 104, 64, 64, 48 and 48pt printing
        // lines of 12, 7, 7, 5 and 5 characters of 8pt, and cells across
        // the second and third printing lines of 15.
        let edges = [0., 104., 168., 232., 280., 328.];
        let p = |line: f32| Printed { line, em: 8. };
        let mut printed = Lines { columns: [96., 56., 56., 40., 40.].map(|l| Some(p(l))).to_vec(), spans: vec![] };
        // Fitted to the lines of the columns alone, the two columns hold
        // 14 characters together with the margin left to the others.
        let alone = fitted(&edges, &printed, 6178).unwrap();
        assert_eq!(alone, [2004, 1204, 1204, 884, 882]);
        printed.spans.push((1..3, p(120.)));
        assert!(!holds(&printed, &alone, 41));
        // Their 15 characters are taken from the room the page gives the
        // two columns, alike; the short columns give up room for them.
        let grid = fitted(&edges, &printed, 6178).unwrap();
        assert_eq!(grid, [1985, 1232, 1232, 865, 864]);
        assert_eq!(margin(&printed, &grid, None), Some(32));
        assert!(holds(&printed, &grid, 32));
        // A cell whose line the page does not give room for: no fit to all
        // the lines (the caller then fits the grid to the columns' own).
        printed.spans.push((3..5, p(100.)));
        assert_eq!(fitted(&edges, &printed, 6178), None);
        // The margin of a grid fitted to the columns' own lines is cut as
        // those lines allow, as though the cell were not there.
        assert_eq!(margin(&printed, &alone, None), Some(41));
    }

    #[test]
    fn a_broken_box_is_as_long_as_its_two_pieces() {
        let cell = |col: usize, x0: f32, x1: f32, y0: f32, y1: f32| TableCell { row: 0, col, rowspan: 1, colspan: 1, x0, x1, y0, y1, text: "字".into(), words: vec![] };
        let boxed = |cells: Vec<TableCell>| Table { x0: 0., y0: 0., x1: 0., y1: 0., rows: 1, cols: 2, cells };
        // The second cell runs from its rule at 305.5 to the foot of the
        // column (421) and from its head (61) to the first rule across the
        // next line, at 88.5: 115.5 + 27.5 = 143.
        let last = boxed(vec![cell(0, 231., 264., 193.5, 305.5), cell(1, 195., 264., 61., 421.)]);
        let rules = vec![rule(193.5, 231., 264.), rule(305.5, 231., 264.), rule(88.5, 195., 228.), rule(109.5, 195., 228.)];
        assert_eq!(broken_box_edges(&last, &rules), Some((vec![193.5, 305.5, 448.5], 1)));
        // A rule that closes the first piece: the box is not broken there.
        let mut shut = rules.clone();
        shut.push(rule(400., 231., 264.));
        assert_eq!(broken_box_edges(&last, &shut), None);
        // A rule of the line after the next does not end the cell.
        let further = vec![rule(193.5, 231., 264.), rule(305.5, 231., 264.), rule(88.5, 160., 193.)];
        assert_eq!(broken_box_edges(&last, &further), None);
        // The first cell runs from its rule at 401.5 to the foot (421) and
        // from the head (61) to the rule that begins the second at 153.
        let first = boxed(vec![cell(0, 201., 354., 61., 421.), cell(1, 201., 274., 153., 296.5)]);
        let rules = vec![rule(401.5, 281., 354.), rule(153., 201., 274.), rule(296.5, 201., 274.)];
        assert_eq!(broken_box_edges(&first, &rules), Some((vec![41.5, 153., 296.5], 0)));
        // A closed box is not a broken one.
        let closed = boxed(vec![cell(0, 46., 191., 161.5, 273.5), cell(1, 46., 191., 273.5, 416.5)]);
        assert_eq!(broken_box_edges(&closed, &[rule(161.5, 46., 191.), rule(273.5, 46., 191.), rule(416.5, 46., 191.)]), None);
    }

    #[test]
    fn a_table_is_as_long_as_the_longest_cells_of_its_rows() {
        let run = |s: &str| vec![kanpo_parser::model::Run::plain(s)];
        let t = NestedTable {
            rows: vec![vec![run("区分"), run("十二字の文をここに書いておく")], vec![run("一"), run("二字\nAB12")]],
            merges: vec![],
            seams: vec![],
        };
        let ems = [Some(8.), Some(8.)];
        // Two and six characters to the line: 「区分」 on one line beside
        // fourteen characters on three; two paragraphs on a line each.
        assert_eq!(lines(&t, &ems, &[320 + 216, 960 + 216], 108), Some(3. + 2.));
        // One character to the line in the first column: 「区分」 on two.
        assert_eq!(lines(&t, &ems, &[160 + 216, 2240 + 216], 108), Some(2. + 2.));
        // No room for a character.
        assert_eq!(lines(&t, &ems, &[200, 2400], 108), Some(f32::INFINITY));
        // A column without a glyph size of its own takes the table's.
        assert_eq!(lines(&t, &[Some(8.), None], &[536, 1176], 108), Some(3. + 2.));
        assert_eq!(lines(&t, &[None, None], &[536, 1176], 108), None);
        // A cell over both rows that needs eight lines lengthens the last.
        let mut spanning = t.clone();
        spanning.rows[0][0] = run("十四字の文をここに書いておくこと");
        spanning.rows[1][0] = vec![];
        spanning.merges.push(kanpo_parser::model::CellMerge { row: 0, col: 0, rowspan: 2, colspan: 1 });
        assert_eq!(lines(&spanning, &ems, &[536, 1176], 108), Some(3. + 2. + 3.));
    }
}
