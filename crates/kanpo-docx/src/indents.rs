//! 字下げ: each Word paragraph takes the indentation of its original lines.
//!
//! The original sets every line of a provision on an em grid below the top of
//! its column (or right of its left edge in horizontal text): 条 and 項 start
//! at the top and continue one em lower, 号 start one em lower and continue two
//! em lower, and so on. A paragraph's first line gives the first-line indent,
//! its later original lines the indent of the following lines when they agree
//! on one; when they do not (the parser joined a heading, a signature or a
//! line of another region into the paragraph), only the first line is
//! indented.
//!
//! Lines bind to Word paragraphs by scalar position in the field, as in
//! `paragraph_gaps`: when the original lines do not spell the start of the
//! field text, nothing in that field is indented.
use crate::paragraph_gaps::compact;
use kanpo_parser::{
    media::{Block, Document, Field, Inline},
    trace::{Line, PageTrace, Role, WordStatus},
    Analysis,
};
use std::collections::BTreeMap;

/// Indents deeper than this are layout (forms, signatures set at the foot),
/// not provision structure.
const MAX_LEVEL: i32 = 10;

#[derive(Default, Debug)]
pub(crate) struct Indents {
    /// Per field (Paragraph, After, Before): start position of every bound
    /// original line → its indent level in em (deeper than [`MAX_LEVEL`]
    /// too), or `None` when the line is off the em grid or not made of
    /// measured glyphs.
    lines: [BTreeMap<usize, Option<i32>>; 3],
}

/// The original lines after the first line of a Word paragraph.
#[derive(Debug, PartialEq)]
enum Rest {
    /// The paragraph is one original line.
    None,
    /// Every measured later line starts at this level: the continuation.
    Measured(i32),
    /// The later lines do not give one continuation: none is measured, they
    /// start at different levels, or they start where no provision continues
    /// (two em or more above the first line, or more than three em below
    /// it). The parser joined other material into the paragraph (a heading,
    /// a signature, a line of another region).
    Unknown,
}

fn index(f: Field) -> usize {
    match f {
        Field::Paragraph => 0,
        Field::After => 1,
        Field::Before => 2,
    }
}

fn field_of(role: Role) -> Option<Field> {
    match role {
        Role::Body | Role::Preamble => Some(Field::Paragraph),
        Role::After => Some(Field::After),
        Role::Before => Some(Field::Before),
        Role::Outside => None,
    }
}

/// A measured line: start and end along the reading axis, em, and its span
/// across the reading axis.
type Extent = (f32, f32, f32, [f32; 2]);

/// The [`Extent`] and axis of a line made of bound original glyphs: axis 1
/// for vertical lines, 0 for horizontal ones.
fn start(page: &PageTrace, line: &Line) -> Option<(Extent, usize)> {
    if line.table.is_some() || line.words.is_empty() {
        return None;
    }
    let mut u: Option<[f32; 4]> = None;
    let mut sizes = vec![];
    for &id in &line.words {
        let w = page.words.get(id)?;
        if w.status != WordStatus::Used {
            return None;
        }
        let b = page.original_glyph_bounds(id)?;
        sizes.push((b[2] - b[0], b[3] - b[1]));
        u = Some(u.map_or(b, |u| [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])]));
    }
    let u = u?;
    let (w, h) = (u[2] - u[0], u[3] - u[1]);
    if h > 1.5 * w {
        let em = sizes.iter().map(|s| s.0).reduce(f32::min)?;
        (em > 0.).then_some(((u[1], u[3], em, [u[0], u[2]]), 1))
    } else if w > 1.5 * h {
        let em = sizes.iter().map(|s| s.1).reduce(f32::min)?;
        (em > 0.).then_some(((u[0], u[2], em, [u[1], u[3]]), 0))
    } else {
        None
    }
}

/// The column of each measured line: lines whose extents along the reading
/// axis overlap share a column. A region the parser reads as one may hold
/// columns set side by side (two 段 of a horizontal form); each has its own
/// top, and a line is indented from the top of its own column. Columns side
/// by side share a band across the reading axis; lines set apart in their own
/// band (a signature at the foot, after the last full line) are not a column,
/// and the region keeps a single top.
fn columns(lines: &[Option<Extent>]) -> Vec<Option<usize>> {
    let mut order = (0..lines.len())
        .filter(|&i| lines[i].is_some())
        .collect::<Vec<_>>();
    order.sort_by(|&a, &b| lines[a].unwrap().0.total_cmp(&lines[b].unwrap().0));
    let mut out = vec![None; lines.len()];
    let (mut column, mut end) = (0, f32::NEG_INFINITY);
    for (k, i) in order.into_iter().enumerate() {
        let (s, e, _, _) = lines[i].unwrap();
        if k > 0 && s >= end {
            column += 1;
        }
        end = if k > 0 && s < end { end.max(e) } else { e };
        out[i] = Some(column);
    }
    let bands = (0..=column)
        .map(|c| {
            lines
                .iter()
                .zip(&out)
                .filter(|(_, o)| **o == Some(c))
                .filter_map(|(l, _)| l.map(|l| l.3))
                .fold([f32::INFINITY, f32::NEG_INFINITY], |b, x| {
                    [b[0].min(x[0]), b[1].max(x[1])]
                })
        })
        .collect::<Vec<_>>();
    let side_by_side = bands.iter().enumerate().all(|(a, x)| {
        bands
            .iter()
            .enumerate()
            .all(|(b, y)| a == b || (x[0] < y[1] && y[0] < x[1]))
    });
    if !side_by_side {
        for o in out.iter_mut().flatten() {
            *o = 0;
        }
    }
    out
}

/// (top, em) of every column of `lines`, by column number.
fn column_tops(lines: &[Option<Extent>], columns: &[Option<usize>]) -> BTreeMap<usize, (f32, f32)> {
    let mut out = BTreeMap::<usize, (f32, f32)>::new();
    for (l, c) in lines.iter().zip(columns) {
        if let (Some((s, _, e, _)), Some(c)) = (l, c) {
            let t = out.entry(*c).or_insert((*s, *e));
            *t = (t.0.min(*s), t.1.min(*e));
        }
    }
    out
}

impl Indents {
    pub(crate) fn new(analysis: &Analysis, documents: &[Document]) -> Self {
        let mut out = Indents::default();
        // Pass 1: the line starts of every region, and the column tops
        // (region minima) per field and axis across the document. Regions
        // outside every field are kept in reading order: the parser may
        // still write one of their lines into a field (a 条 caption or a
        // 備考 set beside a table).
        struct R {
            field: Option<usize>,
            axis: usize,
            lines: Vec<(String, Option<Extent>)>,
        }
        let mut regions = vec![];
        let mut tops: BTreeMap<(usize, usize), Vec<f32>> = BTreeMap::new();
        for page in &analysis.pages {
            for region in &page.regions {
                let field = field_of(region.role).map(index);
                let starts = region.lines.iter().map(|l| start(page, l)).collect::<Vec<_>>();
                let mut axes = [0, 0];
                for s in starts.iter().flatten() {
                    axes[s.1] += 1;
                }
                let axis = if axes[1] >= axes[0] { 1 } else { 0 };
                let lines = region
                    .lines
                    .iter()
                    .zip(&starts)
                    .map(|(line, s)| (compact(&line.text), s.filter(|s| s.1 == axis).map(|s| s.0)))
                    .collect::<Vec<_>>();
                if let Some(field) = field {
                    let measured = lines.iter().map(|l| l.1).collect::<Vec<_>>();
                    for (top, _) in column_tops(&measured, &columns(&measured)).into_values() {
                        tops.entry((field, axis)).or_default().push(top);
                    }
                }
                regions.push(R { field, axis, lines });
            }
        }
        let fields = [Field::Paragraph, Field::After, Field::Before];
        // Bind lines to scalar positions of each field. The field's own lines
        // must spell the start of the field (material no line reaches is
        // left unindented), and the Word paragraphs the whole field. An outside
        // line the field spells exactly where the field's lines leave off is
        // taken as the material between or after them (a 条 caption beside a
        // table, a closing 附則); when that reading displaces any line of the
        // field, the field's own lines are bound alone. Any other difference
        // still indents nothing in that field.
        struct Bound {
            field: usize,
            axis: usize,
            lines: Vec<(usize, Option<Extent>)>,
        }
        let mut bound: Vec<Bound> = vec![];
        for (i, &f) in fields.iter().enumerate() {
            let field = kanpo_parser::source_underlines::field_text(analysis, f)
                .chars()
                .collect::<Vec<_>>();
            if field.is_empty()
                || field.iter().collect::<String>()
                    != documents
                        .iter()
                        .map(|d| compact(&d.field_text(f)))
                        .collect::<String>()
            {
                continue;
            }
            let spells = |at: usize, text: &str| {
                let n = text.chars().count();
                at + n <= field.len() && field[at..at + n].iter().copied().eq(text.chars())
            };
            for with_outside in [true, false] {
                let mut at = 0;
                let mut out_regions = vec![];
                let mut own = false;
                let ok = regions.iter().all(|r| {
                    if r.field == Some(i) {
                        own = true;
                        let mut lines = vec![];
                        for (text, s) in &r.lines {
                            if !spells(at, text) {
                                return false;
                            }
                            lines.push((at, *s));
                            at += text.chars().count();
                        }
                        out_regions.push(Bound {
                            field: i,
                            axis: r.axis,
                            lines,
                        });
                    } else if r.field.is_none() && with_outside && own {
                        let mut lines = vec![];
                        for (text, s) in &r.lines {
                            if !text.is_empty() && spells(at, text) {
                                lines.push((at, *s));
                                at += text.chars().count();
                            } else if !lines.is_empty() {
                                break;
                            }
                        }
                        if !lines.is_empty() {
                            out_regions.push(Bound {
                                field: i,
                                axis: r.axis,
                                lines,
                            });
                        }
                    }
                    true
                });
                if ok && own {
                    bound.extend(out_regions);
                    break;
                }
            }
        }
        // Pass 2: levels from the column top. A region holding no line at the
        // top (a page of 号 only) takes the highest top of the same field
        // within four em above its own first line.
        for r in &bound {
            let measured = r.lines.iter().map(|l| l.1).collect::<Vec<_>>();
            let columns = columns(&measured);
            let column_tops = column_tops(&measured, &columns)
                .into_iter()
                .map(|(c, (min, em))| {
                    let top = tops
                        .get(&(r.field, r.axis))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|t| *t <= min + 0.25 * em && min - *t <= 4. * em)
                        .reduce(f32::min)
                        .unwrap_or(min);
                    (c, top)
                })
                .collect::<BTreeMap<_, _>>();
            for (&(position, s), c) in r.lines.iter().zip(&columns) {
                let level = match (s, c) {
                    (Some((s, _, e, _)), Some(c)) => Some((s - column_tops[c]) / e),
                    _ => None,
                }
                .filter(|l| (l - l.round()).abs() <= 0.2 && *l > -0.5)
                .map(|l| l.round() as i32);
                // An empty line shares its position with the next line, which
                // is inserted after it.
                out.lines[r.field].insert(position, level);
            }
        }
        out
    }

    /// Word indentation (left indent in twips, first-line adjustment) for the
    /// paragraph `text` starting at scalar `position`, set in `size`
    /// half-points. Where the later original lines give no one continuation,
    /// only the first line is indented. A one-line paragraph continues as
    /// [`one_line_rest`] says.
    pub(crate) fn indent(
        &self,
        field: Field,
        position: usize,
        text: &str,
        size: usize,
    ) -> Option<(i32, Option<docx_rs::SpecialIndentType>)> {
        let fi = index(field);
        let n = compact(text).chars().count();
        let (first, rest) = self.paragraph_levels(fi, position, n)?;
        let em = size as i32 * 10;
        let rest = match rest {
            Rest::Measured(rest) => rest,
            Rest::None => one_line_rest(first, text),
            // Only the first line is known: no continuation indent.
            Rest::Unknown => 0,
        };
        if first == 0 && rest == 0 {
            return None;
        }
        let special = match first.cmp(&rest) {
            std::cmp::Ordering::Greater => Some(docx_rs::SpecialIndentType::FirstLine((first - rest) * em)),
            std::cmp::Ordering::Less => Some(docx_rs::SpecialIndentType::Hanging((rest - first) * em)),
            std::cmp::Ordering::Equal => None,
        };
        Some((rest * em, special))
    }

    /// Levels of the paragraph of `n` scalars at `position`: its first
    /// original line, and the original lines after it inside the paragraph.
    fn paragraph_levels(&self, field: usize, position: usize, n: usize) -> Option<(i32, Rest)> {
        let lines = &self.lines[field];
        let first = (*lines.get(&position)?).filter(|l| *l <= MAX_LEVEL)?;
        let later = lines.range(position + 1..position + n).map(|(_, l)| *l).collect::<Vec<_>>();
        let mut measured = later.iter().flatten();
        let rest = match measured.next() {
            None if later.is_empty() => Rest::None,
            Some(&rest) if measured.all(|l| *l == rest) && (-1..=3).contains(&(rest - first)) && rest <= MAX_LEVEL => {
                Rest::Measured(rest)
            }
            _ => Rest::Unknown,
        };
        Some((first, rest))
    }
}

/// The continuation of a one-line paragraph, which Word may still wrap: its
/// measure (53 em at the usual 8 pt) is narrower than the longest original
/// lines. It follows from the paragraph's own first line and text only, the
/// way measured paragraphs of the same shape mostly continue: a label hangs
/// one em (条, 項 and 号), a sentence continues one em above its first line
/// (its 字下げ), and anything else (a caption, a date, a name) continues at
/// its first line.
fn one_line_rest(first: i32, text: &str) -> i32 {
    if label(text) {
        first + 1
    } else if text.trim_end().ends_with('。') {
        (first - 1).max(0)
    } else {
        first
    }
}

/// A paragraph opening with a label set off by a space (「一　」「第二条の二　」
/// 「イ　」「（１）　」): the shape the original sets with a hanging indent.
fn label(text: &str) -> bool {
    let t = text.trim_start();
    let Some(k) = t.chars().position(char::is_whitespace).filter(|k| (1..=12).contains(k)) else {
        return false;
    };
    // Numbering only: a date or a name before a space (「令和八年九月十五日　環境大臣」)
    // is not a label.
    t.chars().take(k).all(|c| {
        "〇一二三四五六七八九十百千第条項号のイロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス（）()ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹivx"
            .contains(c)
            || c.is_ascii_digit()
            || ('０'..='９').contains(&c)
    })
}

/// (start position, scalar count) of every Word paragraph of `field`, in the
/// order the writer emits them: text split at newlines, with tables (and
/// their cells) as separate paragraphs.
pub(crate) fn paragraphs(documents: &[Document], field: Field) -> Vec<(usize, usize)> {
    fn runs(r: &[Inline], position: &mut usize, out: &mut Vec<(usize, usize)>) {
        let mut start = *position;
        let flush = |start: usize, position: usize, out: &mut Vec<(usize, usize)>| {
            if position > start {
                out.push((start, position - start));
            }
        };
        for run in r {
            match run {
                Inline::Text { text, .. } => {
                    for c in text.chars() {
                        if c == '\n' {
                            flush(start, *position, out);
                            start = *position;
                        } else if !c.is_whitespace() {
                            *position += 1;
                        }
                    }
                }
                Inline::Table { table } => {
                    flush(start, *position, out);
                    for row in &table.rows {
                        for cell in row {
                            runs(cell, position, out);
                        }
                    }
                    start = *position;
                }
                Inline::Image { .. } => {
                    flush(start, *position, out);
                    start = *position;
                }
            }
        }
        flush(start, *position, out);
    }
    let mut position = 0;
    let mut out = vec![];
    for doc in documents {
        for block in &doc.blocks {
            match block {
                Block::Paragraph { runs: r } if field == Field::Paragraph => runs(r, &mut position, &mut out),
                Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
                    for row in rows {
                        let (r, table) = if field == Field::After {
                            (&row.after, &row.after_table)
                        } else {
                            (&row.before, &row.before_table)
                        };
                        runs(r, &mut position, &mut out);
                        if let Some(table) = table {
                            for tr in &table.rows {
                                for cell in tr {
                                    runs(cell, &mut position, &mut out);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use docx_rs::SpecialIndentType::{FirstLine, Hanging};

    /// Line starts of field After: position → level (`None`: off the em grid).
    fn indents(lines: &[(usize, Option<i32>)]) -> Indents {
        let mut out = Indents::default();
        out.lines[1] = lines.iter().copied().collect();
        out
    }
    /// A paragraph of `n` scalars: a label and a space, or plain text.
    fn para(n: usize, labelled: bool) -> String {
        if labelled { format!("イ　{}", "字".repeat(n - 1)) } else { "字".repeat(n) }
    }
    /// The indent as Word shows it: (left, first-line adjustment).
    fn shown(i: &Indents, position: usize, text: &str) -> Option<(i32, String)> {
        i.indent(Field::After, position, text, 16).map(|(l, s)| (l, format!("{s:?}")))
    }
    fn hanging(left: i32, h: i32) -> Option<(i32, String)> {
        Some((left, format!("{:?}", Some(Hanging(h)))))
    }
    fn first_line(left: i32, f: i32) -> Option<(i32, String)> {
        Some((left, format!("{:?}", Some(FirstLine(f)))))
    }

    #[test]
    fn levels_become_twips_of_the_paragraph_size() {
        let l = |v: &[(usize, i32)]| indents(&v.iter().map(|&(p, l)| (p, Some(l))).collect::<Vec<_>>());
        let i = l(&[(0, 0), (10, 1), (30, 1), (40, 2), (60, 3), (70, 3)]);
        // 条: first line at the top, continuing one em lower.
        assert_eq!(shown(&i, 0, &para(40, true)), hanging(160, 160));
        // A one-line paragraph: a label hangs one em, a sentence continues
        // one em above its first line, a caption or a date at it.
        assert_eq!(shown(&i, 40, &para(5, true)), hanging(480, 160));
        assert_eq!(shown(&i, 40, "次のように改める。"), first_line(160, 160));
        assert_eq!(shown(&i, 40, "（目的）"), Some((320, "None".into())));
        // A wrapped heading continues one em above its first line.
        assert_eq!(shown(&l(&[(0, 2), (10, 1)]), 0, &para(20, false)), first_line(160, 160));
        // Same level throughout: a plain left indent.
        assert_eq!(shown(&i, 60, &para(20, true)), Some((480, "None".into())));
        // No original line starts at the paragraph: unknown.
        assert_eq!(shown(&i, 5, &para(5, true)), None);
        // Another field has no lines.
        assert!(i.indent(Field::Before, 0, &para(40, true), 16).is_none());
    }

    #[test]
    fn labels_are_numbering_set_off_by_a_space() {
        for l in ["一　協定", "イ　非常", "２　法第", "第一条の二の三　法第", "（１）　当該", "（ii）　法第", "12　法第"] {
            assert!(label(l), "{l}");
        }
        for l in ["令和八年九月十五日　環境大臣", "第二条の次に次の一条を加える。", "（新設）", "附則", "環境大臣　石原"] {
            assert!(!label(l), "{l}");
        }
    }

    #[test]
    fn later_lines_that_disagree_leave_only_the_first_line_indented() {
        // A signature joined with a heading and a body: 6 em, 8 em, then the
        // body at 0 and 1 em.
        let glued = indents(&[(0, Some(6)), (10, Some(8)), (20, Some(0)), (30, Some(1)), (40, Some(0))]);
        assert_eq!(shown(&glued, 0, &para(50, false)), first_line(0, 960));
        // A name set at the foot six em below its company line.
        assert_eq!(shown(&indents(&[(0, Some(2)), (17, Some(8))]), 0, &para(26, false)), first_line(0, 320));
        // A line of another region at the column top after a court name.
        assert_eq!(shown(&indents(&[(0, Some(4)), (11, Some(0))]), 0, &para(27, false)), first_line(0, 640));
        // A heading at the top joined with its body: nothing to indent.
        let heading = indents(&[(0, Some(0)), (4, Some(1)), (25, Some(0))]);
        assert_eq!(shown(&heading, 0, &para(44, false)), None);
        // A line deeper than any provision (a signature at the foot).
        let deep = indents(&[(0, Some(1)), (9, Some(2)), (30, Some(12))]);
        assert_eq!(shown(&deep, 0, &para(40, false)), first_line(0, 160));
        // Lines off the em grid say nothing; the measured ones decide.
        let off = indents(&[(0, Some(1)), (10, Some(2)), (20, Some(2)), (30, None)]);
        assert_eq!(shown(&off, 0, &para(35, true)), hanging(320, 160));
        let none = indents(&[(0, Some(7)), (8, None), (17, None)]);
        assert_eq!(shown(&none, 0, &para(35, false)), first_line(0, 1120));
    }

    #[test]
    fn side_by_side_columns_split_where_line_extents_do_not_overlap() {
        let l = |s: f32, e: f32, y: f32| Some((s, e, 8., [y, y + 8.]));
        // Two 段 of a horizontal form (x 61–421 and 429–749) in one region,
        // sharing the band from y 40 down.
        let lines = [
            l(69., 421., 40.),
            l(77., 300., 50.),
            None,
            l(429., 749., 40.),
            l(437., 700., 50.),
            l(61., 400., 60.),
        ];
        let c = columns(&lines);
        assert_eq!(c, vec![Some(0), Some(0), None, Some(1), Some(1), Some(0)]);
        let tops = column_tops(&lines, &c);
        assert_eq!(tops[&0].0, 61.);
        assert_eq!(tops[&1].0, 429.);
        // Lines of one column overlap: a single column, as before.
        assert_eq!(
            columns(&[l(0., 100., 0.), l(8., 50., 10.), l(40., 120., 20.)]),
            vec![Some(0); 3]
        );
        // A signature at the foot, in its own band after the last full line,
        // is not a column: the region keeps one top.
        let foot = [
            l(0., 300., 0.),
            l(8., 280., 10.),
            l(320., 400., 20.),
            l(300., 400., 30.),
        ];
        assert_eq!(columns(&foot), vec![Some(0); 4]);
    }

    /// The Word paragraph of `field` whose text starts with `head`:
    /// (position, text).
    fn paragraph_at(docs: &[Document], field: Field, head: &str) -> (usize, String) {
        let text = docs
            .iter()
            .map(|d| compact(&d.field_text(field)))
            .collect::<String>()
            .chars()
            .collect::<Vec<_>>();
        paragraphs(docs, field)
            .into_iter()
            .map(|(p, n)| (p, text[p..p + n].iter().collect::<String>()))
            .find(|(_, t)| t.starts_with(head))
            .unwrap_or_else(|| panic!("{head}"))
    }

    /// The indent of that paragraph as the writer shows it, the label (its
    /// first `label` scalars) set off by the measured space.
    fn twips(i: &Indents, docs: &[Document], head: &str, label: usize) -> Option<(i32, String)> {
        twips_in(i, docs, Field::Paragraph, head, label)
    }
    fn twips_in(i: &Indents, docs: &[Document], field: Field, head: &str, label: usize) -> Option<(i32, String)> {
        let (p, t) = paragraph_at(docs, field, head);
        let shown = if label > 0 {
            format!(
                "{}　{}",
                t.chars().take(label).collect::<String>(),
                t.chars().skip(label).collect::<String>()
            )
        } else {
            t
        };
        i.indent(field, p, &shown, 16).map(|(l, s)| (l, format!("{s:?}")))
    }

    fn analyzed(pdf: &[u8]) -> (Indents, Vec<Document>) {
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a.articles.iter().map(|a| Document::from(&a.document)).collect::<Vec<_>>();
        (Indents::new(&a, &docs), docs)
    }

    // Indents a reader of the DOCX sees, at 8 pt (1 em = 160 twips), as
    // (left, first-line adjustment).

    #[test]
    fn a_heading_or_signature_joined_with_a_body_indents_its_first_line_only() {
        // 20260814h01768 p27: a company and its representative (6 em, the name
        // at 8 em) joined with 「合併公告」 and its body (1 em, then 0); and a
        // company at 3 em whose name sits at 10 em, joined with an address.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260814h01768/20260814h017680027.pdf"
        ));
        let first_only = |f: i32| Some((0, format!("{:?}", Some(FirstLine(f)))));
        assert_eq!(twips(&i, &docs, "（乙）株式会社ニッソーグリーン", 0), first_only(960));
        assert_eq!(twips(&i, &docs, "（甲）株式会社ＪＲ東日本ビルディング", 0), first_only(480));
        // 20260728g00168 p84: a company at 2 em, its representative at the
        // foot six em lower.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/data/native-font-aliases/20260728g001680084.pdf"
        ));
        assert_eq!(twips(&i, &docs, "（乙）株式会社Ｉｍｍｕｎｏｌｏｇｙ", 0), first_only(320));
        // 20260730g00171 p155: 「資本金の額の減少公告」 at the top joined with its
        // body (1 em, then 0): nothing is indented.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260730g00171/20260730g001710155.pdf"
        ));
        assert_eq!(twips(&i, &docs, "資本金の額の減少公告当社は", 0), None);
    }

    #[test]
    fn a_line_of_another_region_keeps_the_measured_first_line() {
        // 20260819h01771 p21: the court name at 4 em joined with the next
        // category heading at the column top.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/data/native-court-categories/20260819h017710021.pdf"
        ));
        assert_eq!(
            twips(&i, &docs, "神戸地方裁判所尼崎支部", 0),
            Some((0, format!("{:?}", Some(FirstLine(640)))))
        );
    }

    #[test]
    fn a_one_line_paragraph_continues_by_its_own_shape() {
        // 20260831h01779 p2: a 条 caption in the 新旧 table at 1 em keeps it,
        // whatever the 改正文 of the body field do.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260831h01779/20260831h017790002.pdf"
        ));
        assert_eq!(twips_in(&i, &docs, Field::After, "（一部負担金等払戻金）", 0), Some((160, "None".into())));
        // 20260907h01784 p4: a one-line 号 at 2 em hangs one em, not as far as
        // the wrapped 「（三）」 items of the same page.
        let (i, docs) = analyzed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260907h01784/20260907h017840004.pdf"
        ));
        assert_eq!(
            twips(&i, &docs, "（四）認可の年月日令和八年四月二十二日", 3),
            Some((480, format!("{:?}", Some(Hanging(160)))))
        );
    }

    #[test]
    fn captions_the_parser_reads_outside_the_body_still_bind_the_field() {
        // case-15 p1: each 条 caption 「（…の一部改正）」 sits beside a 新旧
        // table and is read as an outside line; the 条 after it starts at the
        // column top and continues one em lower.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a
            .articles
            .iter()
            .map(|a| Document::from(&a.document))
            .collect::<Vec<_>>();
        let i = Indents::new(&a, &docs);
        assert_eq!(
            twips(
                &i,
                &docs,
                "（地域における医療及び介護の総合的な確保の促進に関する法律施行規則の一部改正）",
                0
            ),
            Some((160, "None".into()))
        );
        assert_eq!(
            twips(&i, &docs, "第二条地域における医療及び介護", 3),
            Some((160, format!("{:?}", Some(Hanging(160)))))
        );
        assert_eq!(twips(&i, &docs, "附則", 0), Some((480, "None".into())));
    }

    #[test]
    fn each_column_of_a_horizontal_form_is_indented_from_its_own_top() {
        // case-17 p3: 記載上の注意 in two columns; 「２」 starts the right
        // column and its next line is one em in.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = a
            .articles
            .iter()
            .map(|a| Document::from(&a.document))
            .collect::<Vec<_>>();
        let i = Indents::new(&a, &docs);
        assert_eq!(
            twips(&i, &docs, "２特別法上の引当金は", 1),
            Some((160, format!("{:?}", Some(Hanging(160)))))
        );
        assert_eq!(
            twips(&i, &docs, "（６）賃貸等不動産の状況", 3),
            Some((320, format!("{:?}", Some(Hanging(160)))))
        );
    }

    #[test]
    fn changed_field_text_indents_nothing() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let mut docs = a.articles.iter().map(|a| Document::from(&a.document)).collect::<Vec<_>>();
        assert!(!Indents::new(&a, &docs).lines[1].is_empty());
        for doc in &mut docs {
            for block in &mut doc.blocks {
                if let Block::Shinkyu { rows, .. } = block {
                    rows[0].after.push(Inline::Text { text: "異なる原文".into(), underline: false });
                }
            }
        }
        let i = Indents::new(&a, &docs);
        assert!(i.lines[1].is_empty());
        assert!(!i.lines[2].is_empty(), "the unchanged field keeps its indents");
    }
}
