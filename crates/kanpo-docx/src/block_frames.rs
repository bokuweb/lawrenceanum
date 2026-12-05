//! Dashed frames around blocks of a 新旧 field: prose, nested tables and
//! notes enclosed together, often running over page breaks.
//!
//! A frame is two parallel dashed lines of one span (the sides along the
//! reading lines) with the sides across them at either end drawn or open.
//! Its content is the run of the field's original lines whose glyphs lie
//! inside it; a line partly inside (a frame starting mid-table) disqualifies
//! the frame. Lines bind to scalar positions of the field as their compact
//! text spells it, so a frame is the scalar range it encloses. A part open at
//! its end continues only with a part on a later page that is open at its
//! start and begins where it ends; any other open side leaves the frame
//! unproven.
use crate::borders::Segment;
use kanpo_parser::{
    media::Field,
    trace::{PageTrace, Role, WordStatus},
    Analysis,
};
use std::ops::Range;

/// How far a glyph box may cross a frame side and still count as inside it.
const SLACK: f32 = 0.5;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BlockFrame {
    pub field: Field,
    /// Compact scalar positions of the field the frame encloses.
    pub range: Range<usize>,
    /// The field's compact text in `range`.
    pub text: String,
    /// Stroke width in eighths of a point.
    pub size: u8,
}

/// One page's piece of a frame.
#[derive(Clone, Debug)]
struct Part {
    field: Field,
    range: Range<usize>,
    size: u8,
    /// No side drawn where the reading enters / leaves it.
    open_start: bool,
    open_end: bool,
    rect: [f64; 4],
    /// The part starts between the rows of a table ([`Place::Split`]).
    split: bool,
    /// The end of the table lines the part begins with.
    lead: usize,
    /// Whether every line of the part is a table.
    tables: bool,
}

/// The frames the page's dashed lines draw (see `kanpo_pdf::dashed_frames`).
pub(crate) fn rects(lines: &[Segment]) -> Vec<kanpo_pdf::dashed_frames::DashedFrame> {
    let lines = lines
        .iter()
        .map(|s| kanpo_pdf::dashed_frames::DashedLine {
            a: s.a,
            b: s.b,
            size: s.size,
        })
        .collect::<Vec<_>>();
    kanpo_pdf::dashed_frames::frames(&lines)
}

/// Where a line's glyphs lie relative to a rectangle.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    Inside,
    Outside,
    /// No text: takes no part.
    Empty,
    /// Partly inside, or not made of placed glyphs.
    Unknown,
    /// A table with some glyphs inside and the others outside, none across
    /// a side: the frame starts or ends between its rows.
    Split,
}

fn place(page: &PageTrace, line: &kanpo_parser::trace::Line, r: [f64; 4]) -> Place {
    if crate::paragraph_gaps::compact(&line.text).is_empty() {
        return Place::Empty;
    }
    let ids = match &line.table {
        Some(t) => t.cells.iter().flat_map(|c| c.words.iter().copied()).collect(),
        None => line.words.clone(),
    };
    let r = r.map(|v| v as f32);
    let (mut inside, mut outside) = (0, 0);
    for id in ids {
        let Some(w) = page.words.get(id).filter(|w| w.id == id) else {
            return Place::Unknown;
        };
        if w.status != WordStatus::Used {
            continue;
        }
        if w.x0 >= r[0] - SLACK && w.y0 >= r[1] - SLACK && w.x1 <= r[2] + SLACK && w.y1 <= r[3] + SLACK {
            inside += 1;
        } else if w.x1 <= r[0] + SLACK || w.x0 >= r[2] - SLACK || w.y1 <= r[1] + SLACK || w.y0 >= r[3] - SLACK {
            outside += 1;
        } else {
            return Place::Unknown;
        }
    }
    match (inside, outside) {
        (0, 0) => Place::Unknown,
        (_, 0) => Place::Inside,
        (0, _) => Place::Outside,
        _ if line.table.is_some() => Place::Split,
        _ => Place::Unknown,
    }
}

fn field_of(role: Role) -> Option<Field> {
    match role {
        Role::After => Some(Field::After),
        Role::Before => Some(Field::Before),
        _ => None,
    }
}

/// Whether the field's lines are vertical columns (`Some(true)`) or
/// horizontal lines, by the shape of its measured lines.
fn vertical(analysis: &Analysis, field: Field) -> Option<bool> {
    let (mut v, mut h) = (0, 0);
    let lines = analysis.pages.iter().flat_map(|page| {
        page.regions
            .iter()
            .filter(move |r| field_of(r.role) == Some(field))
            .flat_map(move |r| r.lines.iter().map(move |l| (page, l)))
    });
    for (page, line) in lines.filter(|(_, l)| l.table.is_none()) {
        let b = line
            .words
            .iter()
            .filter_map(|&id| page.words.get(id))
            .fold(None::<[f32; 4]>, |b, w| {
                Some(b.map_or([w.x0, w.y0, w.x1, w.y1], |b| {
                    [b[0].min(w.x0), b[1].min(w.y0), b[2].max(w.x1), b[3].max(w.y1)]
                }))
            });
        let Some(b) = b else { continue };
        let (w, hh) = (b[2] - b[0], b[3] - b[1]);
        if hh > 1.5 * w {
            v += 1;
        } else if w > 1.5 * hh {
            h += 1;
        }
    }
    (v != h).then_some(v > h)
}

/// What the dashed lines of a document frame.
#[derive(Default)]
pub(crate) struct Found {
    /// The frames around whole lines.
    pub frames: Vec<BlockFrame>,
    /// Per page, the rectangles of the parts `frames` are made of.
    pub rects: Vec<Vec<[f64; 4]>>,
    /// The lines after a table that a frame starting between the table's
    /// rows also encloses before it closes (the notes printed under the
    /// table). The rows take the frame's sides as their own dashed edges
    /// (`borders::row_frame_edges`); these lines carry the rest of it.
    pub tails: Vec<BlockFrame>,
}

/// The frames of `analysis` (one entry per page in `lines`, the page's
/// dashed lines).
pub(crate) fn find(analysis: &Analysis, lines: &[Vec<Segment>]) -> Found {
    let mut frames = Vec::new();
    let mut tails = Vec::new();
    let mut rects_of: Vec<Vec<[f64; 4]>> = vec![Vec::new(); analysis.pages.len()];
    for field in [Field::After, Field::Before] {
        let text = kanpo_parser::source_underlines::field_text(analysis, field);
        // Scalar position of every line of the field.
        let mut at = 0;
        let mut starts = Vec::new();
        let mut stream = String::new();
        for (pi, page) in analysis.pages.iter().enumerate() {
            for (ri, region) in page.regions.iter().enumerate() {
                if field_of(region.role) != Some(field) {
                    continue;
                }
                for (li, line) in region.lines.iter().enumerate() {
                    let compact = crate::paragraph_gaps::compact(&line.text);
                    let n = compact.chars().count();
                    starts.push(((pi, ri, li), at..at + n));
                    at += n;
                    stream.push_str(&compact);
                }
            }
        }
        let Some(v) = vertical(analysis, field) else { continue };
        if stream != text || text.is_empty() {
            continue;
        }
        let range_of = |key: (usize, usize, usize)| {
            starts.iter().find(|(k, _)| *k == key).map(|(_, r)| r.clone())
        };
        let mut field_parts = Vec::new();
        for (pi, page) in analysis.pages.iter().enumerate() {
            let Some(segments) = lines.get(pi) else { continue };
            for rect in rects(segments) {
                let mut owner = None;
                let mut valid = true;
                for (ri, region) in page.regions.iter().enumerate() {
                    let places = region
                        .lines
                        .iter()
                        .map(|l| place(page, l, rect.bounds))
                        .collect::<Vec<_>>();
                    if places.contains(&Place::Unknown) {
                        valid = false;
                        break;
                    }
                    let inside = places
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| matches!(p, Place::Inside | Place::Split))
                        .map(|(i, _)| i)
                        .collect::<Vec<_>>();
                    let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else {
                        continue;
                    };
                    // Only the first line may be a table the frame starts
                    // in, and then the frame must dash that table's rows.
                    let split = places[first] == Place::Split;
                    if owner.is_some()
                        || field_of(region.role) != Some(field)
                        || places[first..=last].contains(&Place::Outside)
                        || places[first + 1..=last].contains(&Place::Split)
                        || (split
                            && !region.lines[first]
                                .table
                                .as_ref()
                                .is_some_and(|t| crate::borders::frames_rows(t, &page.words, &rect)))
                    {
                        valid = false;
                        break;
                    }
                    owner = Some((ri, first, last));
                }
                let Some((ri, first, last)) = owner.filter(|_| valid) else {
                    continue;
                };
                let region = &page.regions[ri];
                let split = place(page, &region.lines[first], rect.bounds) == Place::Split;
                let leading = region.lines[first..=last].iter().take_while(|l| l.table.is_some()).count();
                let (Some(a), Some(b)) = (range_of((pi, ri, first)), range_of((pi, ri, last))) else {
                    continue;
                };
                // The reading runs right to left across vertical columns and
                // top to bottom across horizontal lines: the drawn lines run
                // along it, and the sides at either end cross it.
                if rect.axis != usize::from(!v) {
                    continue;
                }
                let (open_start, open_end) = if v {
                    (!rect.closed[1], !rect.closed[0])
                } else {
                    (!rect.closed[0], !rect.closed[1])
                };
                let lead = match leading.checked_sub(1).map(|n| range_of((pi, ri, first + n))) {
                    Some(Some(r)) => r.end,
                    Some(None) => continue,
                    None => a.start,
                };
                field_parts.push((
                    pi,
                    Part {
                        field,
                        range: a.start..b.end,
                        size: rect.size,
                        open_start,
                        open_end,
                        rect: rect.bounds,
                        split,
                        lead,
                        tables: leading == last - first + 1,
                    },
                ));
            }
        }
        field_parts.sort_by_key(|(_, p)| (p.range.start, p.range.end));
        // The frames around whole lines join the parts that start no
        // table midway, as they did before such parts were read at all.
        let whole = field_parts.iter().filter(|p| !p.1.split).cloned().collect::<Vec<_>>();
        for mut chain in chains(whole) {
            for (page, rect) in chain.pages.drain(..) {
                rects_of[page].push(rect);
            }
            let f = chain.frame;
            frames.push(BlockFrame {
                field: f.field,
                text: text.chars().skip(f.range.start).take(f.range.len()).collect(),
                range: f.range,
                size: f.size,
            });
        }
        // A frame that starts between the rows of a table and closes after
        // lines that are no table: those lines are its tail.
        for chain in chains(field_parts) {
            let f = chain.frame;
            let range = chain.lead..f.range.end;
            if !f.split || range.is_empty() {
                continue;
            }
            tails.push(BlockFrame {
                field: f.field,
                text: text.chars().skip(range.start).take(range.len()).collect(),
                range,
                size: f.size,
            });
        }
    }
    Found { frames, rects: rects_of, tails }
}

/// A frame joined from the parts of consecutive pages.
struct Chain {
    /// The first part, its range and end grown over the parts joined to it.
    frame: Part,
    pages: Vec<(usize, [f64; 4])>,
    proven: bool,
    /// The end of the table lines the frame begins with.
    lead: usize,
    /// Whether every line so far is a table.
    tables: bool,
}

/// Join `parts` (page, part), sorted by range, into closed frames: a part
/// open at its start continues the frame before it only when that frame is
/// open at its end, lies on an earlier page and ends where the part begins.
fn chains(parts: Vec<(usize, Part)>) -> Vec<Chain> {
    let mut out = Vec::new();
    let mut chain: Option<Chain> = None;
    for (pi, part) in parts {
        let next = match chain.take() {
            Some(mut c) if c.frame.open_end && part.open_start && !part.split => {
                let last = c.pages.last().map_or(0, |p| p.0);
                c.proven &= last < pi && c.frame.range.end == part.range.start && c.frame.size == part.size;
                if c.tables {
                    c.lead = part.lead;
                }
                c.tables &= part.tables;
                c.frame.range.end = part.range.end;
                c.frame.open_end = part.open_end;
                c.pages.push((pi, part.rect));
                c
            }
            _ => Chain {
                proven: !part.open_start,
                pages: vec![(pi, part.rect)],
                lead: part.lead,
                tables: part.tables,
                frame: part,
            },
        };
        if next.frame.open_end {
            chain = Some(next);
        } else if next.proven {
            out.push(next);
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    fn frames(case: &str) -> Vec<BlockFrame> {
        let path = format!(
            "{}/../kanpo-parser/tests/data/workbook/case-{case}.pdf",
            env!("CARGO_MANIFEST_DIR")
        );
        let pdf = std::fs::read(path).unwrap();
        let source = kanpo_parser::media::analyze_pdf(&pdf).unwrap();
        let sources = kanpo_pdf::extract_pages_with_xobject_sources(&pdf).unwrap();
        let lines = sources
            .iter()
            .map(|s| crate::borders::dashed_lines(s, true))
            .collect::<Vec<_>>();
        find(&source.source_layout, &lines).frames
    }

    /// No.11: frames around a table and its notes, each with the heading
    /// above it left out: one on a page, one running over two pages and one
    /// over three. The frames that start inside a table enclose part of a
    /// line and are not blocks of the field.
    #[test]
    fn frames_enclose_whole_lines_and_join_across_pages() {
        let got = frames("11")
            .iter()
            .map(|f| {
                let tail = f.text.chars().rev().take(9).collect::<Vec<_>>();
                (
                    f.field,
                    f.text.chars().take(6).collect::<String>(),
                    tail.into_iter().rev().collect::<String>(),
                    f.size,
                )
            })
            .collect::<Vec<_>>();
        let end = "差の周波数とする。".to_string();
        assert_eq!(
            got,
            [
                (Field::After, "一チャネル間".into(), end.clone(), 2),
                (Field::After, "一チャネル間".into(), end.clone(), 2),
                (Field::After, "チャネル間隔".into(), end.clone(), 2),
                (Field::Before, "離調周波数（".into(), end.clone(), 2),
                (Field::Before, "離調周波数（".into(), end.clone(), 2),
                (Field::Before, "離調周波数（".into(), end, 2),
            ]
        );
    }
}
