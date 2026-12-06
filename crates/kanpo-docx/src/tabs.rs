//! Columns of an unruled list written with tabs (D25). Where consecutive
//! lines of a region set their fields in columns whose edges line up on the
//! page (薬価基準の品名・規格単位・薬価, a contents page's page numbers, a
//! list of names), the blank before each column is a tab, and the paragraph
//! gets a tab stop at the measured edge: left where the column's starts line
//! up, right where its ends do, decimal where its decimal points do. A
//! column lines up only when every line of the run agrees, and the run is
//! taken only where whole-character blanks (D3a) could not reproduce it: the
//! blank before some column is no whole number of characters (or wider than
//! the four D3a writes). Anywhere else the blanks stay as D3a writes them.

/// How a column lines up: its starts, its ends or its decimal points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Left,
    Right,
    Decimal,
}

/// The column a blank opens, on the page, along the line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tab {
    pub stop: Stop,
    /// The edge the run's lines share: the column's start, end or decimal
    /// point.
    pub at: f32,
    /// Where the text before the blank ends on this line.
    pub before: f32,
    /// Where the column's text starts and ends on this line, and how many
    /// half-width and full-width characters the text before the blank and
    /// the column's text hold.
    pub start: f32,
    pub end: f32,
    pub chars: [[usize; 2]; 2],
    /// The line's type size, and where it starts.
    pub em: f32,
    pub first: f32,
    /// The field position of the line's first character and its number of
    /// characters: a tab applies only to a Word paragraph that is exactly
    /// this line.
    pub head: usize,
    pub len: usize,
    /// The run of lines the tab belongs to (the gap of its first tab).
    pub run: usize,
}

/// One field of a line along its axis, where its decimal point ends (a
/// 「.」 set as a Word of its own, the next Word starting there), and how
/// many half-width and full-width characters it holds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Segment {
    start: f32,
    end: f32,
    point: Option<f32>,
    chars: [usize; 2],
}

/// One printed line of a region along one axis: each Word's extent along
/// it, whether it is a decimal point and how many half-width and full-width
/// characters it holds, and the blanks written between its Words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub axis: usize,
    pub em: f32,
    pub words: Vec<(f32, f32, bool, [usize; 2])>,
    /// `(k, gap, spaces, parts)`: the blank between Words `k` and `k + 1`,
    /// the gap written for it, its whole characters, and whether it parts
    /// two fields of the line (measured between Words that show the line's
    /// axis) rather than letters spread apart.
    pub blanks: Vec<(usize, usize, usize, bool)>,
    /// The field position of the line's first character and its number of
    /// characters, and whether the line is a Word paragraph of its own (only
    /// such a line can take tab stops).
    pub head: usize,
    pub len: usize,
    pub own: bool,
}

impl Line {
    /// A line that stands across every column: it parts the lines before it
    /// from those after it.
    pub(crate) fn barrier() -> Self {
        Line { axis: 0, em: 0., words: vec![(f32::NEG_INFINITY, f32::INFINITY, false, [0, 0])], blanks: vec![], head: 0, len: 0, own: false }
    }
    /// The line cut into fields after Words `cuts`.
    fn segments(&self, cuts: &[usize]) -> Vec<Segment> {
        let bounds = std::iter::once(0).chain(cuts.iter().map(|k| k + 1)).chain([self.words.len()]).collect::<Vec<_>>();
        bounds
            .windows(2)
            .map(|b| {
                let part = &self.words[b[0]..b[1]];
                Segment {
                    start: part.iter().map(|w| w.0).fold(f32::INFINITY, f32::min),
                    end: part.iter().map(|w| w.1).fold(f32::NEG_INFINITY, f32::max),
                    point: part.windows(2).rev().find(|p| p[0].2).map(|p| p[1].0),
                    chars: part.iter().fold([0, 0], |[n, w], p| [n + p.3[0], w + p.3[1]]),
                }
            })
            .collect()
    }
}

/// A line cut into fields at the blanks that part them: the gap written for
/// each and its whole characters.
struct Row<'a> {
    line: &'a Line,
    segments: Vec<Segment>,
    gaps: Vec<(usize, usize)>,
}

/// Edges closer than this many em line up.
const TOLERANCE: f32 = 0.25;

/// How wide Word may set a half-width character, in em: ＭＳ 明朝 sets
/// digits half an em wide, a font Word or another application puts in its
/// place up to 0.6 em.
const NARROW: f32 = 0.6;

/// How long a field `length` long on the page may be in Word: as long as
/// its characters there ([`NARROW`], one em each full-width), which a
/// printed form set in one glyph (「⑴」 written 「（１）」) or in a narrower
/// face than Word's exceeds.
fn written(length: f32, [narrow, wide]: [usize; 2], em: f32) -> f32 {
    length.max((wide as f32 + NARROW * narrow as f32) * em)
}

/// How column `c` of `rows` lines up, and at which edge (their mean), when
/// every row agrees: ends first (the stop that also lines up decimal
/// amounts of one precision), then decimal points, then starts.
fn edge(rows: &[&Row], c: usize) -> Option<(Stop, f32)> {
    let em = rows.iter().map(|r| r.line.em).fold(f32::INFINITY, f32::min);
    let agree = |edge: &dyn Fn(&Segment) -> Option<f32>| {
        let v = rows.iter().map(|r| edge(&r.segments[c])).collect::<Option<Vec<_>>>()?;
        let (lo, hi) = v.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(l, h), &x| (l.min(x), h.max(x)));
        (hi - lo <= TOLERANCE * em).then(|| v.iter().sum::<f32>() / v.len() as f32)
    };
    agree(&|s| Some(s.end))
        .map(|at| (Stop::Right, at))
        .or_else(|| agree(&|s| s.point).map(|at| (Stop::Decimal, at)))
        .or_else(|| agree(&|s| Some(s.start)).map(|at| (Stop::Left, at)))
}

/// Whether two lines are set along one axis in one type size.
fn alike(a: &Line, b: &Line) -> bool {
    a.axis == b.axis && a.em.max(b.em) <= 1.1 * a.em.min(b.em)
}

/// The gutters between the columns of `rows`: from the furthest end of
/// each column to the nearest start of the next.
fn gutters(rows: &[&Row]) -> Vec<(f32, f32)> {
    (1..rows[0].segments.len())
        .map(|c| {
            let from = rows.iter().map(|r| r.segments[c - 1].end).fold(f32::NEG_INFINITY, f32::max);
            let to = rows.iter().map(|r| r.segments[c].start).fold(f32::INFINITY, f32::min);
            (from, to)
        })
        .collect()
}

/// Whether a Word of `line` stands in a gutter: the columns stop there.
fn crosses(line: &Line, gutters: &[(f32, f32)]) -> bool {
    line.words.iter().any(|w| gutters.iter().any(|&(from, to)| w.0 < to && w.1 > from))
}

/// Whether `rows` set the same fields in columns that line up.
fn columns(rows: &[&Row]) -> Option<Vec<(Stop, f32)>> {
    let first = rows.first()?;
    if rows.iter().any(|r| !alike(r.line, first.line) || r.segments.len() != first.segments.len()) {
        return None;
    }
    (1..first.segments.len()).map(|c| edge(rows, c)).collect()
}

/// Whether the blank before some column of some row is not the whole
/// characters written for it (by more than the tolerance): those blanks
/// cannot line the columns up. A list of names set on the em grid
/// (「岡庭　　明」 over 「岩澤　桂治」) is lined up by its blanks already.
fn inexact(rows: &[&Row]) -> bool {
    rows.iter().any(|r| {
        r.gaps.iter().enumerate().any(|(c, &(_, spaces))| {
            let gap = r.segments[c + 1].start - r.segments[c].end;
            (gap - spaces as f32 * r.line.em).abs() > TOLERANCE * r.line.em
        })
    })
}

/// A line among a run's rows or just before them that is no row itself (a
/// heading over the columns, its letters spread apart: 「規　格　単　位」),
/// cut into the run's columns: each cut is the blank of the line that
/// covers most of the run's gutter between the two columns (more than any
/// other by the tolerance; a heading wider than its column also has blanks
/// between its letters in the gutter), and each field then lines up with its
/// column. `None` where any cut is not unique or any field does not
/// line up.
fn satellite<'a>(line: &'a Line, run: &[&Row], edges: &[(Stop, f32)]) -> Option<Row<'a>> {
    if !line.own || !alike(line, run[0].line) {
        return None;
    }
    let em = line.em.min(run[0].line.em);
    let mut cuts = vec![];
    let mut gaps = vec![];
    for (from, to) in gutters(run) {
        let cover = |k: usize| line.words[k + 1].0.min(to) - line.words[k].1.max(from);
        let mut over = line.blanks.iter().filter(|&&(k, ..)| cover(k) > 0.).collect::<Vec<_>>();
        over.sort_by(|a, b| cover(b.0).total_cmp(&cover(a.0)));
        let &(k, gap, spaces, _) = match over[..] {
            [only] => only,
            [most, next, ..] if cover(most.0) - cover(next.0) > TOLERANCE * em => most,
            _ => return None,
        };
        if cuts.last().is_some_and(|&last| k <= last) {
            return None;
        }
        cuts.push(k);
        gaps.push((gap, spaces));
    }
    let segments = line.segments(&cuts);
    let fits = edges.iter().zip(&segments[1..]).all(|(&(stop, at), s)| {
        let edge = match stop {
            Stop::Left => Some(s.start),
            Stop::Right => Some(s.end),
            Stop::Decimal => s.point,
        };
        edge.is_some_and(|e| (e - at).abs() <= TOLERANCE * em)
    });
    fits.then_some(Row { line, segments, gaps })
}

/// The tabs of the lines of one region, in reading order, keyed by the gap
/// written for each blank. Each maximal run of two rows or more (Word
/// paragraphs of one line cut into fields) whose columns line up, with no
/// line between them standing in a gutter, and that blanks could not line
/// up, gets a tab for every blank between its fields; so does each line
/// among or just before its rows that cuts into the same columns
/// ([`satellite`]).
pub(crate) fn assign(lines: &[Line]) -> Vec<(usize, Tab)> {
    let rows = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let fields = line.blanks.iter().filter(|b| b.3).collect::<Vec<_>>();
            if fields.is_empty() || !line.own {
                return None;
            }
            let cuts = fields.iter().map(|b| b.0).collect::<Vec<_>>();
            Some((i, Row { line, segments: line.segments(&cuts), gaps: fields.iter().map(|b| (b.1, b.2)).collect() }))
        })
        .collect::<Vec<_>>();
    let mut out = vec![];
    let mut push = |r: &Row, edges: &[(Stop, f32)], run: usize| {
        for (c, (&(gap, _), &(stop, at))) in r.gaps.iter().zip(edges).enumerate() {
            let s = r.segments[c + 1];
            let tab = Tab { stop, at, before: r.segments[c].end, start: s.start, end: s.end, chars: [r.segments[c].chars, s.chars], em: r.line.em, first: r.segments[0].start, head: r.line.head, len: r.line.len, run };
            out.push((gap, tab));
        }
    };
    let mut i = 0;
    while i < rows.len() {
        let mut j = i + 1;
        while j < rows.len() {
            let run = rows[i..=j].iter().map(|r| &r.1).collect::<Vec<_>>();
            let between = &lines[rows[j - 1].0 + 1..rows[j].0];
            if columns(&run).is_none() || between.iter().any(|l| crosses(l, &gutters(&run))) {
                break;
            }
            j += 1;
        }
        let run = rows[i..j].iter().map(|r| &r.1).collect::<Vec<_>>();
            if let (true, Some(edges)) = (run.len() >= 2 && inexact(&run), columns(&run)) {
            let id = run[0].gaps[0].0;
            run.iter().for_each(|r| push(r, &edges, id));
            // The lines after the row before the run, up to its last row.
            let from = i.checked_sub(1).map_or(0, |p| rows[p].0 + 1);
            let own = rows[i..j].iter().map(|r| r.0).collect::<Vec<_>>();
            for l in (from..rows[j - 1].0).filter(|l| !own.contains(l)) {
                if let Some(r) = satellite(&lines[l], &run, &edges) {
                    push(&r, &edges, id);
                }
            }
        }
        i = j;
    }
    out
}

/// Where a paragraph's tab stops go, in twips from the start of its text
/// area `width` twips wide: the page measured from the top of the line's
/// column (`top` to `end` on the page), at the writer's `scale`. Where
/// Word's column is narrower than the page's, stops that line up ends keep
/// their distance from the end. `None` unless the line stands inside the
/// column, and every column then still has room after the text before it
/// (half an em at least) and ends inside the area, each field as long as
/// Word may set it ([`written`]).
pub(crate) fn stops(tabs: &[Tab], top: f32, end: f32, width: usize, scale: f32) -> Option<Vec<(Stop, usize)>> {
    let k = 20. * scale;
    let width = width as f32;
    let over = ((end - top) * k - width).max(0.);
    let first = tabs.first()?;
    if first.first < top - TOLERANCE * first.em || tabs.iter().any(|t| t.end > end + TOLERANCE * t.em) {
        return None;
    }
    let mut cursor = (first.first - top) * k + written(first.before - first.first, first.chars[0], first.em) * k;
    let mut out = vec![];
    for t in tabs {
        let wide = written(t.end - t.start, t.chars[1], t.em) * k;
        // Whole twips: an edge the rows share is their mean, a hair off
        // the column end it may stand at.
        let at = ((t.at - top) * k - if t.stop == Stop::Left { 0. } else { over }).round();
        let start = match t.stop {
            Stop::Left => at,
            Stop::Right => at - wide,
            Stop::Decimal => at - (t.at - t.start) * k - (wide - (t.end - t.start) * k),
        };
        if at < 0. || at > width || start < cursor + 0.5 * t.em * k {
            return None;
        }
        cursor = start + wide;
        out.push((t.stop, at.round() as usize));
    }
    (cursor <= width + 0.25 * first.em * k).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of Words `(start, end)` along the axis, its fields parted at
    /// the Words after which `fields` names a blank; other Words of a field
    /// touch.
    fn line(words: &[(f32, f32)], fields: &[usize], head: usize) -> Line {
        Line {
            axis: 0,
            em: 8.,
            words: words.iter().map(|&(a, b)| (a, b, false, [0, 0])).collect(),
            blanks: (0..words.len() - 1)
                .filter(|k| words[k + 1].0 - words[*k].1 >= 4.)
                .map(|k| (k, head * 100 + k, (((words[k + 1].0 - words[k].1) / 8.).round() as usize).clamp(1, 4), fields.contains(&k)))
                .collect(),
            head,
            len: 10,
            own: true,
        }
    }
    fn row(fields: &[(f32, f32)], head: usize) -> Line {
        line(fields, &(0..fields.len() - 1).collect::<Vec<_>>(), head)
    }

    #[test]
    fn a_price_list_lines_up_its_unit_and_price_columns_at_their_ends() {
        // case-10-listed-2 p1: 品名 flush left, 規格単位 and 薬価 set against
        // fixed ends (363.3, 419.3) after names of different lengths, under
        // the letter-spaced heading 「品　名　規　格　単　位　薬　価」.
        let heading = [(115.3, 123.3), (227.3, 235.3), (283.3, 291.3), (307.3, 315.3), (331.3, 339.3), (355.3, 363.3), (395.3, 403.3), (411.3, 419.3)];
        let lines = [
            line(&heading, &[], 0),
            line(&[(401.3, 409.3)], &[], 1),
            row(&[(91.3, 159.3), (327.3, 363.3), (387.3, 419.3)], 2),
            row(&[(91.3, 183.3), (303.3, 363.3), (391.3, 419.3)], 3),
            row(&[(91.3, 229.3), (307.3, 363.3), (383.3, 419.3)], 4),
        ];
        let tabs = assign(&lines);
        assert!(tabs.iter().all(|(_, t)| t.stop == Stop::Right));
        // The heading is cut where its blanks cover the gutters between the
        // columns: before 「規」 and before 「薬」.
        assert_eq!(tabs.iter().filter(|(_, t)| t.head == 0).map(|(g, _)| *g).collect::<Vec<_>>(), [1, 5]);
        // The 注射薬 list's names end at 207.2, short of 「名」: the blanks
        // after 「品」 and after 「規」 reach into the gutter too, but the one
        // before 「規」 covers most of it.
        let shorter = [
            line(&heading, &[], 0),
            row(&[(91.2, 179.2), (315.2, 363.2), (393.2, 419.2)], 2),
            row(&[(91.2, 207.2), (311.2, 363.2), (393.2, 419.2)], 3),
        ];
        let cut = assign(&shorter);
        assert_eq!(cut.iter().filter(|(_, t)| t.head == 0).map(|(g, _)| *g).collect::<Vec<_>>(), [1, 5]);
        assert_eq!(tabs.len(), 8);
        assert!((tabs[0].1.at - 363.3).abs() < 0.01);
        // The column on the page (75.1 to 419.3) is wider than Word's
        // (6498 twips): the ends keep their distance from the column end.
        let own = tabs.iter().filter(|(_, t)| t.head == 3).map(|(_, t)| *t).collect::<Vec<_>>();
        assert_eq!(stops(&own, 75.1, 419.3, 6498, 1.), Some(vec![(Stop::Right, 5378), (Stop::Right, 6498)]));
    }

    #[test]
    fn blanks_that_already_line_up_or_columns_that_do_not_stay_blanks() {
        // Labels of one width and their text: the blank is the same on every
        // line, so whole characters already reproduce it.
        assert!(assign(&[row(&[(10., 34.), (42., 300.)], 0), row(&[(10., 34.), (42., 280.)], 1)]).is_empty());
        // Names on the em grid (「岡庭　　明」 over 「岩澤　桂治」): the
        // blanks differ but are whole characters, which line them up.
        assert!(assign(&[row(&[(10., 26.), (42., 50.)], 0), row(&[(10., 26.), (34., 50.)], 1)]).is_empty());
        // Fields whose starts, ends and blanks all differ: no column.
        assert!(assign(&[row(&[(10., 50.), (66., 120.)], 0), row(&[(10., 70.), (94., 160.)], 1)]).is_empty());
        // One line alone shows no column.
        assert!(assign(&[row(&[(10., 50.), (66., 120.)], 0)]).is_empty());
        // Nor does a line that is part of a longer Word paragraph.
        let joined = Line { own: false, ..row(&[(10., 30.), (90., 120.)], 1) };
        assert!(assign(&[row(&[(10., 50.), (66., 120.)], 0), joined]).is_empty());
        // A heading standing in the gutter between two rows ends the run:
        // the lines are no columns of one list.
        let rows = [row(&[(10., 50.), (66., 120.)], 0), line(&[(40., 80.)], &[], 1), row(&[(10., 30.), (90., 120.)], 2)];
        assert!(assign(&rows).is_empty());
    }

    #[test]
    fn a_heading_whose_cut_is_not_unique_keeps_its_blanks() {
        // Two blanks cover as much of the gutter (50 to 66).
        let lines = [
            line(&[(10., 44.), (54., 62.), (70., 120.)], &[], 0),
            row(&[(10., 50.), (66., 120.)], 1),
            row(&[(10., 30.), (90., 120.)], 2),
        ];
        let tabs = assign(&lines);
        assert_eq!(tabs.len(), 2);
        assert!(tabs.iter().all(|(_, t)| t.head != 0));
    }

    #[test]
    fn a_column_without_room_in_word_keeps_its_blanks() {
        let rows = [row(&[(10., 150.), (200., 230.)], 0), row(&[(10., 100.), (200., 260.)], 1)];
        let tabs = assign(&rows);
        assert_eq!(tabs.iter().map(|(_, t)| t.stop).collect::<Vec<_>>(), [Stop::Left, Stop::Left]);
        let first = [tabs[0].1];
        assert_eq!(stops(&first, 10., 260., 6000, 1.), Some(vec![(Stop::Left, 3800)]));
        // A text area narrower than the column, the stop past it.
        assert_eq!(stops(&first, 10., 200., 3000, 1.), None);
        // A line that does not stand in the column it is measured from.
        assert_eq!(stops(&first, 40., 260., 6000, 1.), None);
    }
}
