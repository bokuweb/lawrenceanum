//! Dashed source rulings decorate existing, completely matched table cells.
//! This never creates a grid from an underline or invents a missing frame side.
use anyhow::Result;
use docx_rs::{
    BorderType, TableCell, TableCellBorder, TableCellBorderPosition as Position, TableCellBorders,
};
use kanpo_parser::{
    media::Field,
    model::{CellMerge, NestedTable, Run},
    trace::{Role, Table, Word, WordStatus},
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}
type Edges = BTreeMap<Edge, u8>;
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct CellPlan(BTreeMap<(usize, usize), Edges>);
#[derive(Clone)]
struct SourceTable {
    table: NestedTable,
    field: Field,
    /// Indexed by whether the table is written inside a block frame's own
    /// box: there the sides of block frames no longer dash its cells.
    logical: [CellPlan; 2],
    physical: [CellPlan; 2],
}
#[derive(Clone, Default)]
pub(crate) struct Borders {
    tables: Vec<SourceTable>,
    frames: Vec<crate::block_frames::BlockFrame>,
}
#[derive(Clone, Copy)]
pub(crate) struct Segment {
    pub a: [f64; 2],
    pub b: [f64; 2],
    pub size: u8,
    /// Bounds of the closed dashed rectangle this side belongs to, if any.
    frame: Option<[f64; 4]>,
}

fn canonical(t: &NestedTable) -> NestedTable {
    NestedTable {
        merges: t.merges.clone(),
        rows: t
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        let mut out: Vec<Run> = Vec::new();
                        for r in cell {
                            if !r.text.is_empty() {
                                if let Some(last) = out.last_mut().filter(|r| r.table.is_none()) {
                                    last.text.push_str(&r.text);
                                } else {
                                    out.push(Run::plain(&r.text));
                                }
                            }
                            if let Some(t) = &r.table {
                                out.push(Run {
                                    text: String::new(),
                                    underline: false,
                                    table: Some(canonical(t)),
                                });
                            }
                        }
                        out
                    })
                    .collect()
            })
            .collect(),
    }
}
fn edges(t: &Table, columns: bool, axis: usize, reverse: bool) -> Option<Vec<f32>> {
        let n = if columns { t.cols } else { t.rows };
        let mut slots = vec![None; n + 1];
        for c in &t.cells {
            let (i, span) = if columns {
                (c.col, c.colspan)
            } else {
                (c.row, c.rowspan)
            };
            let (lo, hi) = if axis == 0 {
                (c.x0, c.x1)
            } else {
                (c.y0, c.y1)
            };
            if !lo.is_finite() || !hi.is_finite() || hi <= lo {
                return None;
            }
            for (index, value) in [
                (i, if reverse { hi } else { lo }),
                (i + span, if reverse { lo } else { hi }),
            ] {
                let slot = slots.get_mut(index)?;
                if slot.is_some_and(|old: f32| (old - value).abs() > 0.1) {
                    return None;
                }
                *slot = Some(value);
            }
        }
        let values = slots.into_iter().collect::<Option<Vec<_>>>()?;
        values
            .windows(2)
            .all(|w| if reverse { w[0] > w[1] } else { w[0] < w[1] })
            .then_some(values)
}
fn direction(t: &Table) -> Option<bool> {
    if edges(t, true, 0, false).is_some() && edges(t, false, 1, false).is_some() {
        Some(true)
    } else if edges(t, true, 1, false).is_some() && edges(t, false, 0, true).is_some() {
        Some(false)
    } else {
        None
    }
}
fn tolerance(t: &Table, words: &[Word]) -> Option<f64> {
    let ems = |ids: &mut dyn Iterator<Item = &Word>| {
        ids.filter(|w| w.status == WordStatus::Used)
            .filter_map(|w| {
                let [x, y, r, b] = w.source_box;
                let em = (r - x).min(b - y) as f64;
                (em.is_finite() && em > 0.).then_some(em)
            })
            .collect::<Vec<_>>()
    };
    let mut sizes = ems(&mut t.cells.iter().flat_map(|c| &c.words).filter_map(|&id| words.get(id)));
    // A continued fragment can hold only blank cells; the page's own text
    // then gives the type size.
    if sizes.is_empty() {
        sizes = ems(&mut words.iter());
    }
    sizes.sort_by(f64::total_cmp);
    let em = *sizes.get(sizes.len() / 2)?;
    let minimum = t
        .cells
        .iter()
        .map(|c| (c.x1 - c.x0).min(c.y1 - c.y0) as f64)
        .reduce(f64::min)?;
    Some((em * 0.35).min(minimum * 0.25))
}
fn opaque(draw: &kanpo_pdf::PathDraw) -> bool {
    // This writer currently represents black table rules. Pattern or colored
    // strokes cannot silently acquire the default black cell border.
    if let Some(color) = draw.state.iter().rev().find(|s| {
        matches!(
            s.operator.as_slice(),
            b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN"
        )
    }) {
        let values = color
            .operands
            .iter()
            .map(kanpo_pdf::Object::as_f64)
            .collect::<Option<Vec<_>>>();
        let black = match (color.operator.as_slice(), values.as_deref()) {
            (b"G", Some([v])) => *v == 0.,
            (b"RG", Some([r, g, b])) => *r == 0. && *g == 0. && *b == 0.,
            (b"K", Some([c, m, y, k])) => *c == 0. && *m == 0. && *y == 0. && *k == 1.,
            _ => false,
        };
        if !black {
            return false;
        }
    }
    for op in &draw.state {
        if op.operator != b"gs" {
            continue;
        }
        let Some(d) = op.resource.as_ref().and_then(kanpo_pdf::Object::as_dict) else {
            return false;
        };
        for key in [b"CA".as_slice(), b"ca".as_slice()] {
            if d.get(key).is_some_and(|v| v.as_f64() != Some(1.)) {
                return false;
            }
        }
        if d.get(b"SMask".as_slice())
            .is_some_and(|v| v.as_name() != Some(b"None"))
        {
            return false;
        }
        if d.get(b"BM".as_slice())
            .is_some_and(|v| v.as_name() != Some(b"Normal") && v.as_name() != Some(b"Compatible"))
        {
            return false;
        }
    }
    true
}
fn segments(source: &kanpo_pdf::XObjectPageSources) -> Vec<Segment> {
    dashed_lines(source, false)
}
/// The page's opaque black dashed lines, joined where drawn in pieces. With
/// `lone`, a path of a single dashed line counts too: a frame around a block
/// of text is often drawn one side per path.
pub(crate) fn dashed_lines(source: &kanpo_pdf::XObjectPageSources, lone: bool) -> Vec<Segment> {
    if !source.capture_gaps().is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    for draw in source.paths() {
        let Some(dash) = draw.state.iter().rev().find(|s| s.operator == b"d") else {
            continue;
        };
        let [array, phase] = dash.operands.as_slice() else {
            continue;
        };
        let Some(array) = array.as_array().filter(|a| {
            !a.is_empty()
                && a.iter()
                    .all(|v| v.as_f64().is_some_and(|n| n.is_finite() && n > 0.))
        }) else {
            continue;
        };
        let Some(visible) = clip_box(&draw.clips) else {
            continue;
        };
        if !phase.as_f64().is_some_and(f64::is_finite) || array.is_empty() || !opaque(draw) {
            continue;
        }
        let Some(path) = source.page().paths.get(draw.path) else {
            continue;
        };
        if !path.stroke
            || path.fill
            || !path.line_width.is_finite()
            || path.line_width <= 0.
            || path.subpaths.iter().any(|s| s.curved)
        {
            continue;
        }
        let size = (path.line_width * 8.).round().clamp(1., 96.) as u8;
        // The shortest gap of the pattern: a break in the stroke no longer
        // than this reads as one more gap of the same dashed line.
        let off = array
            .iter()
            .skip(1)
            .step_by(2)
            .chain(if array.len() % 2 == 1 { &array[..] } else { &[] })
            .filter_map(kanpo_pdf::Object::as_f64)
            .fold(f64::INFINITY, f64::min);
        let mut own = Vec::new();
        let mut valid = true;
        for sub in &path.subpaths {
            let first = own.len();
            let mut pairs = sub
                .points
                .windows(2)
                .map(|p| (p[0], p[1]))
                .collect::<Vec<_>>();
            if sub.closed && sub.points.first() != sub.points.last() {
                if let (Some(a), Some(b)) = (sub.points.last(), sub.points.first()) {
                    pairs.push((*a, *b));
                }
            }
            for (a, b) in pairs {
                if !a.iter().chain(&b).all(|n| n.is_finite())
                    || ((a[0] - b[0]).abs() > 0.01 && (a[1] - b[1]).abs() > 0.01)
                {
                    valid = false;
                    break;
                }
                let Some((a, b)) = visible.map_or(Some((a, b)), |clip| clipped(a, b, clip)) else {
                    continue;
                };
                if (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) > 0.01 {
                    own.push(Segment {
                        a,
                        b,
                        size,
                        frame: None,
                    });
                }
            }
            if let Some(frame) = rectangle(&own[first..]) {
                for s in &mut own[first..] {
                    s.frame = Some(frame);
                }
            }
        }
        // A lone dashed text underline supplies no table enclosure evidence.
        if valid && (lone && !own.is_empty() || own.len() >= 2) {
            out.extend(own.into_iter().map(|s| (s, off)));
        }
    }
    joined(out)
}
/// One dashed line drawn in pieces (separate paths, or one path cut by
/// rectangular clips) is a single side when its pieces are collinear, of one
/// width, and meet within a gap of their own dash pattern. Sides of a closed
/// rectangle stay as drawn.
fn joined(pieces: Vec<(Segment, f64)>) -> Vec<Segment> {
    let (frames, mut pieces): (Vec<_>, Vec<_>) = pieces.into_iter().partition(|(s, _)| s.frame.is_some());
    let axis = |s: &Segment| usize::from((s.a[0] - s.b[0]).abs() <= 0.01);
    let span = |s: &Segment| {
        let k = axis(s);
        (s.a[k].min(s.b[k]), s.a[k].max(s.b[k]))
    };
    pieces.sort_by(|(x, _), (y, _)| {
        (axis(x), x.size)
            .cmp(&(axis(y), y.size))
            .then(x.a[1 - axis(x)].total_cmp(&y.a[1 - axis(y)]))
            .then(span(x).0.total_cmp(&span(y).0))
    });
    let mut out: Vec<(Segment, f64)> = Vec::new();
    for (s, off) in pieces {
        if let Some((last, last_off)) = out.last_mut() {
            let k = axis(&s);
            if axis(last) == k
                && last.size == s.size
                && (last.a[1 - k] - s.a[1 - k]).abs() <= 0.01
                && span(&s).0 - span(last).1 <= off.min(*last_off)
            {
                let hi = span(last).1.max(span(&s).1);
                let lo = span(last).0;
                last.a[k] = lo;
                last.b[k] = hi;
                *last_off = off.min(*last_off);
                continue;
            }
        }
        out.push((s, off));
    }
    frames.into_iter().chain(out).map(|(s, _)| s).collect()
}
/// The visible area of a draw: `Some(None)` when nothing clips it, the
/// intersection of its clips when each is one complete axis-aligned rectangle,
/// and `None` for any other clip, whose visible part this writer cannot know.
fn clip_box(clips: &[kanpo_pdf::ImageSourceClip]) -> Option<Option<[f64; 4]>> {
    let mut out: Option<[f64; 4]> = None;
    for clip in clips {
        if !clip.geometry_complete || clip.origin != kanpo_pdf::ImageClipOrigin::Path {
            return None;
        }
        // A lone moveto after the rectangle paints and clips nothing.
        let [rect] = clip
            .subpaths
            .iter()
            .filter(|s| s.points.len() > 1)
            .collect::<Vec<_>>()[..]
        else {
            return None;
        };
        if rect.curved || !rect.closed {
            return None;
        }
        let mut points = rect.points.clone();
        if points.first() != points.last() {
            points.push(points[0]);
        }
        let sides = points
            .windows(2)
            .filter(|p| (p[0][0] - p[1][0]).abs().max((p[0][1] - p[1][1]).abs()) > 0.01)
            .map(|p| Segment {
                a: p[0],
                b: p[1],
                size: 0,
                frame: None,
            })
            .collect::<Vec<_>>();
        let r = rectangle(&sides)?;
        out = Some(match out {
            None => r,
            Some(o) => [o[0].max(r[0]), o[1].max(r[1]), o[2].min(r[2]), o[3].min(r[3])],
        });
    }
    Some(out)
}
/// The part of an axis-aligned side inside `clip`, if any.
fn clipped(a: [f64; 2], b: [f64; 2], clip: [f64; 4]) -> Option<([f64; 2], [f64; 2])> {
    let axis = usize::from((a[0] - b[0]).abs() <= 0.01);
    let across = 1 - axis;
    if a[across] < clip[across] || a[across] > clip[across + 2] {
        return None;
    }
    let (lo, hi) = (
        a[axis].min(b[axis]).max(clip[axis]),
        a[axis].max(b[axis]).min(clip[axis + 2]),
    );
    if hi - lo <= 0.01 {
        return None;
    }
    let (mut a, mut b) = (a, b);
    if a[axis] <= b[axis] {
        (a[axis], b[axis]) = (lo, hi);
    } else {
        (a[axis], b[axis]) = (hi, lo);
    }
    Some((a, b))
}
/// Whether `s` lies on a side of the rectangle `r`.
fn on_side(s: &Segment, r: [f64; 4]) -> bool {
    let k = usize::from((s.a[0] - s.b[0]).abs() <= 0.01);
    let at = s.a[1 - k];
    let (lo, hi) = (s.a[k].min(s.b[k]), s.a[k].max(s.b[k]));
    [r[1 - k], r[3 - k]].iter().any(|p| (p - at).abs() <= 0.5)
        && lo >= r[k] - 0.5
        && hi <= r[k + 2] + 0.5
}
/// A closed subpath of exactly four axis-aligned sides that trace one rectangle.
fn rectangle(sides: &[Segment]) -> Option<[f64; 4]> {
    if sides.len() != 4 {
        return None;
    }
    let points = sides.iter().flat_map(|s| [s.a, s.b]).collect::<Vec<_>>();
    let x0 = points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let y0 = points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let x1 = points
        .iter()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let y1 = points
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let on = |v: f64, lo: f64, hi: f64| (v - lo).abs() <= 0.01 || (v - hi).abs() <= 0.01;
    let corners = points.iter().all(|p| on(p[0], x0, x1) && on(p[1], y0, y1));
    let chained = sides
        .iter()
        .zip(sides.iter().cycle().skip(1))
        .all(|(s, n)| (s.b[0] - n.a[0]).abs() <= 0.01 && (s.b[1] - n.a[1]).abs() <= 0.01);
    let full = sides.iter().all(|s| {
        let axis = usize::from((s.a[0] - s.b[0]).abs() <= 0.01);
        let (lo, hi) = if axis == 0 { (x0, x1) } else { (y0, y1) };
        (s.a[axis] - s.b[axis]).abs() >= hi - lo - 0.01
    });
    (corners && chained && full && x1 - x0 > 0.01 && y1 - y0 > 0.01).then_some([x0, y0, x1, y1])
}
/// A dashed rectangle frames table cells only when the cells inside it tile it
/// exactly (within the rule tolerance). Such a frame is often drawn a little
/// outside the cell rules, or just inside the table's outer rule, so its
/// corners need not meet the cell corners exactly.
fn frames_cells(t: &Table, frame: [f64; 4], tol: f64) -> bool {
    let inside = t
        .cells
        .iter()
        .map(|c| [c.x0 as f64, c.y0 as f64, c.x1 as f64, c.y1 as f64])
        .filter(|b| {
            b[0] >= frame[0] - tol
                && b[1] >= frame[1] - tol
                && b[2] <= frame[2] + tol
                && b[3] <= frame[3] + tol
        })
        .collect::<Vec<_>>();
    if inside.is_empty() {
        return false;
    }
    let union = [
        inside.iter().map(|b| b[0]).fold(f64::INFINITY, f64::min),
        inside.iter().map(|b| b[1]).fold(f64::INFINITY, f64::min),
        inside
            .iter()
            .map(|b| b[2])
            .fold(f64::NEG_INFINITY, f64::max),
        inside
            .iter()
            .map(|b| b[3])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let area = |b: &[f64; 4]| (b[2] - b[0]) * (b[3] - b[1]);
    let covered: f64 = inside.iter().map(area).sum();
    union.iter().zip(&frame).all(|(u, f)| (u - f).abs() <= tol)
        && (covered - area(&union)).abs() <= area(&union) * 0.01
}
fn covers(s: Segment, edge: Edge, b: [f64; 4], tol: f64) -> bool {
    let (axis, pos, lo, hi) = match edge {
        Edge::Left => (0, b[0], b[1], b[3]),
        Edge::Right => (0, b[2], b[1], b[3]),
        Edge::Top => (1, b[1], b[0], b[2]),
        Edge::Bottom => (1, b[3], b[0], b[2]),
    };
    let flow = 1 - axis;
    // Only a validated cell frame may stop short of a cell corner.
    let slack = if s.frame.is_some() { tol } else { 0.01 };
    (s.a[axis] - s.b[axis]).abs() <= 0.01
        && (s.a[axis] - pos).abs() <= tol
        && s.a[flow].min(s.b[flow]) <= lo + slack
        && s.a[flow].max(s.b[flow]) >= hi - slack
}
/// Rows the parser cut inside one ruled source row (to keep an amount on its
/// account's line) share that row's frame. The source draws no rule between
/// them, so neither may Word: every cell of both rows, empty ones included,
/// gets no border at that boundary. Only horizontal tables without row spans.
fn unruled_rows(t: &Table) -> CellPlan {
    let mut plan = CellPlan::default();
    if edges(t, true, 0, false).is_none() || t.cells.iter().any(|c| c.rowspan != 1) {
        return plan;
    }
    let frame = |r: usize| {
        let cells: Vec<_> = t.cells.iter().filter(|c| c.row == r).collect();
        let first = cells.first()?;
        cells
            .iter()
            .all(|c| c.y0 == first.y0 && c.y1 == first.y1)
            .then_some((first.y0, first.y1))
    };
    for r in 1..t.rows {
        if frame(r - 1).is_none() || frame(r - 1) != frame(r) {
            continue;
        }
        for col in 0..t.cols {
            plan.0.entry((r - 1, col)).or_default().insert(Edge::Bottom, 0);
            plan.0.entry((r, col)).or_default().insert(Edge::Top, 0);
        }
    }
    plan
}
fn plans(t: &Table, words: &[Word], segments: &[Segment]) -> Option<(CellPlan, CellPlan)> {
    // A table with rows cut inside a ruled row has no consistent row edges.
    let Some(normal) = direction(t) else {
        let unruled = unruled_rows(t);
        return (!unruled.0.is_empty()).then_some((unruled, CellPlan::default()));
    };
    let tol = tolerance(t, words)?;
    let segments = segments
        .iter()
        .map(|&s| Segment {
            frame: s.frame.filter(|&f| frames_cells(t, f, tol)),
            ..s
        })
        .collect::<Vec<_>>();
    let mut logical = CellPlan::default();
    let mut physical = CellPlan::default();
    for c in &t.cells {
        let b = [c.x0 as f64, c.y0 as f64, c.x1 as f64, c.y1 as f64];
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let sizes = segments
                .iter()
                .copied()
                .filter(|&s| covers(s, edge, b, tol))
                .map(|s| s.size)
                .collect::<BTreeSet<_>>();
            let Some(size) = sizes.first().copied().filter(|_| sizes.len() == 1) else {
                continue;
            };
            let target = if normal {
                edge
            } else {
                match edge {
                    Edge::Left => Edge::Bottom,
                    Edge::Right => Edge::Top,
                    Edge::Top => Edge::Left,
                    Edge::Bottom => Edge::Right,
                }
            };
            logical
                .0
                .entry((c.row, c.col))
                .or_default()
                .insert(target, size);
            physical
                .0
                .entry((c.col, t.rows - c.row - c.rowspan))
                .or_default()
                .insert(edge, size);
        }
    }
    Some((logical, physical))
}
impl Borders {
    pub fn from_media(pdf: &[u8], source: &kanpo_parser::media::MediaAnalysis) -> Result<Self> {
        let mut out = Self::from_pdf(pdf, &source.source_layout)?;
        for group in &source.table_continuations {
            let mut by_target = BTreeMap::<(usize, usize), Vec<(usize, usize, usize)>>::new();
            for &(id, r, c, tr, tc) in &group.cells {
                by_target.entry((tr, tc)).or_default().push((id, r, c));
            }
            let fields = group
                .cells
                .iter()
                .map(|(id, _, _, _, _)| out.tables.get(*id).map(|s| s.field))
                .collect::<Option<Vec<_>>>();
            let Some(fields) = fields else {
                continue;
            };
            let Some(&field) = fields
                .first()
                .filter(|first| fields.iter().all(|f| f == *first))
            else {
                continue;
            };
            let mut logical = [CellPlan::default(), CellPlan::default()];
            for (framed, logical) in logical.iter_mut().enumerate() {
            for (target, parts) in &by_target {
                for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                    // A vertical side must have original dashed support in
                    // every physical fragment of this logical owner. A short
                    // page-local dash cannot style an entire merged cell.
                    let fragments = match edge {
                        Edge::Top => &parts[..1],
                        Edge::Bottom => &parts[parts.len() - 1..],
                        _ => parts.as_slice(),
                    };
                    let sizes = fragments
                        .iter()
                        .map(|(id, r, c)| {
                            out.tables
                                .get(*id)?
                                .logical[framed]
                                .0
                                .get(&(*r, *c))?
                                .get(&edge)
                                .copied()
                        })
                        .collect::<Option<Vec<_>>>();
                    if let Some(sizes) = sizes {
                        if let Some(&size) = sizes.first().filter(|s| sizes.iter().all(|v| v == *s))
                        {
                            logical.0.entry(*target).or_default().insert(edge, size);
                        }
                    }
                }
            }
            }
            out.tables.push(SourceTable {
                table: canonical(&group.table),
                field,
                logical,
                physical: Default::default(),
            });
        }
        Ok(out)
    }
    pub fn from_pdf(pdf: &[u8], analysis: &Analysis) -> Result<Self> {
        let sources = kanpo_pdf::extract_pages_with_xobject_sources(pdf)?;
        let mut out = Self::default();
        if sources.len() != analysis.pages.len() {
            return Ok(out);
        }
        let lines = sources.iter().map(|s| dashed_lines(s, true)).collect::<Vec<_>>();
        let (frames, sides) = crate::block_frames::find(analysis, &lines);
        out.frames = frames;
        for ((source, page), frames) in sources.iter().zip(&analysis.pages).zip(&sides) {
            let segments = segments(source);
            let unframed = segments
                .iter()
                .copied()
                .filter(|s| !frames.iter().any(|&f| on_side(s, f)))
                .collect::<Vec<_>>();
            for region in &page.regions {
                let field = match region.role {
                    Role::After => Field::After,
                    Role::Before => Field::Before,
                    _ => Field::Paragraph,
                };
                for table in region.lines.iter().filter_map(|l| l.table.as_ref()) {
                    let [open, framed] = [&segments, &unframed]
                        .map(|segments| plans(table, &page.words, segments).unwrap_or_default());
                    let (logical, physical) = ([open.0, framed.0], [open.1, framed.1]);
                    out.tables.push(SourceTable {
                        table: canonical(&table.to_nested()),
                        field,
                        logical,
                        physical,
                    });
                }
            }
        }
        Ok(out)
    }
    /// The block frames of the 新旧 fields.
    pub fn frames(&self) -> &[crate::block_frames::BlockFrame] {
        &self.frames
    }
    pub fn table(&self, t: &NestedTable, field: Field, physical: bool, framed: bool) -> CellPlan {
        let framed = usize::from(framed);
        let t = canonical(t);
        let mut scopes = BTreeMap::<(usize, usize), Vec<CellPlan>>::new();
        for source in self
            .tables
            .iter()
            .filter(|s| s.field == field && s.table.rows.len() <= t.rows.len())
        {
            let count = source.table.rows.len();
            if count == 0 {
                continue;
            }
            let starts = (0..=t.rows.len() - count)
                .filter(|&start| {
                    if t.rows[start..start + count] != source.table.rows {
                        return false;
                    }
                    // A cell continued over a page break spans the
                    // boundary of its page's fragment; inside the fragment
                    // it is the part the fragment holds.
                    let mut merges = t
                        .merges
                        .iter()
                        .filter_map(|m| {
                            let lo = m.row.max(start);
                            let hi = (m.row + m.rowspan).min(start + count);
                            (lo < hi && (hi - lo > 1 || m.colspan > 1)).then(|| {
                                kanpo_parser::model::CellMerge {
                                    row: lo - start,
                                    rowspan: hi - lo,
                                    ..*m
                                }
                            })
                        })
                        .collect::<Vec<_>>();
                    merges.sort_by_key(|m| (m.row, m.col));
                    let mut own = source.table.merges.clone();
                    own.sort_by_key(|m| (m.row, m.col));
                    merges == own
                })
                .collect::<Vec<_>>();
            if starts.len() != 1 {
                continue;
            }
            let start = starts[0];
            let mut plan = CellPlan::default();
            if physical {
                for (&(r, c), sides) in &source.physical[framed].0 {
                    plan.0
                        .insert((r, c + t.rows.len() - count - start), sides.clone());
                }
            } else {
                for (&(r, c), sides) in &source.logical[framed].0 {
                    plan.0.insert((r + start, c), sides.clone());
                }
            }
            scopes.entry((start, count)).or_default().push(plan);
        }
        let mut merged = BTreeMap::<((usize, usize), Edge), Option<u8>>::new();
        for variants in scopes.values() {
            let Some(first) = variants
                .first()
                .filter(|first| variants.iter().all(|v| v == *first))
            else {
                continue;
            };
            for (&cell, sides) in &first.0 {
                for (&edge, &size) in sides {
                    merged
                        .entry((cell, edge))
                        .and_modify(|old| {
                            if *old != Some(size) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(size));
                }
            }
        }
        let mut out = CellPlan::default();
        for ((cell, edge), size) in merged {
            if let Some(size) = size {
                out.0.entry(cell).or_default().insert(edge, size);
            }
        }
        out
    }
}
impl CellPlan {
    /// Word gives a dashed border a fixed conflict weight of 1, so on a
    /// shared edge the neighbour's default solid rule (`single`, `sz` 2:
    /// weight 2) wins over it (MS-OE376 §2.4.63). Give each neighbour facing a
    /// dashed side no border there instead: `nil` loses to any border, while
    /// the neighbour's other cells keep their default rules.
    pub fn clear_neighbours(&self, merges: &[CellMerge], rows: usize, cols: usize) -> Self {
        let owner = |r: usize, c: usize| -> (usize, usize, usize, usize) {
            merges
                .iter()
                .find(|m| {
                    r >= m.row && r < m.row + m.rowspan && c >= m.col && c < m.col + m.colspan
                })
                .map_or((r, c, 1, 1), |m| (m.row, m.col, m.rowspan, m.colspan))
        };
        let mut out = self.clone();
        for (&(r0, c0), edges) in &self.0 {
            let (_, _, rs, cs) = owner(r0, c0);
            for (&edge, &size) in edges {
                if size == 0 {
                    continue;
                }
                let (facing, slots): (Edge, Vec<(usize, usize)>) = match edge {
                    Edge::Left if c0 > 0 => {
                        (Edge::Right, (r0..r0 + rs).map(|r| (r, c0 - 1)).collect())
                    }
                    Edge::Right if c0 + cs < cols => {
                        (Edge::Left, (r0..r0 + rs).map(|r| (r, c0 + cs)).collect())
                    }
                    Edge::Top if r0 > 0 => {
                        (Edge::Bottom, (c0..c0 + cs).map(|c| (r0 - 1, c)).collect())
                    }
                    Edge::Bottom if r0 + rs < rows => {
                        (Edge::Top, (c0..c0 + cs).map(|c| (r0 + rs, c)).collect())
                    }
                    _ => continue,
                };
                for (r, c) in slots {
                    let (nr, nc, _, _) = owner(r, c);
                    out.0
                        .entry((nr, nc))
                        .or_default()
                        .entry(facing)
                        .or_insert(0);
                }
            }
        }
        out
    }
    pub fn apply(
        &self,
        cell: TableCell,
        row: usize,
        col: usize,
        top: bool,
        bottom: bool,
    ) -> TableCell {
        let Some(edges) = self.0.get(&(row, col)) else {
            return cell;
        };
        let mut borders = TableCellBorders::with_empty();
        let mut any = false;
        for (&edge, &size) in edges {
            let side = match edge {
                Edge::Left => Position::Left,
                Edge::Right => Position::Right,
                Edge::Top if top => Position::Top,
                Edge::Bottom if bottom => Position::Bottom,
                _ => continue,
            };
            borders = borders.set(if size == 0 {
                TableCellBorder::new(side).border_type(BorderType::Nil)
            } else {
                TableCellBorder::new(side)
                    .border_type(BorderType::Dashed)
                    .size(size as usize)
            });
            any = true;
        }
        if any {
            cell.set_borders(borders)
        } else {
            cell
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_partial_stroke_or_interior_underline_cannot_become_a_cell_edge() {
        let b = [10., 20., 110., 80.];
        let left = Segment {
            a: [8., 20.],
            b: [8., 80.],
            size: 3,
            frame: None,
        };
        assert!(covers(left, Edge::Left, b, 2.8));
        assert!(!covers(
            Segment {
                a: [8., 21.],
                ..left
            },
            Edge::Left,
            b,
            2.8
        ));
        assert!(!covers(
            Segment {
                a: [14., 20.],
                b: [14., 80.],
                ..left
            },
            Edge::Left,
            b,
            2.8
        ));
        for (scale, dx, dy) in [(0.7, 45., 29.), (1.8, 17., 63.)] {
            let at = |p: [f64; 2]| [p[0] * scale + dx, p[1] * scale + dy];
            let a = at([b[0], b[1]]);
            let z = at([b[2], b[3]]);
            assert!(covers(
                Segment {
                    a: at(left.a),
                    b: at(left.b),
                    ..left
                },
                Edge::Left,
                [a[0], a[1], z[0], z[1]],
                2.8 * scale
            ));
        }
    }
    #[test]
    fn original_dashed_frames_survive_styles_without_changing_the_grid() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let borders = Borders::from_pdf(pdf, &source.source_layout).unwrap();
        let mut found = 0;
        for r in &source.source_layout.pages[0].regions {
            for l in &r.lines {
                if let Some(t) = &l.table {
                    let field = if r.role == Role::After {
                        Field::After
                    } else {
                        Field::Before
                    };
                    let mut target = t.to_nested();
                    for run in target.rows.iter_mut().flatten().flatten() {
                        run.underline = true;
                    }
                    let plan = borders.table(&target, field, false, false);
                    assert!(!plan.0.is_empty());
                    found += 1;
                    let original = plan.clone();
                    let mut ambiguous = borders.clone();
                    let source = ambiguous
                        .tables
                        .iter()
                        .find(|s| s.field == field && s.table == canonical(&target))
                        .unwrap()
                        .clone();
                    ambiguous.tables.push(SourceTable {
                        logical: Default::default(),
                        physical: Default::default(),
                        ..source
                    });
                    assert!(
                        ambiguous.table(&target, field, false, false).0.is_empty(),
                        "conflicting equal source tables cannot choose a border style"
                    );
                    target.rows[2][0].push(Run::plain("changed source cell"));
                    assert!(borders.table(&target, field, false, false).0.is_empty());
                    assert!(!original.0.is_empty());
                }
            }
        }
        assert_eq!(found, 2);
    }

    #[test]
    fn continued_refined_tables_keep_the_dashed_edges_of_the_complete_original_body() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let borders = Borders::from_pdf(pdf, &source.source_layout).unwrap();
        let layout = crate::layout::Layout::new(&source.source_layout);
        let mut documents = source.documents.clone();
        crate::continuations::apply(&mut documents, &layout);
        let mut found = 0;
        for d in documents {
            for b in d.blocks {
                if let kanpo_parser::media::Block::Shinkyu { rows, .. } = b {
                    for row in rows {
                        for (field, items, n) in
                            [(Field::After, row.after, 9), (Field::Before, row.before, 7)]
                        {
                            for item in items {
                                if let kanpo_parser::media::Inline::Table { table } = item {
                                    if table.rows.len() == n {
                                        found += usize::from(
                                            !borders
                                                .table(
                                                    &crate::docx::plain_table(&table),
                                                    field,
                                                    false,
                                                    false,
                                                )
                                                .0
                                                .is_empty(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(found, 2);
    }

    #[test]
    fn a_closed_dashed_frame_around_whole_cells_dashes_every_side_it_traces() {
        // No.9 第十四条: the frame stands about 2pt outside the cell rules and
        // 0.5pt inside the table's outer rule, so its corners never meet the
        // cell corners exactly.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let pages = kanpo_pdf::extract_pages_with_xobject_sources(pdf).unwrap();
        let page = &source.source_layout.pages[1];
        let segments = segments(&pages[1]);
        let mut bounds = segments.iter().filter_map(|s| s.frame).collect::<Vec<_>>();
        assert_eq!(bounds.len(), 8, "two closed frames of four sides");
        bounds.dedup();
        assert_eq!(bounds.len(), 2);
        let mut checked = 0;
        for region in &page.regions {
            for t in region.lines.iter().filter_map(|l| l.table.as_ref()) {
                let tol = tolerance(t, &page.words).unwrap();
                let (_, physical) = plans(t, &page.words, &segments).unwrap();
                let frame = bounds
                    .iter()
                    .copied()
                    .find(|&f| frames_cells(t, f, tol))
                    .expect("each column's table has its frame");
                for c in &t.cells {
                    let b = [c.x0 as f64, c.y0 as f64, c.x1 as f64, c.y1 as f64];
                    let inside = b[0] >= frame[0] - tol
                        && b[1] >= frame[1] - tol
                        && b[2] <= frame[2] + tol
                        && b[3] <= frame[3] + tol;
                    if !inside {
                        continue;
                    }
                    let sides = physical.0.get(&(c.col, t.rows - c.row - c.rowspan));
                    for (edge, at, on) in [
                        (Edge::Left, b[0], frame[0]),
                        (Edge::Top, b[1], frame[1]),
                        (Edge::Right, b[2], frame[2]),
                        (Edge::Bottom, b[3], frame[3]),
                    ] {
                        let dashed = sides.is_some_and(|s| s.contains_key(&edge));
                        assert_eq!(dashed, (at - on).abs() <= tol, "{edge:?} of {b:?}");
                        checked += usize::from(dashed);
                    }
                }
            }
        }
        // After: 12 framed cell sides; Before: 8.
        assert_eq!(checked, 20);
    }

    #[test]
    fn a_dashed_box_that_does_not_tile_whole_cells_is_not_a_cell_frame() {
        let side = |a: [f64; 2], b: [f64; 2]| Segment {
            a,
            b,
            size: 2,
            frame: None,
        };
        let square = [
            side([0., 0.], [10., 0.]),
            side([10., 0.], [10., 10.]),
            side([10., 10.], [0., 10.]),
            side([0., 10.], [0., 0.]),
        ];
        assert_eq!(rectangle(&square), Some([0., 0., 10., 10.]));
        assert_eq!(rectangle(&square[..3]), None);
        let mut open = square;
        open[3] = side([0., 10.], [0., 2.]);
        assert_eq!(rectangle(&open), None);

        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let page = &source.source_layout.pages[1];
        let t = page
            .regions
            .iter()
            .flat_map(|r| &r.lines)
            .find_map(|l| l.table.as_ref())
            .unwrap();
        let tol = tolerance(t, &page.words).unwrap();
        let c = &t.cells[0];
        let b = [c.x0 as f64, c.y0 as f64, c.x1 as f64, c.y1 as f64];
        assert!(frames_cells(t, b, tol));
        // A box around text inside one cell, or half of a cell, frames nothing.
        let mid = (b[0] + b[2]) / 2.;
        assert!(!frames_cells(
            t,
            [b[0] + 5., b[1] + 5., b[2] - 5., b[3] - 5.],
            tol
        ));
        assert!(!frames_cells(t, [b[0], b[1], mid, b[3]], tol));
    }

    #[test]
    fn neighbours_facing_a_dashed_side_give_up_their_solid_rule_there() {
        // 3x3 grid; column 0 is one cell merged down all rows, the framed
        // cell is (1, 1). Word's dashed weight (1) loses to a default single
        // rule (2), so every owner across a dashed side gets `nil` there.
        let merges = [CellMerge {
            row: 0,
            col: 0,
            rowspan: 3,
            colspan: 1,
        }];
        let mut plan = CellPlan::default();
        plan.0.insert(
            (1, 1),
            [
                (Edge::Left, 2),
                (Edge::Top, 2),
                (Edge::Right, 2),
                (Edge::Bottom, 2),
            ]
            .into_iter()
            .collect(),
        );
        // (2, 2) already has its own dashed top: keep it rather than clearing.
        plan.0
            .insert((2, 1), [(Edge::Top, 2)].into_iter().collect());
        let cleared = plan.clear_neighbours(&merges, 3, 3);
        let side = |r, c, e| {
            cleared
                .0
                .get(&(r, c))
                .and_then(|s: &Edges| s.get(&e))
                .copied()
        };
        assert_eq!(side(0, 0, Edge::Right), Some(0), "merged owner, not (1, 0)");
        assert_eq!(side(1, 0, Edge::Right), None);
        assert_eq!(side(0, 1, Edge::Bottom), Some(0));
        assert_eq!(side(1, 2, Edge::Left), Some(0));
        assert_eq!(side(2, 1, Edge::Top), Some(2));
        assert_eq!(side(1, 1, Edge::Left), Some(2));
        // The framed cell's own sides and unrelated cells are unchanged.
        assert_eq!(cleared.0.get(&(1, 1)), plan.0.get(&(1, 1)));
        assert!(cleared.0.get(&(0, 2)).is_none());
    }
}
