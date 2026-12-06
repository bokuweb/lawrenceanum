//! Comparison-table paragraphs and rows from the original column geometry.
//!
//! The parser decides paragraph breaks inside a comparison field from the
//! text alone, and pairs the two fields by provision. Two consequences are
//! visible in Word:
//!
//! * a wrapped line that happens to begin with a provision-like word
//!   (「第九条の三…」「イ、第四号イ…」「（１）」とあるのは…」) starts a new
//!   paragraph, although the original sets it at the continuation indent.
//!   The body text has the same defect (「次項及び…」 after a column ending
//!   in 「。」 inside a parenthesis, 「別警戒区域…」), so the
//!   paragraph-aware check [`continues_wrap`] runs on every field;
//! * inside one row, items that the original prints side by side (「一の二」
//!   opposite 「（新設）」) drift apart, because each Word cell packs its
//!   paragraphs from the top.
//!
//! Both are corrected here from the original lines, bound to the document by
//! complete field positions (the same contract as `paragraph_gaps`). Nothing
//! is decided by spelling a particular law or provision.
use crate::paragraph_gaps::{
    compact, first_gap, geometry, head_geometry, lead_extent, line_bounds, pieces, span_geometry,
    Geometry, LineGap, Pieces,
};
use kanpo_parser::{
    media::{Block, Document, Field, Inline, Row},
    trace::{Line, PageTrace, Role, Table, WordStatus},
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod levels;

/// One original line of a comparison field.
#[derive(Clone)]
struct Source {
    page: usize,
    region: usize,
    /// First non-whitespace scalar of the line in the field stream.
    pos: usize,
    text: String,
    geometry: Option<Geometry>,
    /// Where the line starts, when only its leading words share one flow.
    head: Option<Geometry>,
    /// Where the line starts and ends, when its leading and trailing words
    /// share one flow.
    span: Option<Geometry>,
    /// The first space the original sets in the line.
    gap: Option<LineGap>,
    /// How far its first Word runs along the line.
    lead: Option<f32>,
    /// The runs the original sets apart along the line.
    pieces: Option<Pieces>,
    /// The box around its Words.
    bounds: Option<[f32; 4]>,
    /// How it shares its printed line with quoted frames.
    host: Host,
}

/// How a line shares its printed line with the quoted frames an amendment
/// sets on it (「［…］」を「［…］」に改める): each frame stands centered on
/// the line, with 「 at its top right and 」 at its bottom left, and is a
/// table of its own in the stream.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Host {
    /// No frame shares its printed line.
    #[default]
    Alone,
    /// A frame follows it on the line: it ends where the frame begins, not
    /// at the column end.
    Head,
    /// It follows a frame on the line: it starts where the frame ends, not
    /// at an indent.
    Tail,
    /// A frame, or a piece of the line between two frames: neither end is
    /// the line's.
    Between,
}

fn cross_center(g: &Geometry) -> f32 {
    let cross = 1 - g.axis;
    (g.bounds[cross] + g.bounds[cross + 2]) / 2.
}

fn similar(a: &Geometry, b: &Geometry) -> bool {
    a.axis == b.axis && a.em <= 1.2 * b.em && b.em <= 1.2 * a.em
}

/// Next line of the same flow: one line pitch further along the cross axis.
fn adjacent(a: &Geometry, b: &Geometry) -> bool {
    let pitch = if a.axis == 1 {
        cross_center(a) - cross_center(b)
    } else {
        cross_center(b) - cross_center(a)
    };
    similar(a, b) && (0.8 * a.em.min(b.em)..=2. * a.em.max(b.em)).contains(&pitch)
}

/// The indentation level a provision marker is set at in a comparison cell:
/// articles, paragraphs (項) and supplementary headings at the cell top, items
/// (号) one em in, subdivisions (イ・ロ) two, and `（１）` three. Headings in
/// parentheses, omission marks and unmarked text give no level.
fn marker_level(text: &str) -> Option<usize> {
    const KANJI: &str = "〇一二三四五六七八九十百千";
    const IROHA: &str = "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス";
    let t = text.trim_start();
    let mut chars = t.chars();
    let first = chars.next()?;
    let digit = |c: char| c.is_ascii_digit() || ('０'..='９').contains(&c);
    if let Some(rest) = t.strip_prefix('第') {
        let n = rest
            .chars()
            .take_while(|c| KANJI.contains(*c) || digit(*c))
            .count();
        // An article starts at the cell top. 「第三号中」「第二項」 never start
        // a provision, so they are measured against the same top level.
        return (n > 0 && matches!(rest.chars().nth(n), Some('条' | '号' | '項'))).then_some(0);
    }
    if t.starts_with("附則") || t.starts_with("別表") || digit(first) {
        return Some(0);
    }
    if KANJI.contains(first) {
        return Some(1);
    }
    if IROHA.contains(first) {
        return Some(2);
    }
    if let Some(rest) = t.strip_prefix('（') {
        let n = rest.chars().take_while(|c| digit(*c)).count();
        if n > 0 && rest.chars().nth(n) == Some('）') {
            return Some(3);
        }
    }
    None
}

/// An article line (「第五条」「第十五条の四の五」).
fn article_start(text: &str) -> bool {
    const KANJI: &str = "〇一二三四五六七八九十百千";
    let Some(rest) = text.trim().strip_prefix('第') else {
        return false;
    };
    let n = rest
        .chars()
        .take_while(|c| KANJI.contains(*c) || c.is_ascii_digit() || ('０'..='９').contains(c))
        .count();
    n > 0 && rest.chars().nth(n) == Some('条')
}

/// A line that is only one short bracketed mark (「（新設）」「（削除）」
/// 「〔条を削る。〕」「［表略］」).
fn lone_mark(text: &str) -> bool {
    let t = text.trim();
    let mut chars = t.chars();
    let (Some(open), Some(close)) = (chars.next(), chars.next_back()) else {
        return false;
    };
    let inner = chars.as_str();
    matches!((open, close), ('（', '）') | ('〔', '〕') | ('［', '］'))
        && !inner.is_empty()
        && inner.chars().count() <= 10
        && !inner.contains(['（', '）', '〔', '〕', '［', '］'])
}

/// Indentation of `g` in ems from `top`, when it lies on the em grid.
fn level(g: &Geometry, top: f32) -> Option<usize> {
    let d = (g.bounds[g.axis] - top) / g.em;
    (d > -0.25 && (d - d.round()).abs() <= 0.25).then(|| d.round().max(0.) as usize)
}

/// Whether original line `b` continues the wrapped line `a` although the
/// parser started a paragraph at it. `a` must run to the end of the column;
/// `b` must sit at the continuation indent of `a`'s paragraph (`a`'s own
/// indent, or one em deeper after a first line) where its marker would not
/// be set if it began a provision.
fn continues(a: &Geometry, a_text: &str, b: &Geometry, b_text: &str, region: &[&Geometry]) -> bool {
    // After a full stop, an item or subdivision marker begins a new provision
    // even where a nested frame shifts the indentation grid.
    if a_text.trim_end().ends_with('。') && matches!(marker_level(b_text), Some(1..)) {
        return false;
    }
    if !adjacent(a, b) {
        return false;
    }
    let axis = a.axis;
    let em = a.em.min(b.em);
    let peers = region.iter().filter(|g| similar(g, a)).collect::<Vec<_>>();
    let Some(top) = peers.iter().map(|g| g.bounds[axis]).reduce(f32::min) else {
        return false;
    };
    let Some(end) = peers.iter().map(|g| g.bounds[axis + 2]).reduce(f32::max) else {
        return false;
    };
    if end - a.bounds[axis + 2] > 0.5 * em {
        return false;
    }
    let (Some(la), Some(lb)) = (level(a, top), level(b, top)) else {
        return false;
    };
    if lb == 0 || !(lb == la || lb == la + 1) {
        return false;
    }
    let text = b_text.trim_start();
    if text.starts_with(['（', '(', '〔', '［']) && marker_level(text) != Some(3) {
        return false;
    }
    match marker_level(text) {
        Some(expected) => lb != expected,
        None => lb == la + 1,
    }
}

/// The innermost bracket opened in `text` and still open at its end: the
/// sentence runs on, so no provision can end or begin there.
///
/// A closing bracket closes everything opened since its own opening one: an
/// amendment quotes fragments with unbalanced brackets (「事業年度（以下第十七
/// 項まで」), which end with the quotation. A closing bracket without an
/// opening one (「）を」) closes nothing.
fn open_bracket(text: &str) -> Option<char> {
    const PAIRS: [(char, char); 7] = [
        ('（', '）'),
        ('(', ')'),
        ('「', '」'),
        ('『', '』'),
        ('〔', '〕'),
        ('［', '］'),
        ('【', '】'),
    ];
    let mut stack = Vec::new();
    for c in text.chars() {
        if PAIRS.iter().any(|p| p.0 == c) {
            stack.push(c);
        } else if let Some(&(open, _)) = PAIRS.iter().find(|p| p.1 == c) {
            if let Some(at) = stack.iter().rposition(|&o| o == open) {
                stack.truncate(at);
            }
        }
    }
    stack.pop()
}

/// The paragraph a line belongs to, as far as this region shows it.
struct Paragraph<'a> {
    /// Its first original line, when it starts in this region.
    first: Option<&'a Geometry>,
    /// Its earliest continuation line in this region (the line after `first`,
    /// or the region's first line of a paragraph begun earlier).
    rest: Option<&'a Geometry>,
    /// Whether `first` begins with a label (「一　…」「・…」).
    labelled: bool,
    /// Where the label of `first` ends, before its space (「注１」).
    hang: Option<f32>,
    /// The innermost bracket still open at the end of line `a`.
    open: Option<char>,
}

/// Next line of the same flow, where a sideways run (「MHz」) widens a line
/// and the original sets the lines around it further apart: at most one em
/// of space between the two lines.
fn adjacent_across(a: &Geometry, b: &Geometry) -> bool {
    if adjacent(a, b) {
        return true;
    }
    let cross = 1 - a.axis;
    let em = a.em.min(b.em);
    let wide = |g: &Geometry| g.bounds[cross + 2] - g.bounds[cross] > 1.2 * g.em;
    // Vertical lines run right to left, horizontal ones top to bottom.
    let space = if a.axis == 1 {
        a.bounds[cross] - b.bounds[cross + 2]
    } else {
        b.bounds[cross] - a.bounds[cross + 2]
    };
    similar(a, b) && (wide(a) || wide(b)) && (-0.25 * em..=em).contains(&space)
}

/// Whether the original ends a paragraph at line `a` although the parser runs
/// it on into the next line `b` of a comparison field: `a` stops at least two
/// ems short of the column end, which no wrapped line does (「（略）」 before
/// 「②　前項の場合…」, a heading before its article), and `b` is the next
/// line, or the one after an empty line. Where cells of a table
/// share the field's columns (two lines on one column), the column end of
/// the field says nothing about a cell's.
fn ends_paragraph(a: &Geometry, b: &Geometry, region: &[&Geometry]) -> bool {
    let em = a.em.min(b.em);
    let lanes = |g: &Geometry| {
        region.iter().any(|o| {
            o.axis == g.axis
                && (cross_center(o) - cross_center(g)).abs() <= 0.25 * em
                && (o.bounds[g.axis + 2] <= g.bounds[g.axis]
                    || g.bounds[g.axis + 2] <= o.bounds[g.axis])
        })
    };
    // The next line, or the one after an empty line.
    let pitch = if a.axis == 1 {
        cross_center(a) - cross_center(b)
    } else {
        cross_center(b) - cross_center(a)
    };
    similar(a, b)
        && (adjacent_across(a, b) || (0.8 * em..=4. * em).contains(&pitch))
        && !lanes(a)
        && !lanes(b)
        && column_end(a, region).is_some_and(|end| end - a.bounds[a.axis + 2] >= 2. * em)
}

/// A line that begins like a provision label or a heading.
fn shaped(text: &str) -> bool {
    let text = text.trim_start();
    marker_level(text).is_some()
        || text.chars().next().is_some_and(|c| {
            "（(〔［【・".contains(c) || ('①'..='⒇').contains(&c) || ('⒜'..='⒵').contains(&c)
        })
}

/// The furthest end of the lines set like `a` in its region: the column end.
fn column_end(a: &Geometry, region: &[&Geometry]) -> Option<f32> {
    region
        .iter()
        .filter(|g| similar(g, a))
        .map(|g| g.bounds[a.axis + 2])
        .reduce(f32::max)
}

/// The extent of the lines set like `a` in its region that share its stretch
/// of the axis: the start and the end of `a`'s column. A region read as one
/// may hold several columns of a page side by side; their lines lie apart.
fn column_of(a: &Geometry, region: &[&Geometry]) -> Option<(f32, f32)> {
    let axis = a.axis;
    region
        .iter()
        .filter(|g| similar(g, a) && g.bounds[axis] < a.bounds[axis + 2] && a.bounds[axis] < g.bounds[axis + 2])
        .map(|g| (g.bounds[axis], g.bounds[axis + 2]))
        .reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)))
}

/// Whether the runs after the first are short items set apart (a page
/// number, a price, a year), not a second column of text the trace read into
/// the same line: each is no longer than the space before it or half the
/// first run.
fn short_tail(p: &Pieces) -> bool {
    let first = p.runs[0][1] - p.runs[0][0];
    p.runs.windows(2).all(|w| w[1][1] - w[1][0] <= (w[1][0] - w[0][1]).max(0.5 * first))
}

/// The span of a line up to its first wide space: the text a sentence could
/// run on from (not the page number or price set apart after it).
fn text_flow(s: &Source) -> Option<Geometry> {
    let mut g = s.span?;
    if let Some(p) = s.pieces.as_ref().filter(|p| p.axis == g.axis && p.runs.len() > 1 && short_tail(p)) {
        g.bounds[g.axis + 2] = g.bounds[g.axis + 2].min(p.runs[0][1]);
    }
    Some(g)
}

/// Which lines of a region are rows of a table printed without rules: lines
/// set out in three runs or more, where an inner run starts or ends level
/// with an inner run of another such line (a column of quantities, the
/// letters of spaced-out headings set alike). A sentence with a blank in it
/// (「法律第　　　号」) has its runs wherever the words fall.
fn table_rows(lines: Vec<Option<&Pieces>>) -> Vec<bool> {
    let inner = |p: &Pieces| p.runs[1..p.runs.len() - 1].to_vec();
    let set = lines
        .iter()
        .map(|p| p.filter(|p| p.runs.len() >= 3))
        .collect::<Vec<_>>();
    set.iter()
        .enumerate()
        .map(|(k, p)| {
            let Some(p) = p else { return false };
            set.iter().enumerate().any(|(j, q)| {
                let Some(q) = q.filter(|q| j != k && q.axis == p.axis) else { return false };
                let em = p.em.min(q.em);
                p.em.max(q.em) <= 1.2 * em
                    && inner(p).iter().any(|r| {
                        inner(q).iter().any(|s| (r[0] - s[0]).abs() <= 0.25 * em || (r[1] - s[1]).abs() <= 0.25 * em)
                    })
            })
        })
        .collect()
}

/// Whether `b` is set on the line after `a`, or the one after an empty line.
fn next_line(a: &Pieces, b: &Pieces) -> bool {
    let em = a.em.min(b.em);
    // Vertical lines run right to left, horizontal ones top to bottom.
    let pitch = if a.axis == 1 { a.cross - b.cross } else { b.cross - a.cross };
    a.axis == b.axis && a.em.max(b.em) <= 1.2 * em && (0.8 * em..=4. * em).contains(&pitch)
}

/// Whether a line of one square Word (`b`, 「円」 under 「薬価」) is set on
/// the line after `a`, read along `a`'s direction.
fn next_box(a: &Pieces, b: [f32; 4]) -> bool {
    let cross = 1 - a.axis;
    let q = Pieces { axis: a.axis, em: b[cross + 2] - b[cross], cross: (b[cross] + b[cross + 2]) / 2., size: 0., runs: vec![], starts: vec![] };
    next_line(a, &q)
}

/// [`next_box`] with the square Word first.
fn next_box_before(a: [f32; 4], b: &Pieces) -> bool {
    let cross = 1 - b.axis;
    let p = Pieces { axis: b.axis, em: a[cross + 2] - a[cross], cross: (a[cross] + a[cross + 2]) / 2., size: 0., runs: vec![], starts: vec![] };
    next_line(&p, b)
}

/// Whether `g` runs to the column end. Punctuation hung below the column end
/// reaches half an em further.
fn full(g: &Geometry, end: f32, em: f32) -> bool {
    end - g.bounds[g.axis + 2] <= 0.75 * em
}

/// The most scalars a provision label takes before its space
/// (「第四十九条の二十三の七」).
const LABEL: usize = 12;

/// Whether original line `b` continues the wrapped line `a` although the
/// parser started a paragraph at it, judged against the paragraph `a` is in
/// (unlike [`continues`], which sees only the two lines).
///
/// `a` must run to the end of the column and `b` must sit on the next line at
/// the continuation indent of `a`'s paragraph: the indent of a continuation
/// line already seen, or one em off a first line (deeper after a label,
/// shallower after an indented 改正文). Where the first line and the
/// continuation share one indent, a new paragraph could start there too, so
/// only an open parenthesis, which no provision starts in, carries the line
/// on (a wrapped caption 「（…の対象となる」「一般廃棄物）」).
///
/// A provision never starts at the continuation indent, except that an item
/// or subdivision label (「イ　…」 under 「一　…次に掲げるもの」, 「②」,
/// 「・」) is set at its parent's. The original sets a space after such a
/// label (`b_gap`), so a line shaped like one continues only when its head
/// has no space (「二第三項の規定とする。」「ル漏えい電力の…」), or inside an
/// open bracket. After a full stop a line shaped like a label continues only
/// in an open parenthesis (「（…を除く。（２）において同じ。）」), as an
/// amendment may quote a lone 「 and leave a quotation open. Any other line
/// after a full stop outside brackets continues only in a comparison field
/// (`provisions`), where every paragraph begins with a label or a mark, so a
/// second sentence (「この場合において、…」) is all that sits there. In body
/// text the last line of an inserted article and the next 改正文 sit at the
/// same indent, so the break stays unless the caller has seen `b` wrap on at
/// its own indent (and passes `provisions`): merging two paragraphs is worse
/// than keeping a wrapped line apart.
fn continues_wrap(
    a: &Geometry,
    a_text: &str,
    b: &Geometry,
    b_text: &str,
    b_gap: Option<usize>,
    provisions: bool,
    paragraph: &Paragraph,
    region: &[&Geometry],
) -> bool {
    adjacent_across(a, b) && continues_paragraph(a, a_text, b, b_text, b_gap, provisions, paragraph, region)
}

/// [`continues_wrap`] without asking that `b` sit on the line after `a`: the
/// first line of the next tier ([`tier_line`]) continues the last line of the
/// tier before.
#[allow(clippy::too_many_arguments)]
fn continues_paragraph(
    a: &Geometry,
    a_text: &str,
    b: &Geometry,
    b_text: &str,
    b_gap: Option<usize>,
    provisions: bool,
    paragraph: &Paragraph,
    region: &[&Geometry],
) -> bool {
    let axis = a.axis;
    let em = a.em.min(b.em);
    let Some(end) = column_end(a, region) else {
        return false;
    };
    let full = |g: &Geometry| full(g, end, em);
    if !full(a) {
        return false;
    }
    let parenthesis = paragraph.open == Some('（');
    let at = |g: &Geometry, start: f32| (g.bounds[axis] - start).abs() <= 0.25 * em;
    let indent = match (paragraph.first, paragraph.rest) {
        (Some(first), Some(rest)) => {
            full(first)
                && ((first.bounds[axis] - rest.bounds[axis]).abs() >= 0.75 * em || parenthesis)
                && at(b, rest.bounds[axis])
        }
        (Some(first), None) => {
            // One em out of an indented first line, or one em in under a
            // label; an unlabelled line one em in is the next entry of a
            // block set in steps (an address, then 「（甲）株式会社…」).
            let d = b.bounds[axis] - first.bounds[axis];
            (d + first.em).abs() <= 0.25 * em
                || paragraph.labelled && (d - first.em).abs() <= 0.25 * em
                || parenthesis && d.abs() <= 0.25 * em
                || paragraph.hang.is_some_and(|hang| at(b, hang))
        }
        (None, Some(rest)) => at(b, rest.bounds[axis]),
        (None, None) => false,
    };
    if !indent {
        return false;
    }
    let text = b_text.trim_start();
    let shaped = shaped(text);
    let label = shaped && (b_gap.is_some_and(|n| n <= LABEL) || lone_mark(text));
    let stop = a_text.trim_end().ends_with('。');
    match paragraph.open {
        Some(open) => !(shaped && stop && open != '（'),
        None => !label && !(stop && (shaped || !provisions)),
    }
}

/// The first line `b` of the next tier of a field, moved along its axis into
/// the column of `a`, the last line of the tier before: the two columns end
/// level. A column ends where most of its lines set like `a` end (a closing
/// bracket hung below the end reaches further). Only where `b` is set like
/// `a` and every line of `b`'s tier fits in `a`'s column, so `b`'s column is
/// no longer than `a`'s.
fn tier_line(a: &Geometry, b: &Geometry, region: &[&Geometry], next: Vec<Geometry>) -> Option<Geometry> {
    let axis = a.axis;
    let em = a.em.min(b.em);
    let next = next.iter().collect::<Vec<_>>();
    if !similar(a, b) {
        return None;
    }
    let end = |lines: &[&Geometry]| {
        let ends = lines.iter().filter(|g| similar(g, a)).map(|g| g.bounds[axis + 2]).collect::<Vec<_>>();
        let count = |x: f32| ends.iter().filter(|&&y| (x - y).abs() <= 0.25 * em).count();
        let most = ends.iter().map(|&x| count(x)).max()?;
        // A tie between two ends names no column end.
        let mut at = ends.iter().copied().filter(|&x| count(x) == most);
        let first = at.next()?;
        at.all(|x| (x - first).abs() <= 0.25 * em).then_some(first)
    };
    let shift = end(region)? - end(&next)?;
    let start = |lines: &[&Geometry]| {
        lines.iter().filter(|g| similar(g, a)).map(|g| g.bounds[axis]).reduce(f32::min)
    };
    if start(&next)? + shift < start(region)? - 0.25 * em {
        return None;
    }
    let mut g = *b;
    g.bounds[axis] += shift;
    g.bounds[axis + 2] += shift;
    Some(g)
}

/// Field positions where a paragraph starts at a block, row, table or image
/// boundary rather than at a newline: no join removes those.
fn fixed_starts(documents: &[Document], field: Field) -> BTreeSet<usize> {
    fn runs(r: &[Inline], cursor: &mut usize, out: &mut BTreeSet<usize>) {
        out.insert(*cursor);
        for run in r {
            match run {
                Inline::Text { text, .. } => {
                    *cursor += text.chars().filter(|c| !c.is_whitespace()).count()
                }
                Inline::Table { table } => {
                    out.insert(*cursor);
                    *cursor += table_len(table);
                    out.insert(*cursor);
                }
                Inline::Image { .. } => {
                    out.insert(*cursor);
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    let mut cursor = 0;
    for doc in documents {
        for block in &doc.blocks {
            match block {
                Block::Paragraph { runs: r } if field == Field::Paragraph => {
                    runs(r, &mut cursor, &mut out)
                }
                Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
                    for row in rows {
                        let (r, table) = if field == Field::After {
                            (&row.after, &row.after_table)
                        } else {
                            (&row.before, &row.before_table)
                        };
                        runs(r, &mut cursor, &mut out);
                        if let Some(table) = table {
                            out.insert(cursor);
                            cursor += table_len(table);
                            out.insert(cursor);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Remove the parser's paragraph breaks before wrapped lines of `field`
/// ([`continues_wrap`]), bound to the document by field positions.
fn join_wraps(analysis: &Analysis, documents: &mut [Document], field: Field) {
    let Some((src, stream)) = sources(analysis, field) else {
        return;
    };
    let text = documents
        .iter()
        .map(|d| d.field_text(field))
        .collect::<String>();
    if !text.starts_with(&stream) {
        return;
    }
    let stream = stream.chars().collect::<Vec<_>>();
    let mut starts = crate::indents::paragraphs(documents, field)
        .into_iter()
        .map(|(start, _)| start)
        .collect::<BTreeSet<_>>();
    let fixed = fixed_starts(documents, field);
    let mut by_region: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (i, s) in src.iter().enumerate() {
        by_region.entry((s.page, s.region)).or_default().push(i);
    }
    let mut joins = BTreeSet::new();
    let mut cuts = BTreeSet::new();
    // Per line: how it is set in its column (by its text when it reaches
    // past the column end), the same with lines of spaced letters measured
    // by their runs, and the start and end of its column. Comparison fields
    // keep measuring lines by their whole span: every paragraph there begins
    // with a label or a mark, and a price set apart at a cell's end is still
    // inside the cell.
    let body = field == Field::Paragraph;
    let flow = |s: &Source| if body { text_flow(s) } else { s.span };
    let n = src.len();
    let (mut set, mut laid_out, mut measured) = (vec![None; n], vec![false; n], vec![None; n]);
    let mut columns: Vec<Option<(f32, f32)>> = vec![None; n];
    let mut rows = vec![false; n];
    let mut first_cells = vec![None; n];
    for ids in by_region.values() {
        // The column end is where text runs to, not where a page number or
        // a price set apart after it lies.
        let flows = ids.iter().map(|&i| flow(&src[i])).collect::<Vec<_>>();
        let region = flows.iter().flatten().collect::<Vec<_>>();
        for (&i, flow) in ids.iter().zip(&flows) {
            // A line reaching past the column end is set out in runs (a
            // contents entry and its page number): it is measured by its
            // text, and no sentence wraps out of it.
            laid_out[i] = matches!((&src[i].span, flow), (Some(span), Some(flow))
                if column_end(flow, &region).is_some_and(|end| span.bounds[span.axis + 2] - end > 0.75 * span.em));
            set[i] = if laid_out[i] { *flow } else { src[i].span };
            measured[i] = if body {
                set[i].or_else(|| src[i].pieces.as_ref().map(|p| {
                    let mut g = p.geometry();
                    if short_tail(p) {
                        g.bounds[g.axis + 2] = p.runs[0][1];
                    }
                    g
                }))
            } else {
                set[i]
            };
            columns[i] = measured[i].and_then(|g| {
                if body {
                    column_of(&g, &region)
                } else {
                    column_end(&g, &region).map(|end| (f32::NEG_INFINITY, end))
                }
            });
        }
        for (&i, row) in ids.iter().zip(table_rows(ids.iter().map(|&i| src[i].pieces.as_ref()).collect())) {
            rows[i] = row;
        }
        // Where the first cells of the region's rows end.
        for &i in ids {
            first_cells[i] = ids
                .iter()
                .filter(|&&j| rows[j])
                .filter_map(|&j| src[j].pieces.as_ref())
                .map(|p| p.runs[0][1])
                .reduce(f32::max);
        }
    }
    let ends = columns.iter().map(|c| c.map(|c| c.1)).collect::<Vec<_>>();
    // Whether the original ends a paragraph after line `a`, which the parser
    // ran on into the next line `b`: `a` stops at least two ems short of its
    // column end, the paragraph the parser made runs a line of its own (in
    // `a`'s region) further, `b`'s first Word would have fitted after `a`,
    // and no bracket is open. Nothing forced `a` to stop short.
    //
    // `new` is `Some(begins)` when the end is measured in `a`'s column of a
    // page whose region holds several: there, a line kept whole (`kept`)
    // does not end the paragraph, and where `a` begins a paragraph with a
    // label and its space and `b` starts level with it, no wrap sets `b`
    // there (it would stand one em off, or under the label's end), so `a`
    // needs no longer line beside it.
    let stops_short = |a: usize, b: usize, ids: &[usize], starts: &BTreeSet<usize>, new: Option<bool>| {
        let (Some(ga), Some(end)) = (measured[a], ends[a]) else { return false };
        let axis = ga.axis;
        let room = end - ga.bounds[axis + 2];
        let start = starts.range(..=src[a].pos).next_back().copied().unwrap_or(0);
        let next = starts.range(src[b].pos..).next().copied().unwrap_or(usize::MAX);
        let first = body
            && new == Some(true)
            && src[a].gap.is_some_and(|g| g.at <= LABEL)
            && measured[b].is_some_and(|gb| gb.axis == axis && (gb.bounds[axis] - ga.bounds[axis]).abs() <= 0.25 * ga.em);
        let wide = first || ids.iter().map(|&i| &src[i]).any(|s| {
            s.pos != src[a].pos
                && (start..next).contains(&s.pos)
                && s.span.is_some_and(|g| g.bounds[axis + 2] - ga.bounds[axis + 2] >= 2. * ga.em)
        });
        let open = open_bracket(&stream[start..src[b].pos].iter().collect::<String>()).is_some();
        if !body {
            // A next line set an em or more off `a`'s start begins at another
            // indent than the line that stopped short: a heading and the line
            // under it, not a wrap. A line starting under a later run of `a`
            // (a cell of a row set without rules) is the rest of that run's
            // cell (「三井不動産リアル」「ティ中国㈱」).
            let indented = measured[b].is_some_and(|gb| {
                let cell = src[a].pieces.as_ref().is_some_and(|p| {
                    p.axis == axis && p.runs[1..].iter().any(|r| (r[0] - 0.75 * ga.em..r[1]).contains(&gb.bounds[axis]))
                });
                gb.axis == axis && (gb.bounds[axis] - ga.bounds[axis]).abs() >= 0.75 * ga.em && !cell
            });
            return room >= 2. * ga.em && (wide || indented) && src[b].lead.is_some_and(|lead| lead + ga.em <= room) && !open;
        }
        // Lines starting level with `a`, set in two ems or more from its
        // column, are a block with a measure of its own (a title broken where
        // its words part, 「…共済組合の」「決算に関する公告」, or the text beside a
        // label column): `a` stops short of the block's longest line, not of
        // the column, unless the next line begins like a label or with a
        // label and its space (「掲載頁　二頁」 under 「掲載日　…」).
        let level = |i: usize| {
            measured[i].is_some_and(|g| g.axis == axis && (g.bounds[axis] - ga.bounds[axis]).abs() <= 0.25 * ga.em)
        };
        let room = match ids.iter().position(|&i| i == a) {
            Some(k)
                if level(b)
                    && !shaped(&src[b].text)
                    && src[b].gap.is_none_or(|g| g.at > LABEL)
                    && columns[a].is_some_and(|(from, _)| ga.bounds[axis] - from >= 2. * ga.em) =>
            {
                let before = ids[..=k].iter().rev().take_while(|&&i| level(i));
                let after = ids[k + 1..].iter().take_while(|&&i| level(i));
                before
                    .chain(after)
                    .chain([&b])
                    .filter_map(|&i| measured[i])
                    .map(|g| g.bounds[axis + 2])
                    .fold(ga.bounds[axis + 2], f32::max)
                    .min(end)
                    - ga.bounds[axis + 2]
            }
            _ => room,
        };
        let lead = src[b].lead.or_else(|| src[b].pieces.as_ref().map(|p| p.em));
        // The room after `a` is a column of its own where the line before
        // `a` or the line after it sets a run there (a name beside a title
        // wrapped at its column): `a` stopped at the column's end.
        let same_region = |i: usize| (src[i].page, src[i].region) == (src[a].page, src[a].region);
        let column = [a.checked_sub(1).filter(|&i| same_region(i)), Some(b).filter(|&i| same_region(i))]
            .into_iter()
            .flatten()
            .filter_map(|i| src[i].pieces.as_ref())
            .any(|p| {
                p.axis == axis
                    && p.runs[1..]
                        .iter()
                        .any(|r| r[0] > ga.bounds[axis + 2] + 0.25 * ga.em && r[0] <= end)
            });
        // The next line stopping at the same place sets a narrower measure
        // (a quotation set apart in the column), not the end of a paragraph.
        let measure = measured[b].is_some_and(|gb| {
            gb.axis == axis && (gb.bounds[axis + 2] - ga.bounds[axis + 2]).abs() <= 0.25 * ga.em
        });
        // A next line starting level with `a` that would not fit whole in
        // the room after it, and runs to the column end itself or stands in
        // a block set two ems or more into the column, may be the rest of a
        // unit set unbroken (a name wrapped at its word space, an address
        // before its building, a form label wrapped at a phrase): `a`
        // stopped short to keep it whole. Only a label and its space whose
        // head fits in the room shows the next item (「①　…」 after
        // 「…の合計額」).
        let kept = measured[b].is_some_and(|gb| {
            let head = |g: LineGap| g.label_end.map_or(g.at as f32 * gb.em, |end| end - gb.bounds[axis]);
            gb.axis == axis
                && (gb.bounds[axis] - ga.bounds[axis]).abs() <= 0.25 * ga.em
                && gb.bounds[axis + 2] - gb.bounds[axis] > room
                && (full(&gb, end, ga.em) || columns[a].is_some_and(|(from, _)| ga.bounds[axis] - from >= 2. * ga.em))
                && !src[b].gap.is_some_and(|g| g.at <= LABEL && head(g) + ga.em <= room)
        });
        room >= 2. * ga.em
            && !column
            && !measure
            && !(new.is_some() && kept)
            && wide
            && lead.is_some_and(|lead| lead + ga.em <= room)
            && !open
    };
    for w in (0..n).collect::<Vec<_>>().windows(2) {
        let (a, b) = (w[0], w[1]);
        if starts.contains(&src[b].pos) || fixed.contains(&src[b].pos) {
            continue;
        }
        let (pa, pb) = (src[a].pieces.as_ref(), src[b].pieces.as_ref());
        // A sentence keeps the direction and the size of its type from one
        // line to the next (「目次」 set large and down the page after a
        // masthead set across it).
        // One glyph alone (a stray mark the trace sets as a line) shows no type.
        let glyphs = |i: usize| compact(&src[i].text).chars().count() >= 2;
        // A line of another size starts back along the axis; one set on
        // after `a` (the small letters of a formula beside 「１−」) continues it.
        let turns = glyphs(a)
            && glyphs(b)
            && pa.zip(pb).is_some_and(|(p, q)| {
                p.axis != q.axis
                    || p.size.max(q.size) > 1.2 * p.size.min(q.size) && q.runs[0][0] < p.runs[p.runs.len() - 1][1]
            });
        // A row of a table printed without rules, or the line after one.
        // A row's last cell wraps onto the next line under that cell, and a
        // bracket left open runs on.
        // The last cell may run on from a label spaced out letter by letter
        // (「振　替　単　位　振替法の…」), so it starts where its first Word after
        // a space does. A line of text that fills the rows' first cell wraps
        // into the next row's first cell (a title wrapped beside a column of
        // names).
        let continues_cell = pa.zip(pb).is_some_and(|(p, q)| {
            let last = p.runs[p.runs.len() - 1];
            let level = |x: f32| (x - q.runs[0][0]).abs() <= 0.25 * p.em.min(q.em);
            p.axis == q.axis
                && (p.runs[1..].iter().any(|r| level(r[0]))
                    || p.runs.len() > 1 && p.starts.iter().any(|&x| x > last[0] && x < last[1] && level(x))
                    || !rows[a] && p.runs.len() == 1 && first_cells[a].is_some_and(|end| end - p.runs[0][1] <= 0.75 * p.em))
        });
        let open = || {
            let start = starts.range(..=src[a].pos).next_back().copied().unwrap_or(0);
            open_bracket(&stream[start..src[b].pos].iter().collect::<String>()).is_some()
        };
        let row = (rows[a] || rows[b])
            && !continues_cell
            && match (pa, pb) {
                (Some(p), Some(q)) => next_line(p, q),
                (Some(p), None) => src[b].bounds.is_some_and(|bb| next_box(p, bb)),
                (None, Some(q)) => src[a].bounds.is_some_and(|ba| next_box_before(ba, q)),
                (None, None) => false,
            };
        // The first line of the next region (the next tier or column block)
        // after a line that stops short.
        let region_break = (src[a].page, src[a].region) != (src[b].page, src[b].region)
            && measured[a].zip(measured[b]).is_some_and(|(ga, gb)| similar(&ga, &gb))
            && stops_short(a, b, &by_region[&(src[a].page, src[a].region)], &starts, None);
        if turns || row && !open() || region_break {
            cuts.insert(src[b].pos);
        }
    }
    for ids in by_region.values() {
        let region = ids.iter().filter_map(|&i| flow(&src[i])).collect::<Vec<_>>();
        let region = region.iter().collect::<Vec<_>>();
        // The parser may read the printed line after the region's last line
        // into another region of the page when frames stand on it.
        let mut pairs = ids.windows(2).map(|w| ([w[0], w[1]], None)).collect::<Vec<_>>();
        if let Some(&last) = ids.last() {
            if src.get(last + 1).is_some_and(|s| s.page == src[last].page && s.region != src[last].region && s.host == Host::Head) {
                pairs.push(([last, last + 1], None));
            } else if let Some(next) = src
                .get(last + 1)
                .and_then(|s| by_region.get(&(s.page, s.region)))
                .filter(|next| next[0] == last + 1)
            {
                // A paragraph may wrap from the region's last line to the
                // first line of the next region of the field (the next tier).
                pairs.push(([last, last + 1], Some(next)));
            }
        }
        for (k, (w, next)) in pairs.iter().enumerate() {
            let (a, b) = (&src[w[0]], &src[w[1]]);
            let across = a.region != b.region;
            if fixed.contains(&b.pos) || cuts.contains(&b.pos) || across && !starts.contains(&b.pos) {
                continue;
            }
            if !starts.contains(&b.pos) {
                // In body text a region may hold columns of the page side by
                // side: only the lines of `a`'s column share its lanes.
                let column = |ga: &Geometry| {
                    let axis = ga.axis;
                    region
                        .iter()
                        .copied()
                        .filter(|g| {
                            !body
                                || g.axis == axis
                                    && columns[w[0]].is_some_and(|(from, to)| g.bounds[axis] < to && from < g.bounds[axis + 2])
                        })
                        .collect::<Vec<_>>()
                };
                let begins = |i: usize| starts.contains(&src[i].pos) || cuts.contains(&src[i].pos);
                // A body line that returns to the first line's indent of its
                // paragraph, after continuation lines set at another, starts
                // the next paragraph: no wrap leaves the continuation indent.
                let outdent = || {
                    let (Some(ga), Some(gb)) = (measured[w[0]], measured[w[1]]) else { return false };
                    let axis = ga.axis;
                    let em = ga.em.min(gb.em);
                    let Some(j) = (0..=k).rev().find(|&j| begins(ids[j])) else { return false };
                    let Some(lines) = ids[j..=k]
                        .iter()
                        .map(|&i| measured[i].filter(|g| similar(g, &ga)))
                        .collect::<Option<Vec<_>>>()
                    else {
                        return false;
                    };
                    let at = |g: &Geometry, x: f32| (g.bounds[axis] - x).abs() <= 0.25 * em;
                    let first = lines[0].bounds[axis];
                    // The lines before `a` wrapped: each runs to its column end
                    // (not names set flush to the foot under one another).
                    let wrapped = ids[j..k]
                        .iter()
                        .zip(&lines)
                        .all(|(&i, g)| ends[i].is_some_and(|end| full(g, end, em)));
                    // A first line set out of its continuation lines hangs a
                    // label with its space (「①　…」 over lines one em in); a
                    // title read into the paragraph before its text has none.
                    let hangs = lines.len() >= 2 && first < lines[1].bounds[axis];
                    // Each line is one run of text: a line that sets a second
                    // run apart (a name at the foot of a 任免 entry, a line of
                    // the next column read into it) has no indent to return to.
                    let single = ids[j..=k + 1]
                        .iter()
                        .all(|&i| src[i].pieces.as_ref().is_some_and(|p| p.runs.len() == 1));
                    lines.len() >= 2
                        && single
                        && wrapped
                        && (!hangs || src[ids[j]].gap.is_some_and(|g| g.at <= LABEL))
                        && adjacent(&ga, &gb)
                        && lines[1..].iter().all(|g| at(g, lines[1].bounds[axis]))
                        && (first - lines[1].bounds[axis]).abs() >= 0.75 * em
                        && at(&gb, first)
                        && open_bracket(&stream[src[ids[j]].pos..b.pos].iter().collect::<String>()).is_none()
                };
                // The page ends a paragraph after `a` as measured in the whole
                // region, or, in body text, in `a`'s column of the page.
                let pair = measured[w[0]].zip(measured[w[1]]);
                if pair.is_some_and(|(ga, gb)| ends_paragraph(&ga, &gb, &region)) && stops_short(w[0], w[1], ids, &starts, None)
                    || body
                        && pair.is_some_and(|(ga, gb)| ends_paragraph(&ga, &gb, &column(&ga)))
                        && stops_short(w[0], w[1], ids, &starts, Some(begins(w[0])))
                    || body && outdent()
                {
                    cuts.insert(b.pos);
                }
                continue;
            }
            let (Some(ga), Some(gb)) = (&set[w[0]], &set[w[1]]) else {
                continue;
            };
            if laid_out[w[0]] {
                continue;
            }
            // The first line of the next tier, set in a column as long as
            // `a`'s, is measured where it would stand in `a`'s column: both
            // columns end level.
            let gb = match next {
                None => *gb,
                Some(next) => {
                    let Some(gb) = tier_line(ga, gb, &region, next.iter().filter_map(|&i| flow(&src[i])).collect()) else {
                        continue;
                    };
                    gb
                }
            };
            let gb = &gb;
            // A line set after a frame on its printed line starts a Word
            // paragraph only because the frame is a table: its sentence began
            // before the frame.
            let tail = |s: &Source| matches!(s.host, Host::Tail | Host::Between);
            let start = if tail(a) {
                starts.range(..=a.pos).rev().find(|p| !fixed.contains(p))
            } else {
                starts.range(..=a.pos).next_back()
            };
            let Some(&start) = start else {
                continue;
            };
            let Some(end) = column_end(ga, &region) else {
                continue;
            };
            // The paragraph's lines in this region up to `a`, as the original
            // sets them: from its first line, or from the line after one that
            // stops short of the column end (the original ended a paragraph
            // there, which the parser ran on into the next), or from the
            // line after one not bound to the original. A printed line that
            // carries frames is read through: its frames and the pieces
            // between them are not measured, and the piece before a frame
            // runs on into it.
            let mut from = k;
            let mut begins = a.pos == start;
            while !begins && from > 0 {
                let s = &src[ids[from - 1]];
                match &set[ids[from - 1]] {
                    None if s.host != Host::Alone => {}
                    None => break,
                    Some(g) => {
                        if !full(g, end, g.em.min(ga.em)) && !matches!(s.host, Host::Head | Host::Between) {
                            begins = true;
                            break;
                        }
                    }
                }
                from -= 1;
                begins = s.pos == start;
            }
            if begins && set[ids[from]].is_none() {
                continue;
            }
            // A piece after a frame does not start at an indent.
            let lines = ids[from..=k]
                .iter()
                .filter(|&&i| !tail(&src[i]))
                .filter_map(|&i| set[i].as_ref())
                .collect::<Vec<_>>();
            if lines.len() < usize::from(begins) {
                continue;
            }
            // The continuation lines seen agree on one indent; a block of
            // names and addresses set in steps (「（甲）株式会社…」 under an
            // address) has none.
            let axis = ga.axis;
            if lines[usize::from(begins)..]
                .windows(2)
                .any(|w| (w[0].bounds[axis] - w[1].bounds[axis]).abs() > 0.25 * ga.em)
            {
                continue;
            }
            let paragraph = Paragraph {
                first: begins.then(|| lines[0]),
                rest: lines.get(usize::from(begins)).copied(),
                labelled: begins
                    && (src[ids[from]].gap.is_some_and(|g| g.at <= LABEL)
                        || shaped(&src[ids[from]].text)),
                hang: begins
                    .then(|| src[ids[from]].gap)
                    .flatten()
                    .filter(|g| g.at <= LABEL)
                    .and_then(|g| g.label_end),
                open: open_bracket(&stream[start..b.pos].iter().collect::<String>()),
            };
            // In body text a second sentence shows itself by its own wrap:
            // `b` runs to the column end and the line after it goes on at
            // `b`'s indent. A paragraph beginning at `b` (a 改正文 set at the
            // continuation indent of the article before it) would return to
            // its own continuation indent on that line, and an item set under
            // `b` begins with a label and its space.
            let runs_on = || {
                let label = |s: &Source| shaped(&s.text) && (s.gap.is_some_and(|g| g.at <= LABEL) || lone_mark(&s.text));
                body && next.is_none()
                    && ids.get(k + 1) == Some(&w[1])
                    && full(gb, end, ga.em.min(gb.em))
                    && ids.get(k + 2).is_some_and(|&c| {
                        !label(&src[c])
                            && !fixed.contains(&src[c].pos)
                            && !cuts.contains(&src[c].pos)
                            && set[c].is_some_and(|gc| {
                                adjacent_across(gb, &gc)
                                    && (gc.bounds[axis] - gb.bounds[axis]).abs() <= 0.25 * gb.em.min(gc.em)
                            })
                    })
            };
            let provisions = field != Field::Paragraph || runs_on();
            let gap = b.gap.map(|g| g.at);
            let continues = if next.is_some() { continues_paragraph } else { continues_wrap };
            if continues(ga, &a.text, gb, &b.text, gap, provisions, &paragraph, &region) {
                // The joined line no longer starts a paragraph: a later
                // wrap measures against the paragraph's real first line.
                joins.insert(b.pos);
                starts.remove(&b.pos);
            }
        }
    }
    if joins.is_empty() && cuts.is_empty() {
        return;
    }
    let mut cursor = 0;
    let rebreak = |runs: &mut Vec<Inline>, cursor: &mut usize| {
        let mut at = *cursor;
        join(runs, &joins, cursor);
        cut(runs, &cuts, &mut at);
    };
    for doc in documents.iter_mut() {
        for block in &mut doc.blocks {
            match block {
                Block::Paragraph { runs } if field == Field::Paragraph => {
                    rebreak(runs, &mut cursor)
                }
                Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
                    for row in rows {
                        rebreak(side(row, field), &mut cursor);
                        let table = if field == Field::After {
                            &row.after_table
                        } else {
                            &row.before_table
                        };
                        if let Some(table) = table {
                            cursor += table_len(table);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// The words of a vertical line that stand on the printed line of the frame
/// before it in the stream (`prev`) or after it (`next`), without the bracket
/// at that frame's corner, how the line sits between the frames, and the
/// span of those frames across the line. The words must be centered on the
/// frame's cell that meets them and lie beyond it along the line. (A frame
/// continued across a tier break has a cell joined from two strips; its
/// table box spans both.)
fn framed_host(page: &PageTrace, line: &Line, prev: Option<&Table>, next: Option<&Table>) -> Option<(Vec<usize>, Host, [f32; 2])> {
    let words = line.words.iter().map(|&id| page.words.get(id)).collect::<Option<Vec<_>>>()?;
    let em = words.iter().map(|w| w.x1 - w.x0).reduce(f32::max)?;
    // The cell a quoted frame (one row of cells read down the line) begins
    // with and the one it ends with.
    let first = next.filter(|t| t.rows == 1).and_then(|t| t.cells.iter().min_by_key(|c| c.col));
    let last = prev.filter(|t| t.rows == 1).and_then(|t| t.cells.iter().max_by_key(|c| c.col));
    if !(em > 0.) || first.is_none() && last.is_none() {
        return None;
    }
    let corner = |dx: f32, dy: f32| dx.abs() <= 0.4 * em && (-0.25 * em..=0.5 * em).contains(&dy);
    let (mut lo, mut hi) = (0, words.len());
    if last.is_some_and(|c| words[0].text == "」" && corner(words[0].x0 - c.x0, words[0].y0 - c.y1)) {
        lo = 1;
    }
    if first.is_some_and(|c| hi > lo && words[hi - 1].text == "「" && corner(words[hi - 1].x1 - c.x1, c.y0 - words[hi - 1].y1)) {
        hi -= 1;
    }
    let kept = &words[lo..hi];
    // Its words run down the page (one glyph runs either way).
    let along = kept.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |b, w| {
        [b[0].min(w.x0), b[1].min(w.y0), b[2].max(w.x1), b[3].max(w.y1)]
    });
    if !kept.is_empty() && along[3] - along[1] < 0.9 * (along[2] - along[0]) {
        return None;
    }
    let on = |c: &kanpo_parser::trace::TableCell| kept.iter().all(|w| ((w.x0 + w.x1) / 2. - (c.x0 + c.x1) / 2.).abs() <= 0.3 * em);
    let tail = last.is_some_and(|c| on(c) && kept.iter().all(|w| w.y0 >= c.y1 - 0.25 * em));
    let head = first.is_some_and(|c| on(c) && kept.iter().all(|w| w.y1 <= c.y0 + 0.25 * em));
    let host = match (head, tail) {
        (false, false) => return None,
        (true, false) => Host::Head,
        (false, true) => Host::Tail,
        (true, true) => Host::Between,
    };
    let cells = [last.filter(|_| tail), first.filter(|_| head)];
    let cross = cells.iter().flatten().fold([f32::INFINITY, f32::NEG_INFINITY], |x, c| [x[0].min(c.x0), x[1].max(c.x1)]);
    Some((kept.iter().map(|w| w.id).collect(), host, cross))
}

fn sources(analysis: &Analysis, field: Field) -> Option<(Vec<Source>, String)> {
    sources_with(analysis, field, false)
}

/// [`sources`], reading the columns set beside a comparison table (`outside`:
/// the end of the notice before it, the start of the next) as body lines too.
fn sources_with(analysis: &Analysis, field: Field, outside: bool) -> Option<(Vec<Source>, String)> {
    let of_field = |role: Role| match field {
        Field::After => role == Role::After,
        Field::Before => role == Role::Before,
        Field::Paragraph => matches!(role, Role::Body | Role::Preamble) || outside && role == Role::Outside,
    };
    let mut out = Vec::new();
    let mut stream = String::new();
    let mut pos = 0;
    for (pi, page) in analysis.pages.iter().enumerate() {
        let mut counts = BTreeMap::new();
        for region in &page.regions {
            for line in &region.lines {
                for &id in &line.words {
                    *counts.entry(id).or_insert(0) += 1;
                }
            }
        }
        for (ri, region) in page.regions.iter().enumerate() {
            if !of_field(region.role) {
                continue;
            }
            let first = out.len();
            for (li, line) in region.lines.iter().enumerate() {
                let text = compact(&line.text);
                if line.table.is_none()
                    && !line.words.is_empty()
                    && line.words.iter().all(|&id| {
                        page.words
                            .get(id)
                            .is_some_and(|w| w.status == WordStatus::Used)
                    })
                {
                    let table = |i: Option<usize>| i.and_then(|i| region.lines.get(i)).and_then(|l| l.table.as_ref());
                    // A piece of a printed line that carries frames is measured
                    // by its own words, without the bracket at a frame's corner,
                    // and spans the frames across the line.
                    let framed = framed_host(page, line, table(li.checked_sub(1)), table(Some(li + 1)));
                    let (host, measured, cross) = match framed {
                        Some((ids, host, cross)) => {
                            let text = ids.iter().map(|&id| page.words[id].text.as_str()).collect::<String>();
                            (host, Line::text(text, ids), Some(cross))
                        }
                        None => (Host::Alone, line.clone(), None),
                    };
                    let widen = |g: Option<Geometry>| {
                        g.map(|mut g| {
                            if let (Some(c), 1) = (cross, g.axis) {
                                g.bounds[0] = g.bounds[0].min(c[0]);
                                g.bounds[2] = g.bounds[2].max(c[1]);
                            }
                            g
                        })
                    };
                    out.push(Source {
                        page: pi,
                        region: ri,
                        pos,
                        text: line.text.clone(),
                        geometry: widen(geometry(page, &measured, &counts)),
                        head: widen(head_geometry(page, &measured, &counts)),
                        span: widen(span_geometry(page, &measured, &counts)),
                        gap: first_gap(page, &measured, &counts),
                        lead: lead_extent(page, &measured, &counts),
                        pieces: pieces(page, &measured, &counts),
                        bounds: line_bounds(page, &measured, &counts),
                        host,
                    });
                } else {
                    // A table or an unbound line still occupies the stream;
                    // it only ends the flow of the lines around it.
                    out.push(Source {
                        page: pi,
                        region: ri,
                        pos,
                        text: line.text.clone(),
                        geometry: None,
                        head: None,
                        span: None,
                        gap: None,
                        lead: None,
                        pieces: None,
                        bounds: None,
                        host: Host::Alone,
                    });
                }
                pos += text.chars().count();
                stream.push_str(&text);
            }
            // A frame between pieces of its printed line is part of that line.
            for i in first..out.len() {
                if region.lines[i - first].table.is_some()
                    && (i > first && matches!(out[i - 1].host, Host::Head | Host::Between)
                        || out.get(i + 1).is_some_and(|s| matches!(s.host, Host::Tail | Host::Between)))
                {
                    out[i].host = Host::Between;
                }
            }
        }
    }
    let text = kanpo_parser::source_underlines::field_text(analysis, field);
    // Body lines need only spell the start of the field: material read
    // outside the body regions (a closing 附則 on a page read another way)
    // follows them, as in `indents`.
    let bound = if field == Field::Paragraph {
        !stream.is_empty() && text.starts_with(&stream)
    } else {
        stream == text
    };
    bound.then_some((out, stream))
}

fn side(row: &mut Row, field: Field) -> &mut Vec<Inline> {
    if field == Field::After {
        &mut row.after
    } else {
        &mut row.before
    }
}

/// A field with no text, table or image.
fn blank(runs: &[Inline]) -> bool {
    runs.iter()
        .all(|r| matches!(r, Inline::Text { text, .. } if text.trim().is_empty()))
}

/// Field scalars of an embedded table, as `Document::field_text` counts them.
fn table_len(table: &kanpo_parser::media::Table) -> usize {
    Document {
        format: String::new(),
        blocks: vec![Block::Paragraph {
            runs: vec![Inline::Table {
                table: table.clone(),
            }],
        }],
    }
    .field_text(Field::Paragraph)
    .chars()
    .count()
}

fn plain(runs: &[Inline]) -> bool {
    runs.iter().all(|r| matches!(r, Inline::Text { .. }))
}

/// Remove the paragraph break right before each scalar position in `joins`.
fn join(runs: &mut [Inline], joins: &BTreeSet<usize>, cursor: &mut usize) {
    // (inline, byte) of every newline since the last non-whitespace scalar.
    let mut pending: Vec<(usize, usize)> = Vec::new();
    let mut seen = false;
    let mut remove: Vec<(usize, usize)> = Vec::new();
    for (k, run) in runs.iter().enumerate() {
        match run {
            Inline::Text { text, .. } => {
                for (b, c) in text.char_indices() {
                    if c == '\n' {
                        pending.push((k, b));
                    } else if !c.is_whitespace() {
                        if seen && joins.contains(cursor) {
                            remove.append(&mut pending);
                        }
                        pending.clear();
                        seen = true;
                        *cursor += 1;
                    }
                }
            }
            Inline::Table { table } => {
                pending.clear();
                seen = false;
                *cursor += table_len(table);
            }
            Inline::Image { .. } => {
                pending.clear();
                seen = false;
            }
        }
    }
    for (k, b) in remove.into_iter().rev() {
        if let Inline::Text { text, .. } = &mut runs[k] {
            text.remove(b);
        }
    }
}

/// Start a paragraph right before each scalar position in `cuts` that does not
/// start one.
fn cut(runs: &mut [Inline], cuts: &BTreeSet<usize>, cursor: &mut usize) {
    let mut at: Vec<(usize, usize)> = Vec::new();
    let mut open = false;
    for (k, run) in runs.iter().enumerate() {
        match run {
            Inline::Text { text, .. } => {
                for (b, c) in text.char_indices() {
                    if c == '\n' {
                        open = false;
                    } else if !c.is_whitespace() {
                        if open && cuts.contains(cursor) {
                            at.push((k, b));
                        }
                        open = true;
                        *cursor += 1;
                    }
                }
            }
            Inline::Table { table } => {
                open = false;
                *cursor += table_len(table);
            }
            Inline::Image { .. } => open = false,
        }
    }
    for (k, b) in at.into_iter().rev() {
        if let Inline::Text { text, .. } = &mut runs[k] {
            text.insert(b, '\n');
        }
    }
}

/// Split runs before the `at`-th non-whitespace field scalar (an embedded
/// table counts its field text). The break and surrounding whitespace at the
/// cut belong to neither part. A cut inside a table splits nothing.
fn split(runs: &[Inline], at: usize) -> Option<(Vec<Inline>, Vec<Inline>)> {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let mut n = 0;
    for run in runs {
        let (text, underline) = match run {
            Inline::Text { text, underline } => (text, underline),
            Inline::Table { table } => {
                let len = table_len(table);
                if n + len <= at && n < at {
                    left.push(run.clone());
                } else if n >= at {
                    right.push(run.clone());
                } else {
                    return None;
                }
                n += len;
                continue;
            }
            Inline::Image { .. } => {
                if n < at {
                    left.push(run.clone());
                } else {
                    right.push(run.clone());
                }
                continue;
            }
        };
        let (mut l, mut r) = (String::new(), String::new());
        for c in text.chars() {
            if !c.is_whitespace() {
                n += 1;
            }
            if n <= at {
                l.push(c);
            } else {
                r.push(c);
            }
        }
        if !l.is_empty() {
            left.push(Inline::Text {
                text: l,
                underline: *underline,
            });
        }
        if !r.is_empty() {
            right.push(Inline::Text {
                text: r,
                underline: *underline,
            });
        }
    }
    let trim = |runs: &mut Vec<Inline>, end: bool| {
        while let Some(Inline::Text { text, .. }) = if end {
            runs.last_mut()
        } else {
            runs.first_mut()
        } {
            let t = if end {
                text.trim_end()
            } else {
                text.trim_start()
            }
            .to_string();
            if t.is_empty() {
                if end {
                    runs.pop();
                } else {
                    runs.remove(0);
                }
                continue;
            }
            *text = t;
            break;
        }
    };
    trim(&mut left, true);
    trim(&mut right, false);
    Some((left, right))
}

/// A row of the documents with its field stream ranges.
struct Span {
    doc: usize,
    block: usize,
    row: usize,
    start: [usize; 2],
    end: [usize; 2],
}

fn spans(documents: &[Document]) -> (Vec<Span>, [BTreeSet<usize>; 2]) {
    let mut out = Vec::new();
    let mut starts: [BTreeSet<usize>; 2] = Default::default();
    let mut cursor = [0usize; 2];
    for (d, doc) in documents.iter().enumerate() {
        for (b, block) in doc.blocks.iter().enumerate() {
            let Block::Shinkyu { rows, .. } = block else {
                continue;
            };
            for (r, row) in rows.iter().enumerate() {
                let start = cursor;
                for (fi, field) in [Field::After, Field::Before].into_iter().enumerate() {
                    let runs = if field == Field::After {
                        &row.after
                    } else {
                        &row.before
                    };
                    let table = if field == Field::After {
                        &row.after_table
                    } else {
                        &row.before_table
                    };
                    starts[fi].insert(cursor[fi]);
                    let mut fresh = true;
                    for run in runs {
                        match run {
                            Inline::Text { text, .. } => {
                                for c in text.chars() {
                                    if c == '\n' {
                                        fresh = true;
                                    } else if !c.is_whitespace() {
                                        if fresh {
                                            starts[fi].insert(cursor[fi]);
                                        }
                                        fresh = false;
                                        cursor[fi] += 1;
                                    }
                                }
                            }
                            Inline::Table { table } => {
                                cursor[fi] += table_len(table);
                                fresh = true;
                            }
                            Inline::Image { .. } => fresh = true,
                        }
                    }
                    if let Some(table) = table {
                        cursor[fi] += table_len(table);
                    }
                }
                out.push(Span {
                    doc: d,
                    block: b,
                    row: r,
                    start,
                    end: cursor,
                });
            }
        }
    }
    (out, starts)
}

/// Two paragraph-starting lines, one in each field, set on one original
/// column.
struct Pair {
    /// Stream positions of the two lines.
    line: [usize; 2],
    /// Where a row cut goes: the lines themselves, or the headings that lead
    /// them.
    lead: [usize; 2],
    /// An article, or a lone mark opposite a provision, starts its own row.
    unit: bool,
}

/// The heading paragraph (「（…）」, possibly wrapped over a few original
/// lines) set on the columns immediately before line `i`: the indices of its
/// lines.
fn heading(src: &[Source], i: usize, starts: &BTreeSet<usize>) -> Option<std::ops::Range<usize>> {
    let s = &src[i];
    let mut next = s.geometry.as_ref()?;
    let mut k = i;
    // The lines read as one parenthesis that opens at a paragraph start and
    // closes at the end of the last line.
    while i - k < 3 {
        k = k.checked_sub(1)?;
        let p = &src[k];
        let pg = p.geometry.as_ref()?;
        if p.page != s.page || p.region != s.region || !adjacent(pg, next) {
            return None;
        }
        next = pg;
        if !(starts.contains(&p.pos)
            && p.text.trim_start().starts_with('（')
            && marker_level(&p.text).is_none())
        {
            continue;
        }
        let text = src[k..i]
            .iter()
            .flat_map(|l| l.text.chars())
            .filter(|c| !c.is_whitespace())
            .collect::<Vec<_>>();
        let mut depth = 0i32;
        for (n, c) in text.iter().enumerate() {
            match c {
                '（' => depth += 1,
                '）' => depth -= 1,
                _ => {}
            }
            if depth <= 0 {
                return (n + 1 == text.len() && depth == 0).then_some(k..i);
            }
        }
        return None;
    }
    None
}

fn aligned(a: &Geometry, b: &Geometry) -> bool {
    similar(a, b) && (cross_center(a) - cross_center(b)).abs() <= 0.25 * a.em.min(b.em)
}

/// A heading just before a synchronised line moves with it when the other
/// field has no line at the heading's columns.
fn lead(src: &[Source], other: &[Source], i: usize, starts: &BTreeSet<usize>) -> usize {
    let Some(lines) = heading(src, i, starts) else {
        return src[i].pos;
    };
    let empty = src[lines.clone()].iter().all(|h| {
        let Some(hg) = &h.geometry else { return false };
        !other.iter().any(|o| {
            o.page == h.page
                && o.geometry.as_ref().is_some_and(|og| {
                    similar(og, hg) && (cross_center(og) - cross_center(hg)).abs() <= 0.5 * hg.em
                })
        })
    });
    if empty {
        src[lines.start].pos
    } else {
        src[i].pos
    }
}

/// Every paragraph start of `after` with exactly one paragraph start of
/// `before` on the same original column.
fn synchronised(after: &[Source], before: &[Source], starts: &[BTreeSet<usize>; 2]) -> Vec<Pair> {
    let mut out = Vec::new();
    // A line that leaves its flow further on (a sideways 「MHz」) is still
    // placed by its leading words.
    let place = |s: &Source| s.geometry.or(s.head);
    for (ai, a) in after.iter().enumerate() {
        let Some(ga) = place(a) else { continue };
        let ga = &ga;
        if !starts[0].contains(&a.pos) {
            continue;
        }
        let matches = before
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.page == a.page
                    && starts[1].contains(&b.pos)
                    && place(b).is_some_and(|gb| aligned(ga, &gb))
            })
            .collect::<Vec<_>>();
        let [(bi, b)] = matches[..] else { continue };
        // Headings that both fields set on one column move together.
        let lead = match (
            heading(after, ai, &starts[0]),
            heading(before, bi, &starts[1]),
        ) {
            (Some(ha), Some(hb))
                if after[ha.start]
                    .geometry
                    .as_ref()
                    .zip(before[hb.start].geometry.as_ref())
                    .is_some_and(|(x, y)| aligned(x, y)) =>
            {
                [after[ha.start].pos, before[hb.start].pos]
            }
            _ => [
                lead(after, before, ai, &starts[0]),
                lead(before, after, bi, &starts[1]),
            ],
        };
        out.push(Pair {
            line: [a.pos, b.pos],
            lead,
            // Two omission marks need no row of their own.
            unit: article_start(&a.text)
                || article_start(&b.text)
                || lone_mark(&a.text) != lone_mark(&b.text),
        });
    }
    out
}

pub(crate) fn apply(analysis: &Analysis, documents: &mut [Document]) {
    let fields = [Field::After, Field::Before];
    let mut lines: [Option<Vec<Source>>; 2] = [None, None];
    for (fi, field) in fields.into_iter().enumerate() {
        let Some((src, stream)) = sources(analysis, field) else {
            continue;
        };
        if stream
            != documents
                .iter()
                .map(|d| d.field_text(field))
                .collect::<String>()
        {
            continue;
        }
        lines[fi] = Some(src);
    }
    // 1. Wrapped lines that the parser broke at a provision-like word.
    for (fi, field) in fields.into_iter().enumerate() {
        let Some(src) = &lines[fi] else { continue };
        let mut joins = BTreeSet::new();
        let mut by_region: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
        for (i, s) in src.iter().enumerate() {
            by_region.entry((s.page, s.region)).or_default().push(i);
        }
        for ids in by_region.values() {
            let region = ids
                .iter()
                .filter_map(|&i| src[i].geometry.as_ref())
                .collect::<Vec<_>>();
            for w in ids.windows(2) {
                let (a, b) = (&src[w[0]], &src[w[1]]);
                if let (Some(ga), Some(gb)) = (&a.geometry, &b.geometry) {
                    if continues(ga, &a.text, gb, &b.text, &region) {
                        joins.insert(b.pos);
                    }
                }
            }
        }
        if joins.is_empty() {
            continue;
        }
        let mut cursor = 0;
        for doc in documents.iter_mut() {
            for block in &mut doc.blocks {
                match block {
                    Block::Shinkyu { rows, .. } => {
                        for row in rows {
                            join(side(row, field), &joins, &mut cursor);
                            let table = if field == Field::After {
                                &row.after_table
                            } else {
                                &row.before_table
                            };
                            if let Some(table) = table {
                                cursor += table_len(table);
                            }
                        }
                    }
                    Block::Paragraph { .. } => {}
                }
            }
        }
    }
    for field in [Field::Paragraph, Field::After, Field::Before] {
        join_wraps(analysis, documents, field);
    }
    // 2. Rows realigned where both fields start a paragraph on one column.
    let (Some(after), Some(before)) = (&lines[0], &lines[1]) else {
        return;
    };
    // A field tail that the original sets beside the first line of the next
    // row's other field belongs to that row (「（削除）」 printed opposite
    // 「第十五条の四の五」, which the parser started a row with). Moving whole
    // paragraphs between neighbouring rows keeps both field streams intact.
    for _ in 0..64 {
        let (spans, starts) = spans(documents);
        let row_of = |fi: usize, pos: usize| {
            spans
                .iter()
                .position(|s| s.start[fi] <= pos && pos < s.end[fi])
        };
        let movable = |r: usize| {
            let span = &spans[r];
            let Block::Shinkyu { rows, .. } = &documents[span.doc].blocks[span.block] else {
                return false;
            };
            let row = &rows[span.row];
            row.after_table.is_none() && row.before_table.is_none()
        };
        let shift = synchronised(after, before, &starts)
            .into_iter()
            .find_map(|p| {
                let rows = [row_of(0, p.line[0])?, row_of(1, p.line[1])?];
                for fi in 0..2 {
                    let (from, to) = (rows[fi], rows[1 - fi]);
                    let (here, there) = (&spans[from], &spans[to]);
                    if to == from + 1
                        && (here.doc, here.block) == (there.doc, there.block)
                        && p.lead[1 - fi] == there.start[1 - fi]
                        && row_of(fi, p.lead[fi]) == Some(from)
                        && p.lead[fi] > here.start[fi]
                        && movable(from)
                        && movable(to)
                    {
                        return Some((from, fi, p.lead[fi] - here.start[fi]));
                    }
                }
                None
            });
        let Some((from, fi, at)) = shift else { break };
        let span = &spans[from];
        let Block::Shinkyu { rows, .. } = &mut documents[span.doc].blocks[span.block] else {
            break;
        };
        let field = [Field::After, Field::Before][fi];
        let Some((keep, mut tail)) = split(side(&mut rows[span.row], field), at) else {
            break;
        };
        *side(&mut rows[span.row], field) = keep;
        let next = side(&mut rows[span.row + 1], field);
        if !next.is_empty() {
            if let Some(Inline::Text { text, .. }) = tail.last_mut() {
                text.push('\n');
            }
        }
        tail.append(next);
        *next = tail;
    }
    let (spans, starts) = spans(documents);
    let row_of = |fi: usize, pos: usize| {
        spans
            .iter()
            .position(|s| s.start[fi] <= pos && pos < s.end[fi])
    };
    let count = |src: &[Source], from: usize, to: usize| {
        src.iter().filter(|s| from <= s.pos && s.pos < to).count()
    };
    let mut cuts: BTreeMap<usize, Vec<([usize; 2], bool)>> = BTreeMap::new();
    for p in synchronised(after, before, &starts) {
        let (Some(ra), Some(rb)) = (row_of(0, p.line[0]), row_of(1, p.line[1])) else {
            continue;
        };
        if ra != rb || row_of(0, p.lead[0]) != Some(ra) || row_of(1, p.lead[1]) != Some(ra) {
            continue;
        }
        cuts.entry(ra).or_default().push((p.lead, p.unit));
    }
    // Rows are rebuilt back to front so earlier indices stay valid.
    for (r, mut pairs) in cuts.into_iter().rev() {
        let span = &spans[r];
        let Block::Shinkyu { rows, .. } = &mut documents[span.doc].blocks[span.block] else {
            continue;
        };
        let row = &rows[span.row];
        if row.after_table.is_some() || row.before_table.is_some() {
            continue;
        }
        pairs.sort();
        pairs.dedup();
        let mut last = span.start;
        let mut chosen = Vec::new();
        for (p, unit) in pairs {
            // One field may still be at the previous cut (its counterpart
            // is blank there in the original); both may not.
            if p[0] < last[0] || p[1] < last[1] || p == last {
                continue;
            }
            // Where both fields ran the same number of lines since the last
            // cut, the Word cells already line up; only an article or a lone
            // mark opposite its counterpart still starts its own row.
            if unit || count(after, last[0], p[0]) != count(before, last[1], p[1]) {
                chosen.push(p);
                last = p;
            }
        }
        if chosen.is_empty() {
            continue;
        }
        let mut pieces = Vec::new();
        let (mut a, mut b) = (row.after.clone(), row.before.clone());
        let mut origin = span.start;
        let mut whole = true;
        for p in &chosen {
            let (Some((la, ra)), Some((lb, rb))) =
                (split(&a, p[0] - origin[0]), split(&b, p[1] - origin[1]))
            else {
                whole = false;
                break;
            };
            pieces.push(Row {
                after: la,
                before: lb,
                after_table: None,
                before_table: None,
            });
            a = ra;
            b = rb;
            origin = *p;
        }
        if !whole {
            continue;
        }
        pieces.push(Row {
            after: a,
            before: b,
            after_table: None,
            before_table: None,
        });
        // A leading piece with one empty field continues the previous row
        // (a provision carried over from the previous page).
        let mut at = span.row;
        if span.row > 0 && blank(&pieces[0].after) != blank(&pieces[0].before) {
            let prev = &mut rows[span.row - 1];
            if prev.after_table.is_none()
                && prev.before_table.is_none()
                && plain(&prev.after)
                && plain(&prev.before)
            {
                let first = pieces.remove(0);
                for (dst, src) in [
                    (&mut prev.after, first.after),
                    (&mut prev.before, first.before),
                ] {
                    if src.is_empty() {
                        continue;
                    }
                    if let Some(Inline::Text { text, .. }) = dst.last_mut() {
                        if !text.ends_with('\n') {
                            text.push('\n');
                        }
                    }
                    dst.extend(src);
                }
            }
        }
        rows.remove(at);
        for piece in pieces {
            rows.insert(at, piece);
            at += 1;
        }
    }
}

/// The body paragraphs the page sets on the very next line after the line
/// before them, by their position in the body field: no blank line parts the
/// two there.
///
/// The two lines are consecutive lines of one page, set alike and side by
/// side (in one region, or in two that follow each other, as the end of a
/// notice beside a comparison table and the start of the next). Their regions
/// must show the line pitch: the pitch at which paragraphs wrap there, the
/// same for every wrapped line set like these two. A first line set at that
/// pitch follows without a blank; one set further off (half a line of space
/// before a heading, a blank line), and every paragraph the two lines do not
/// bound, is left out.
pub(crate) fn next_line_starts(analysis: &Analysis, documents: &[Document]) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    let text = documents.iter().map(|d| d.field_text(Field::Paragraph)).collect::<String>();
    let Some((src, _)) = [true, false]
        .into_iter()
        .filter_map(|outside| sources_with(analysis, Field::Paragraph, outside))
        .find(|(_, stream)| text.starts_with(stream))
    else {
        return out;
    };
    let starts = crate::indents::paragraphs(documents, Field::Paragraph)
        .into_iter()
        .map(|(start, _)| start)
        .collect::<BTreeSet<_>>();
    // A line of one row of type, with no frame on its printed line: where it
    // sits across the lines is where its type sits.
    let set = |s: &Source| {
        s.span.or_else(|| s.pieces.as_ref().map(Pieces::geometry)).filter(|g| {
            let cross = 1 - g.axis;
            s.host == Host::Alone && g.bounds[cross + 2] - g.bounds[cross] <= 1.2 * g.em
        })
    };
    // Each line set like the line before it, after it in reading order and
    // beside it, with the pitch between the two.
    let pairs = src
        .windows(2)
        .enumerate()
        .filter_map(|(i, w)| {
            let (ga, gb) = (set(&w[0])?, set(&w[1])?);
            let axis = ga.axis;
            // Vertical lines run right to left, horizontal ones top to bottom.
            let pitch = if axis == 1 { cross_center(&ga) - cross_center(&gb) } else { cross_center(&gb) - cross_center(&ga) };
            (w[0].page == w[1].page
                && w[0].pos < w[1].pos
                && similar(&ga, &gb)
                && pitch > 0.
                && ga.bounds[axis] < gb.bounds[axis + 2]
                && gb.bounds[axis] < ga.bounds[axis + 2])
                .then_some((i + 1, pitch, ga, gb))
        })
        .collect::<Vec<_>>();
    for &(b, pitch, ga, gb) in &pairs {
        let (sa, sb) = (&src[b - 1], &src[b]);
        if !starts.contains(&sb.pos) {
            continue;
        }
        let mut wraps = pairs
            .iter()
            .filter(|&&(i, _, g, _)| {
                let (wa, wb) = (&src[i - 1], &src[i]);
                wb.page == sb.page
                    && wa.region == wb.region
                    && [sa.region, sb.region].contains(&wb.region)
                    && !starts.contains(&wb.pos)
                    && similar(&g, &ga)
            })
            .map(|w| w.1);
        let Some(usual) = wraps.next() else { continue };
        if wraps.all(|q| (q - usual).abs() <= 0.1 * ga.em) && pitch - usual <= 0.25 * ga.em.min(gb.em) {
            out.insert(sb.pos);
        }
    }
    out
}

/// A lone mark (「（新設）」「（削る）」「［新設］」) of a comparison row
/// with the lines of the facing field the page prints level with it.
///
/// The page sets a mark beside the provision it answers, on the printed line
/// of a paragraph of the facing cell, while Word stacks the paragraphs of
/// each cell from the cell's top. [`levels::level`] gives the mark the space
/// that sets it level with that paragraph in Word.
pub(crate) struct Mark {
    /// The field of the mark: 0 after, 1 before.
    pub(crate) field: usize,
    /// Where the mark starts in its field's stream.
    pub(crate) pos: usize,
    /// Where the lines printed on the mark's line start in the facing
    /// field's stream.
    pub(crate) faces: Vec<usize>,
    /// For a mark that begins its cell: the printed distance, in points,
    /// from the first line of the facing cell to the mark's line.
    pub(crate) drop: Option<f32>,
}

/// The lone marks of each comparison row, by (document, block, row).
///
/// A mark that begins its cell is taken where both it and the first line of
/// the facing cell are measured on one page, it is a paragraph of its own
/// and it stands level with a line that begins a later paragraph of the
/// facing cell, in the region of that cell's first line. A mark inside a
/// table of its cell is taken with every line inside the tables of the
/// facing cell that the same page prints level with it.
pub(crate) fn marks(analysis: &Analysis, documents: &[Document]) -> BTreeMap<(usize, usize, usize), Vec<Mark>> {
    let mut out = BTreeMap::<_, Vec<Mark>>::new();
    let bound = |field: Field| {
        sources(analysis, field)
            .filter(|(_, stream)| *stream == documents.iter().map(|d| d.field_text(field)).collect::<String>())
            .map(|(src, _)| src)
    };
    let (Some(after), Some(before)) = (bound(Field::After), bound(Field::Before)) else {
        return out;
    };
    let lines = [after, before];
    let (spans, starts) = spans(documents);
    let place = |s: &Source| s.geometry.or(s.head);
    for span in &spans {
        for fi in 0..2 {
            let other = 1 - fi;
            let line = |fi: usize| lines[fi].iter().find(|s| s.pos == span.start[fi] && span.start[fi] < span.end[fi]);
            let (Some(mark), Some(first)) = (line(fi), line(other)) else { continue };
            let end = mark.pos + compact(&mark.text).chars().count();
            if !lone_mark(&mark.text) || !(end == span.end[fi] || starts[fi].contains(&end)) || mark.page != first.page {
                continue;
            }
            let (Some(gm), Some(g0)) = (place(mark), place(first)) else { continue };
            let faces = lines[other]
                .iter()
                .filter(|s| {
                    span.start[other] < s.pos
                        && s.pos < span.end[other]
                        && starts[other].contains(&s.pos)
                        && (s.page, s.region) == (first.page, first.region)
                        && place(s).is_some_and(|g| aligned(&g, &gm))
                })
                .map(|s| s.pos)
                .collect::<Vec<_>>();
            // Vertical lines run right to left, horizontal ones top to bottom.
            let drop = if gm.axis == 1 { cross_center(&g0) - cross_center(&gm) } else { cross_center(&gm) - cross_center(&g0) };
            if !faces.is_empty() && similar(&g0, &gm) && drop >= 0.75 * gm.em.min(g0.em) {
                out.entry((span.doc, span.block, span.row)).or_default().push(Mark { field: fi, pos: mark.pos, faces, drop: Some(drop) });
            }
        }
    }
    let cells = [cell_lines(analysis, Field::After, &lines[0]), cell_lines(analysis, Field::Before, &lines[1])];
    for fi in 0..2 {
        let other = 1 - fi;
        for mark in cells[fi].iter().filter(|l| lone_mark(&l.text)) {
            let Some(span) = spans.iter().find(|s| (s.start[fi]..s.end[fi]).contains(&mark.pos)) else { continue };
            let faces = cells[other]
                .iter()
                .filter(|l| {
                    l.page == mark.page && (span.start[other]..span.end[other]).contains(&l.pos) && aligned(&l.geometry, &mark.geometry)
                })
                .map(|l| l.pos)
                .collect::<Vec<_>>();
            if !faces.is_empty() {
                out.entry((span.doc, span.block, span.row)).or_default().push(Mark { field: fi, pos: mark.pos, faces, drop: None });
            }
        }
    }
    out
}

/// A printed line inside a cell of a table of a comparison field.
struct CellLine {
    page: usize,
    /// Where it starts in the field's stream.
    pos: usize,
    text: String,
    geometry: Geometry,
}

/// The printed lines inside the table cells of `field`, whose lines are
/// `src`. A table is read where its cells spell its line of the stream, a
/// cell where its Words spell the cell and are all measured; the Words, in
/// reading order, start a new line where they leave the band across the
/// table's axis of the Word before. A table whose Words show no axis is
/// left out.
fn cell_lines(analysis: &Analysis, field: Field, src: &[Source]) -> Vec<CellLine> {
    let role = if field == Field::After { Role::After } else { Role::Before };
    let mut out: Vec<CellLine> = vec![];
    let mut sources = src.iter();
    for (pi, page) in analysis.pages.iter().enumerate() {
        for region in page.regions.iter().filter(|r| r.role == role) {
            for line in &region.lines {
                let Some(source) = sources.next().filter(|s| s.text == line.text) else { return vec![] };
                let Some(table) = &line.table else { continue };
                let mut order = table.cells.iter().collect::<Vec<_>>();
                order.sort_by_key(|c| (c.row, c.col));
                if order.iter().map(|c| compact(&c.text)).collect::<String>() != compact(&line.text) {
                    continue;
                }
                let cells = order
                    .iter()
                    .map(|c| {
                        c.words
                            .iter()
                            .map(|&id| Some((compact(&page.words.get(id)?.text), page.original_glyph_bounds(id)?)))
                            .collect::<Option<Vec<_>>>()
                            .filter(|words| words.iter().map(|w| w.0.as_str()).collect::<String>() == compact(&c.text))
                    })
                    .collect::<Vec<_>>();
                let mut axes = [0usize; 2];
                for (_, b) in cells.iter().flatten().flatten() {
                    let (w, h) = (b[2] - b[0], b[3] - b[1]);
                    if w > 1.5 * h {
                        axes[0] += 1;
                    } else if h > 1.5 * w {
                        axes[1] += 1;
                    }
                }
                if axes[0] == axes[1] {
                    continue;
                }
                let axis = if axes[1] > axes[0] { 1 } else { 0 };
                let cross = 1 - axis;
                let mut at = source.pos;
                for (cell, words) in order.iter().zip(&cells) {
                    let mut offset = 0;
                    let mut band: Option<[f32; 2]> = None;
                    for (text, b) in words.iter().flatten() {
                        let here = [b[cross], b[cross + 2]];
                        let joins = band.is_some_and(|p| p[1].min(here[1]) - p[0].max(here[0]) > 0.25 * (p[1] - p[0]).min(here[1] - here[0]));
                        match out.last_mut().filter(|_| joins) {
                            Some(l) => {
                                l.text.push_str(text);
                                let g = &mut l.geometry;
                                g.bounds = [g.bounds[0].min(b[0]), g.bounds[1].min(b[1]), g.bounds[2].max(b[2]), g.bounds[3].max(b[3])];
                                g.em = g.em.min(here[1] - here[0]);
                            }
                            None => out.push(CellLine {
                                page: pi,
                                pos: at + offset,
                                text: text.clone(),
                                geometry: Geometry { bounds: *b, em: here[1] - here[0], axis },
                            }),
                        }
                        band = Some(here);
                        offset += text.chars().count();
                    }
                    at += compact(&cell.text).chars().count();
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(top: f32, end: f32, x: f32) -> Geometry {
        Geometry {
            bounds: [x, top, x + 8., end],
            em: 8.,
            axis: 1,
        }
    }

    #[test]
    fn quotations_close_the_brackets_they_quote() {
        assert_eq!(
            open_bracket("「書類（当該書類に係る電磁的記録を含む。"),
            Some('（')
        );
        assert_eq!(open_bracket("中「いう」を「いう。"), Some('「'));
        // A quoted fragment's bracket ends with the quotation.
        assert_eq!(
            open_bracket("中「事業年度（以下第十七項まで」を「事業年度」に改める。"),
            None
        );
        // A closing bracket without its opening one closes nothing.
        assert_eq!(
            open_bracket("同条第二項中「）を」を「とし」に改める。"),
            None
        );
        assert_eq!(
            open_bracket("（法第二条（定義）に規定する者をいう。）"),
            None
        );
    }

    #[test]
    fn body_wraps_continue_at_the_paragraph_continuation_indent() {
        // Column top 0, end 336 (a hung full stop reaches 340).
        let first = g(8., 336., 100.);
        let rest = g(0., 336., 88.);
        let hung = g(0., 340., 76.);
        let region = vec![&first, &rest, &hung];
        let next = |top: f32| g(top, 200., 64.);
        let a = g(0., 336., 76.);
        let para = |open: Option<char>| Paragraph {
            first: Some(&first),
            rest: Some(&rest),
            labelled: false,
            hang: None,
            open,
        };
        // 改正文: first line one em in, continuing at the top.
        assert!(continues_wrap(
            &a,
            "土砂災害特",
            &next(0.),
            "別警戒区域又は",
            None,
            false,
            &para(Some('（')),
            &region
        ));
        assert!(continues_wrap(
            &hung,
            "一月とする。",
            &next(0.),
            "次項及び第三項において同じ。）",
            None,
            false,
            &para(Some('（')),
            &region
        ));
        // A full stop outside brackets keeps the break, even before a second
        // sentence: a date or the next paragraph of a notice sits there too.
        assert!(!continues_wrap(
            &hung,
            "合計額とする。",
            &next(0.),
            "この場合において、",
            None,
            false,
            &para(None),
            &region
        ));
        // A label or heading continues only inside an open bracket.
        assert!(continues_wrap(
            &a,
            "第百六十三条の",
            &next(0.),
            "二（マンション除却事業の実施）に",
            None,
            false,
            &para(Some('「')),
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "次に掲げるもの",
            &next(0.),
            "イ　銀行業",
            Some(1),
            false,
            &para(None),
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "次の一項を加える。",
            &next(0.),
            "14第九項",
            None,
            false,
            &para(None),
            &region
        ));
        // After a full stop, only inside an open parenthesis: an amendment may
        // quote a lone 「.
        assert!(!continues_wrap(
            &a,
            "次の一項を加える。",
            &next(0.),
            "14第九項",
            None,
            false,
            &para(Some('「')),
            &region
        ));
        assert!(continues_wrap(
            &a,
            "貸付債権を除く。",
            &next(0.),
            "（２）において同じ。）",
            None,
            false,
            &para(Some('（')),
            &region
        ));
        // A title glued onto a body: the "continuation" seen is the body's
        // first line, one em in. The next entry's first line at that indent
        // is a new paragraph.
        let title = g(0., 120., 100.);
        let body = g(8., 336., 88.);
        let glued = Paragraph {
            first: Some(&title),
            rest: Some(&body),
            labelled: false,
            hang: None,
            open: None,
        };
        assert!(!continues_wrap(
            &a,
            "（ジャマーア・アル＝ジハード））",
            &next(8.),
            "別名　⒜ジハード",
            Some(2),
            false,
            &glued,
            &region
        ));
        // Not at the continuation indent: a new paragraph.
        assert!(!continues_wrap(
            &a,
            "前の列",
            &next(8.),
            "次の段落",
            None,
            false,
            &para(None),
            &region
        ));
        // A line ending before the column end is not wrapped.
        assert!(!continues_wrap(
            &g(0., 300., 76.),
            "前の列",
            &next(0.),
            "続き",
            None,
            false,
            &para(Some('（')),
            &region
        ));
        // A paragraph whose first line and continuation share one indent
        // cannot tell a continuation from a new paragraph.
        let flush = Paragraph {
            first: Some(&rest),
            rest: Some(&rest),
            labelled: false,
            hang: None,
            open: None,
        };
        assert!(!continues_wrap(
            &a,
            "前の列",
            &next(0.),
            "続き",
            None,
            false,
            &flush,
            &region
        ));
        // A first line: the continuation is one em out of it, or one em in
        // under a label.
        let one = |first, labelled| Paragraph {
            first: Some(first),
            rest: None,
            labelled,
            hang: None,
            open: None,
        };
        assert!(continues_wrap(
            &first,
            "前の列",
            &g(0., 200., 88.),
            "続き",
            None,
            false,
            &one(&first, false),
            &region
        ));
        assert!(continues_wrap(
            &first,
            "前の列",
            &g(16., 200., 88.),
            "続き",
            None,
            false,
            &one(&first, true),
            &region
        ));
        // An unlabelled line one em in is the next entry of a block set in
        // steps (an address, then 「（甲）株式会社…」).
        assert!(!continues_wrap(
            &first,
            "番地二五寿ビル二Ｆ",
            &g(16., 200., 88.),
            "（甲）株式会社",
            None,
            false,
            &one(&first, false),
            &region
        ));
        assert!(!continues_wrap(
            &first,
            "前の列",
            &g(8., 200., 88.),
            "続き",
            None,
            false,
            &one(&first, true),
            &region
        ));
        // Begun on an earlier page: a full stop outside brackets keeps the break.
        let earlier = Paragraph {
            first: None,
            rest: Some(&rest),
            labelled: false,
            hang: None,
            open: None,
        };
        assert!(continues_wrap(
            &a,
            "前の列",
            &next(0.),
            "続き",
            None,
            false,
            &earlier,
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "終わる。",
            &next(0.),
            "続き",
            None,
            false,
            &earlier,
            &region
        ));
    }

    #[test]
    fn a_label_shaped_wrap_continues_unless_the_original_spaces_it() {
        // Column top 0, end 336: a provision whose first line is one em in.
        let first = g(8., 336., 100.);
        let rest = g(0., 336., 88.);
        let region = vec![&first, &rest];
        let a = g(0., 336., 76.);
        let next = g(0., 200., 64.);
        let para = |open| Paragraph {
            first: Some(&first),
            rest: Some(&rest),
            labelled: false,
            hang: None,
            open,
        };
        let wraps = |a_text: &str, b_text: &str, gap: Option<usize>, open: Option<char>| {
            continues_wrap(&a, a_text, &next, b_text, gap, false, &para(open), &region)
        };
        // Numerals, articles, kana and parentheses that merely begin a
        // wrapped line: the original sets no space after them.
        assert!(wraps(
            "特例法第十七条の",
            "二第三項の規定とする。",
            None,
            None
        ));
        assert!(wraps(
            "（以下「旧法」という。）",
            "第十条の規定に基づく",
            None,
            None
        ));
        assert!(wraps("隣接チャネ", "ル漏えい電力の許容値は", None, None));
        assert!(wraps(
            "の三分の二",
            "（中小企業事業主にあつては、五分の四）の額",
            None,
            None
        ));
        assert!(wraps("除いた", "第四十四条　の規定", Some(13), None));
        // A label the original spaces from its text starts a provision.
        assert!(!wraps("次に掲げるもの", "一当該個人の親族", Some(1), None));
        assert!(!wraps(
            "次に掲げる者",
            "第四十九条の二十三の七　シングル",
            Some(11),
            None
        ));
        // A lone mark or a caption after a sentence starts a paragraph.
        assert!(!wraps("事項", "（新設）", None, None));
        assert!(!wraps("ものとする。", "（定義）", None, None));
        // A full stop still keeps a label-shaped line apart.
        assert!(!wraps("ものとする。", "二第三項の規定", None, None));
    }

    #[test]
    fn a_wrap_at_the_first_lines_indent_continues_only_in_an_open_parenthesis() {
        // A caption wraps at its own indent.
        let first = g(8., 336., 100.);
        let region = vec![&first];
        let next = g(8., 56., 88.);
        let one = |open| Paragraph {
            first: Some(&first),
            rest: None,
            labelled: false,
            hang: None,
            open,
        };
        assert!(continues_wrap(
            &first,
            "（…特例の対象となる",
            &next,
            "一般廃棄物）",
            None,
            false,
            &one(Some('（')),
            &region
        ));
        assert!(!continues_wrap(
            &first,
            "前の列",
            &next,
            "次の段落",
            None,
            false,
            &one(None),
            &region
        ));
        assert!(!continues_wrap(
            &first,
            "「前の列",
            &next,
            "次の段落",
            None,
            false,
            &one(Some('「')),
            &region
        ));
    }

    #[test]
    fn provision_words_at_the_continuation_indent_continue_a_full_column() {
        // Cell top 0, end 336. Article first line at 0, continuation at 8.
        let top = g(0., 336., 100.);
        let full = g(8., 336., 88.);
        let region = vec![&top, &full];
        for text in [
            "第九条の三第一項に規定する",
            "第三号中「、第三号ハ」とあるのは",
            "イ、第四号イ及び第五号イ」とあるのは",
            "（１）」とあるのは",
            "ニ並びに第四号ニ",
        ] {
            let next = g(8., 200., 76.);
            assert!(continues(&full, "前の列", &next, text, &region), "{text}");
        }
        // The same words where a provision is set start one.
        assert!(
            !continues(&full, "前の列", &g(0., 200., 76.), "第九条　本文", &region),
            "article at the cell top"
        );
        assert!(
            !continues(&full, "前の列", &g(8., 200., 76.), "一　本文", &region),
            "item one em in"
        );
        assert!(
            !continues(&full, "前の列", &g(16., 200., 76.), "イ　本文", &region),
            "subdivision two em in"
        );
        // A line that ends before the column end is not wrapped.
        let short = g(8., 200., 88.);
        assert!(!continues(
            &short,
            "前の列",
            &g(8., 200., 76.),
            "第九条の三",
            &region
        ));
        // Headings and omission marks are never joined.
        assert!(!continues(
            &full,
            "前の列",
            &g(8., 200., 76.),
            "（新設）",
            &region
        ));
        assert!(!continues(
            &full,
            "前の列",
            &g(0., 200., 76.),
            "（削る）",
            &region
        ));
        // Unmarked text continues a first line only one em deeper.
        let first = g(8., 336., 88.);
        assert!(continues(
            &first,
            "前の列",
            &g(16., 200., 76.),
            "以下同じ。）",
            &region
        ));
        assert!(!continues(
            &first,
            "前の列",
            &g(8., 200., 76.),
            "この省令は",
            &region
        ));
        // A full stop before an item marker ends the provision.
        assert!(!continues(
            &full,
            "ものとする。",
            &g(8., 200., 76.),
            "イ総合確保法第十一条",
            &region
        ));
        assert!(continues(
            &full,
            "ものを含む。",
            &g(8., 200., 76.),
            "第十五条において同じ。）",
            &region
        ));
        // Not adjacent lines.
        assert!(!continues(
            &full,
            "前の列",
            &g(8., 200., 60.),
            "第九条の三",
            &region
        ));
    }

    fn text(t: &str) -> Inline {
        Inline::Text {
            text: t.into(),
            underline: false,
        }
    }

    #[test]
    fn joins_remove_only_the_break_before_the_proved_line() {
        let mut runs = vec![text("前の行「法\n第九条の三\n二　次")];
        let mut cursor = 0;
        join(&mut runs, &BTreeSet::from([5]), &mut cursor);
        let Inline::Text { text, .. } = &runs[0] else {
            panic!()
        };
        assert_eq!(text, "前の行「法第九条の三\n二　次");
    }

    #[test]
    fn split_keeps_styles_and_drops_the_break_at_the_cut() {
        let runs = vec![
            text("一　前\n"),
            Inline::Text {
                text: "一の二　後".into(),
                underline: true,
            },
        ];
        let (l, r) = split(&runs, 2).unwrap();
        assert_eq!(
            serde_json::to_string(&l).unwrap(),
            serde_json::to_string(&vec![text("一　前")]).unwrap()
        );
        assert!(matches!(&r[..], [Inline::Text { text, underline: true }] if text == "一の二　後"));
    }

    /// Comparison rows of a workbook original after this pass, as the
    /// (改正後, 改正前) text of each row.
    fn workbook_rows(pdf: &[u8]) -> Vec<(String, String)> {
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let analysis = &source.source_layout;
        let layout = crate::layout::Layout::new(analysis);
        let mut documents = source.documents.clone();
        crate::continuations::apply(&mut documents, &layout);
        crate::paragraph_gaps::apply(analysis, &mut documents);
        let fields = [Field::After, Field::Before].map(|f| {
            documents
                .iter()
                .map(|d| d.field_text(f))
                .collect::<String>()
        });
        apply(analysis, &mut documents);
        for (f, expected) in [Field::After, Field::Before].into_iter().zip(fields) {
            let actual = documents
                .iter()
                .map(|d| d.field_text(f))
                .collect::<String>();
            assert_eq!(actual, expected, "the field streams never change");
        }
        let flat = |runs: &[Inline]| {
            runs.iter()
                .map(|r| match r {
                    Inline::Text { text, .. } => text.clone(),
                    Inline::Table { .. } => "<表>\n".into(),
                    Inline::Image { .. } => String::new(),
                })
                .collect::<String>()
        };
        documents
            .iter()
            .flat_map(|d| &d.blocks)
            .filter_map(|b| match b {
                Block::Shinkyu { rows, .. } => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|r| (flat(&r.after), flat(&r.before)))
            .collect()
    }

    /// Body paragraphs of a workbook original after this pass, each table
    /// as 「<表>」.
    fn workbook_body(pdf: &[u8]) -> Vec<String> {
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let analysis = &source.source_layout;
        let layout = crate::layout::Layout::new(analysis);
        let mut documents = source.documents.clone();
        crate::continuations::apply(&mut documents, &layout);
        crate::paragraph_gaps::apply(analysis, &mut documents);
        apply(analysis, &mut documents);
        documents
            .iter()
            .flat_map(|d| &d.blocks)
            .filter_map(|b| match b {
                Block::Paragraph { runs } => Some(
                    runs.iter()
                        .map(|r| match r {
                            Inline::Text { text, .. } => text.clone(),
                            Inline::Table { .. } => "<表>".into(),
                            Inline::Image { .. } => String::new(),
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .flat_map(|p| p.split('\n').map(str::to_string).collect::<Vec<_>>())
            .collect()
    }

    #[test]
    fn a_line_that_frames_share_continues_into_the_next_column() {
        // No.13 p20: 「」に改め、同表第二百六十」 follows a frame down to the
        // column foot and goes on with 「一条第一号の項中「」 at the next
        // column's top. p8: 「…の表」 at a column foot goes on with
        // 「第二百五十八条…の項中「」 before a frame, read into another region.
        let body = workbook_body(include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf"));
        let has = |s: &str| body.iter().any(|p| p.contains(s));
        assert!(
            has("<表>」を「<表>」に改め、同表第二百六十一条第一号の項中「<表>」を「<表>」に改め、同表第二百六十一条第二号の項を削る。"),
            "{body:#?}"
        );
        assert!(has("同条第二十項の表第二百五十八条第一項第三号の項中「<表>"), "{body:#?}");
    }

    #[test]
    fn note_items_start_the_printed_lines_they_start() {
        // No.17 記載上の注意 (PDF pp. 2, 3, 6, 7, 11): each item starts a
        // printed line after a line that stops short of its column (「…と。）」
        // before ⑪, 「…合計額」 before ①, 「（記載上の注意）」 before 「監査役…」,
        // each beside lines of the page's other column), at the first line's
        // indent after the item before it wrapped one em in (② after ①'s full
        // second line), or level with a labelled first line that stops short
        // (④ after ③). ⑪ and ⑫ are listed after their text among the line's
        // Words.
        let body = workbook_body(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"));
        let count = |prefix: &str| body.iter().filter(|p| starts(p, prefix)).count();
        for (prefix, n) in [
            ("⑪　その他採用した重要な会計方針", 2),
            ("⑫　子会社等が採用した会計方針", 1),
            ("②　当該事業年度に係る財務諸表の①に掲げる項目に計上した額", 1),
            ("①　破産更生債権", 2),
            ("②　危険債権", 2),
            ("③　３カ月以上延滞債権", 2),
            ("④　貸出条件緩和債権", 2),
            ("⑤　正常債権", 2),
            ("④　のれんの償却に関する事項", 1),
            ("監査役（監査等委員会設置会社", 1),
        ] {
            assert_eq!(count(prefix), n, "{prefix}: {body:#?}");
        }
        assert!(body.iter().any(|p| p == "③　連結される子会社の事業年度等に関する事項"), "{body:#?}");
        // The heading stands alone wherever it is printed.
        assert!(body.iter().all(|p| !starts(p, "（記載上の注意）") || p.trim() == "（記載上の注意）"), "{body:#?}");
    }

    fn starts(text: &str, prefix: &str) -> bool {
        text.trim_start().starts_with(prefix)
    }

    #[test]
    fn a_deletion_mark_printed_opposite_the_next_rows_article_moves_into_that_row() {
        // No.3 附則: 「（削除）」 stands opposite old 第十五条の四の五, which the
        // parser starts the next row with; 第十五条の四の五（略） stands
        // opposite old 第十五条の四の四（略） under one shared heading.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-03.pdf"
        ));
        assert!(rows
            .iter()
            .any(|(a, b)| a.trim() == "（削除）" && starts(b, "第十五条の四の五　第百二条の三")));
        assert!(rows.iter().any(|(a, b)| starts(a, "（産業雇用安定助成金")
            && a.contains("第十五条の四の五　（略）")
            && !a.contains("（削除）")
            && b.contains("第十五条の四の四　（略）")
            && !b.contains("第十五条の四の五")));
    }

    #[test]
    fn a_sentence_wraps_from_the_upper_tier_into_the_lower_one() {
        // No.3 PDF p3, 改正後 附則第十五条の四の六第九項: 「…とあるのは「附則」 ends
        // the upper tier's last line at the column end, and 「第十五条の四の六
        // 第二項の規定」と、…」 starts the lower tier one em in from where its
        // column ends level with the upper one, inside the open 「.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-03.pdf"
        ));
        let lines = rows.iter().flat_map(|(a, _)| a.split('\n')).collect::<Vec<_>>();
        assert!(lines.iter().any(|l| starts(l, "９第百二十条の二及び第百四十条の三")
            && l.contains("「雇用関係助成金関係規定」とあるのは「附則第十五条の四の六第二項の規定」と、「雇用関係助成金は」")));
        assert!(!lines.iter().any(|l| starts(l, "第十五条の四の六第二項の規定」と、")));
    }

    #[test]
    fn a_heading_stops_short_above_a_line_set_one_em_in() {
        // No.9 PDF p4: 「別表第一号（第５条関係）」 stops far short of the column
        // end and 「周波数許容偏差の表」 stands one em in under it, in both
        // fields: two lines of their own.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-09.pdf"
        ));
        for side in [0, 1] {
            let lines = rows
                .iter()
                .flat_map(|r| if side == 0 { r.0.split('\n') } else { r.1.split('\n') })
                .map(str::trim)
                .collect::<Vec<_>>();
            assert!(
                lines.windows(2).any(|w| w[0] == "別表第一号（第５条関係）" && w[1] == "周波数許容偏差の表"),
                "{side}: {lines:#?}"
            );
        }
    }

    #[test]
    fn a_wrapped_heading_moves_with_the_article_it_heads() {
        // No.1: two-line headings 「（特別管理一般廃棄物である…）」 belong to
        // the article opposite 「（新設）」, not to the end of the row before.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-01.pdf"
        ));
        for article in ["第五条の十の十三", "第五条の十の十八", "第五条の十の十九"]
        {
            let (a, b) = rows
                .iter()
                .find(|(a, _)| a.contains(article))
                .unwrap_or_else(|| panic!("{article}"));
            assert!(starts(a, "（"), "{article} row starts with its heading");
            assert_eq!(b.trim(), "（新設）", "{article}");
        }
        // The old side: 「（削る）」 opposite the heading of the deleted article.
        assert!(rows.iter().any(|(a, b)| a.trim() == "（削る）"
            && starts(b, "（法第十四条の二第三項")
            && b.contains("第十条の十の三の二")));
        assert!(!rows
            .iter()
            .any(|(_, b)| b.contains("六〜八") && b.contains("（法第十四条の二第三項")));
    }

    #[test]
    fn deleted_article_marks_stand_beside_the_articles_they_delete() {
        // No.2: two ［条を削る。］ opposite old 第十一条の二 and old 第十二条（送達）.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-02.pdf"
        ));
        let deleted = rows
            .iter()
            .filter(|(a, _)| a.trim() == "［条を削る。］")
            .map(|(_, b)| b.trim_start().chars().take(6).collect::<String>())
            .collect::<Vec<_>>();
        assert_eq!(deleted, ["（送達場所等", "（送達）\n第"]);
        assert!(rows
            .iter()
            .any(|(a, b)| starts(a, "（用語）") && starts(b, "（用語）\n第十三条")));
        // Two omission marks side by side need no row of their own.
        assert!(!rows
            .iter()
            .any(|(a, _)| a.trim() == "［第三節・第四節　略］"));
    }

    #[test]
    fn new_article_marks_beside_articles_with_embedded_tables_get_their_own_rows() {
        // No.15 第二十五条: five 「（新設）」 opposite 第二条〜第六条, one of
        // which embeds a table.
        let rows = workbook_rows(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-15.pdf"
        ));
        let start = rows
            .iter()
            .position(|(a, _)| a.contains("第二条　法第二十七条"))
            .expect("第二条");
        for (k, article) in ["第二条", "第三条", "第四条", "第五条", "第六条"]
            .into_iter()
            .enumerate()
        {
            let (a, b) = &rows[start + k];
            assert!(a.contains(&format!("{article}　")), "{article}: {a}");
            assert_eq!(b.trim(), "（新設）", "{article}");
        }
        assert!(rows[start].0.contains("<表>"));
    }

    #[test]
    fn only_runs_set_level_with_another_line_make_a_table_row() {
        let line = |runs: &[[f32; 2]]| Pieces { axis: 0, em: 8., cross: 0., size: 8., runs: runs.to_vec(), starts: runs.iter().map(|r| r[0]).collect() };
        // 品名・規格単位・薬価: the quantity column ends at one place.
        let a = line(&[[91., 159.], [327., 363.], [387., 419.]]);
        let b = line(&[[91., 163.], [331., 363.], [387., 419.]]);
        // Sentences with blanks (「令和　　年　　月」) where the words fall.
        let c = line(&[[61., 140.], [160., 300.], [324., 419.]]);
        let d = line(&[[61., 200.], [220., 250.], [270., 419.]]);
        assert_eq!(table_rows(vec![Some(&a), Some(&b)]), [true, true]);
        assert_eq!(table_rows(vec![Some(&c), Some(&d)]), [false, false]);
        // Two runs (an entry and its page number) are no row.
        let e = line(&[[61., 200.], [230., 239.]]);
        assert_eq!(table_rows(vec![Some(&e), Some(&e)]), [false, false]);
    }

    #[test]
    fn a_page_number_is_set_apart_but_a_second_column_of_text_is_not() {
        let line = |runs: &[[f32; 2]]| Pieces { axis: 0, em: 8., cross: 0., size: 8., runs: runs.to_vec(), starts: vec![] };
        // 「（同三七四）　　三」、「ア　カバーあり　　345,000円」
        assert!(short_tail(&line(&[[69.8, 123.8], [230.1, 239.1]])));
        assert!(short_tail(&line(&[[123., 179.], [385., 419.]])));
        // Two columns of text the trace read as one line.
        assert!(!short_tail(&line(&[[463.2, 603.2], [634.8, 774.7]])));
    }
}
