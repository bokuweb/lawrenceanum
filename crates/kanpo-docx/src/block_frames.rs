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

/// How far an end side or a span may be from where it should be, in points.
const TOLERANCE: f64 = 1.;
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
}

/// Two parallel dashed lines of one span: `axis` is the axis they run along
/// (0 = horizontal lines), `closed` whether the side across them is drawn at
/// the low and high end of the span.
#[derive(Clone, Debug)]
struct Rect {
    bounds: [f64; 4],
    axis: usize,
    closed: [bool; 2],
    size: u8,
}

fn axis(s: &Segment) -> usize {
    usize::from((s.a[0] - s.b[0]).abs() <= 0.01)
}
fn span(s: &Segment) -> (f64, f64) {
    let k = axis(s);
    (s.a[k].min(s.b[k]), s.a[k].max(s.b[k]))
}
fn position(s: &Segment) -> f64 {
    s.a[1 - axis(s)]
}

fn rects(lines: &[Segment]) -> Vec<Rect> {
    let same_span = |s: &Segment, t: &Segment| {
        let (a, b) = (span(s), span(t));
        axis(s) == axis(t)
            && s.size == t.size
            && (a.0 - b.0).abs() <= TOLERANCE
            && (a.1 - b.1).abs() <= TOLERANCE
    };
    // The nearest line of the same span past `s` (`dir` 1) or before it (-1).
    let nearest = |s: &Segment, dir: f64| {
        lines
            .iter()
            .filter(|t| same_span(s, t) && (position(t) - position(s)) * dir > TOLERANCE)
            .min_by(|t, u| {
                ((position(t) - position(s)).abs()).total_cmp(&(position(u) - position(s)).abs())
            })
    };
    let mut out = Vec::new();
    for s in lines {
        let Some(t) = nearest(s, 1.) else { continue };
        if nearest(t, -1.).is_none_or(|back| (position(back) - position(s)).abs() > 0.01) {
            continue;
        }
        let k = axis(s);
        let (lo, hi) = span(s);
        let (p0, p1) = (position(s), position(t));
        let closed = [lo, hi].map(|end| {
            lines.iter().any(|u| {
                axis(u) == 1 - k
                    && u.size == s.size
                    && (position(u) - end).abs() <= TOLERANCE
                    && span(u).0 <= p0 + TOLERANCE
                    && span(u).1 >= p1 - TOLERANCE
            })
        });
        let bounds = if k == 0 { [lo, p0, hi, p1] } else { [p0, lo, p1, hi] };
        out.push(Rect {
            bounds,
            axis: k,
            closed,
            size: s.size,
        });
    }
    out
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

/// The frames of `analysis` (one entry per page in `lines`, the page's
/// dashed lines), and per page the rectangles of the frame parts they are
/// made of.
pub(crate) fn find(analysis: &Analysis, lines: &[Vec<Segment>]) -> (Vec<BlockFrame>, Vec<Vec<[f64; 4]>>) {
    let mut frames = Vec::new();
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
                        .filter(|(_, p)| **p == Place::Inside)
                        .map(|(i, _)| i)
                        .collect::<Vec<_>>();
                    let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else {
                        continue;
                    };
                    if owner.is_some()
                        || field_of(region.role) != Some(field)
                        || places[first..=last].contains(&Place::Outside)
                    {
                        valid = false;
                        break;
                    }
                    owner = Some((ri, first, last));
                }
                let Some((ri, first, last)) = owner.filter(|_| valid) else {
                    continue;
                };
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
                field_parts.push((
                    pi,
                    Part {
                        field,
                        range: a.start..b.end,
                        size: rect.size,
                        open_start,
                        open_end,
                        rect: rect.bounds,
                    },
                ));
            }
        }
        field_parts.sort_by_key(|(_, p)| (p.range.start, p.range.end));
        // Join parts into frames: a part open at its start continues the
        // frame before it only when that frame is open at its end, lies on an
        // earlier page and ends where the part begins.
        struct Chain {
            frame: Part,
            pages: Vec<(usize, [f64; 4])>,
            proven: bool,
        }
        let mut chain: Option<Chain> = None;
        for (pi, part) in field_parts {
            let mut next = match chain.take() {
                Some(mut c) if c.frame.open_end && part.open_start => {
                    let last = c.pages.last().map_or(0, |p| p.0);
                    c.proven &= last < pi
                        && c.frame.range.end == part.range.start
                        && c.frame.size == part.size;
                    c.frame.range.end = part.range.end;
                    c.frame.open_end = part.open_end;
                    c.pages.push((pi, part.rect));
                    c
                }
                _ => Chain {
                    proven: !part.open_start,
                    pages: vec![(pi, part.rect)],
                    frame: part,
                },
            };
            if next.frame.open_end {
                chain = Some(next);
                continue;
            }
            if next.proven {
                for (page, rect) in next.pages.drain(..) {
                    rects_of[page].push(rect);
                }
                let f = next.frame;
                frames.push(BlockFrame {
                    field: f.field,
                    text: text.chars().skip(f.range.start).take(f.range.len()).collect(),
                    range: f.range,
                    size: f.size,
                });
            }
        }
    }
    (frames, rects_of)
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
        find(&source.source_layout, &lines).0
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
