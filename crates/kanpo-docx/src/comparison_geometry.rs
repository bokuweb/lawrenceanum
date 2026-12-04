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
use crate::paragraph_gaps::{compact, geometry, head_geometry, Geometry};
use kanpo_parser::{
    media::{Block, Document, Field, Inline, Row},
    trace::{Role, WordStatus},
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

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
    /// The innermost bracket still open at the end of line `a`.
    open: Option<char>,
}

/// Whether original line `b` continues the wrapped line `a` although the
/// parser started a paragraph at it, judged against the Word paragraph `a`
/// is in (unlike [`continues`], which sees only the two lines).
///
/// `a` must run to the end of the column and `b` must sit on the next line at
/// the continuation indent of `a`'s paragraph: the indent of a continuation
/// line already seen, or one em off a first line (deeper after a label,
/// shallower after an indented 改正文). The paragraph's first line must run
/// to the column end as well: one that stops short (a title, a name or a
/// contents entry the parser glued onto what follows) did not wrap, so the
/// line after it says nothing about a continuation indent. A provision never
/// starts there, except that an item or subdivision label (「イ　…」 under
/// 「一　…次に掲げるもの」, 「②」, 「・」) is set at its parent's
/// continuation indent; so a line that begins with
/// something shaped like a provision label or a heading only continues inside
/// an open bracket, which no provision starts in; after a full stop, only in
/// an open parenthesis (「（…を除く。（２）において同じ。）」), as an
/// amendment may quote a lone 「 and leave a quotation open. A full stop
/// outside brackets keeps the break: a second sentence (「ただし、…」) and the
/// next paragraph of a notice (「なお、…」, a date) sit at the same indent, and
/// merging two paragraphs is worse than keeping a wrapped line apart.
fn continues_wrap(
    a: &Geometry,
    a_text: &str,
    b: &Geometry,
    b_text: &str,
    paragraph: &Paragraph,
    region: &[&Geometry],
) -> bool {
    if !adjacent(a, b) {
        return false;
    }
    let axis = a.axis;
    let em = a.em.min(b.em);
    let Some(end) = region
        .iter()
        .filter(|g| similar(g, a))
        .map(|g| g.bounds[axis + 2])
        .reduce(f32::max)
    else {
        return false;
    };
    // Punctuation hung below the column end reaches half an em further.
    let full = |g: &Geometry| end - g.bounds[axis + 2] <= 0.75 * em;
    if !full(a) {
        return false;
    }
    let at = |g: &Geometry, start: f32| (g.bounds[axis] - start).abs() <= 0.25 * em;
    let indent = match (paragraph.first, paragraph.rest) {
        // The continuation indent differs from the first line's, or a new
        // paragraph could start at it.
        (Some(first), Some(rest)) => {
            full(first)
                && (first.bounds[axis] - rest.bounds[axis]).abs() >= 0.75 * em
                && at(b, rest.bounds[axis])
        }
        (Some(first), None) => {
            let d = (b.bounds[axis] - first.bounds[axis]).abs();
            (d - first.em).abs() <= 0.25 * em
        }
        (None, Some(rest)) => at(b, rest.bounds[axis]),
        (None, None) => false,
    };
    if !indent {
        return false;
    }
    let text = b_text.trim_start();
    let first = text.chars().next();
    let labelled = marker_level(text).is_some()
        || first.is_some_and(|c| {
            "（(〔［【・".contains(c) || ('①'..='⒇').contains(&c) || ('⒜'..='⒵').contains(&c)
        });
    let stop = a_text.trim_end().ends_with('。');
    if labelled && (paragraph.open.is_none() || stop && paragraph.open != Some('（')) {
        return false;
    }
    paragraph.open.is_some() || !stop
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
    for ids in by_region.values() {
        let region = ids
            .iter()
            .filter_map(|&i| src[i].geometry.as_ref())
            .collect::<Vec<_>>();
        for (k, w) in ids.windows(2).enumerate() {
            let (a, b) = (&src[w[0]], &src[w[1]]);
            let (Some(ga), Some(gb)) = (&a.geometry, &b.geometry) else {
                continue;
            };
            if !starts.contains(&b.pos) || fixed.contains(&b.pos) {
                continue;
            }
            let Some(&start) = starts.range(..=a.pos).next_back() else {
                continue;
            };
            // The paragraph's lines in this region up to `a`, all bound.
            let lines = ids[..=k]
                .iter()
                .map(|&i| &src[i])
                .filter(|s| s.pos >= start)
                .collect::<Vec<_>>();
            let Some(geometries) = lines
                .iter()
                .map(|s| s.geometry.as_ref())
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let begins = lines.first().is_some_and(|s| s.pos == start);
            let paragraph = Paragraph {
                first: begins.then(|| geometries[0]),
                rest: geometries.get(usize::from(begins)).copied(),
                open: open_bracket(&stream[start..b.pos].iter().collect::<String>()),
            };
            if continues_wrap(ga, &a.text, gb, &b.text, &paragraph, &region) {
                // The joined line no longer starts a paragraph: a later
                // wrap measures against the paragraph's real first line.
                joins.insert(b.pos);
                starts.remove(&b.pos);
            }
        }
    }
    if joins.is_empty() {
        return;
    }
    let mut cursor = 0;
    for doc in documents.iter_mut() {
        for block in &mut doc.blocks {
            match block {
                Block::Paragraph { runs } if field == Field::Paragraph => {
                    join(runs, &joins, &mut cursor)
                }
                Block::Shinkyu { rows, .. } if field != Field::Paragraph => {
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
                _ => {}
            }
        }
    }
}

fn sources(analysis: &Analysis, field: Field) -> Option<(Vec<Source>, String)> {
    let of_field = |role: Role| match field {
        Field::After => role == Role::After,
        Field::Before => role == Role::Before,
        Field::Paragraph => matches!(role, Role::Body | Role::Preamble),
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
            for line in &region.lines {
                let text = compact(&line.text);
                if line.table.is_none()
                    && !line.words.is_empty()
                    && line.words.iter().all(|&id| {
                        page.words
                            .get(id)
                            .is_some_and(|w| w.status == WordStatus::Used)
                    })
                {
                    out.push(Source {
                        page: pi,
                        region: ri,
                        pos,
                        text: line.text.clone(),
                        geometry: geometry(page, line, &counts),
                        head: head_geometry(page, line, &counts),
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
                    });
                }
                pos += text.chars().count();
                stream.push_str(&text);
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
            open,
        };
        // 改正文: first line one em in, continuing at the top.
        assert!(continues_wrap(
            &a,
            "土砂災害特",
            &next(0.),
            "別警戒区域又は",
            &para(Some('（')),
            &region
        ));
        assert!(continues_wrap(
            &hung,
            "一月とする。",
            &next(0.),
            "次項及び第三項において同じ。）",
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
            &para(None),
            &region
        ));
        // A label or heading continues only inside an open bracket.
        assert!(continues_wrap(
            &a,
            "第百六十三条の",
            &next(0.),
            "二（マンション除却事業の実施）に",
            &para(Some('「')),
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "次に掲げるもの",
            &next(0.),
            "イ　銀行業",
            &para(None),
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "次の一項を加える。",
            &next(0.),
            "14第九項",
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
            &para(Some('「')),
            &region
        ));
        assert!(continues_wrap(
            &a,
            "貸付債権を除く。",
            &next(0.),
            "（２）において同じ。）",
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
            open: None,
        };
        assert!(!continues_wrap(
            &a,
            "（ジャマーア・アル＝ジハード））",
            &next(8.),
            "別名　⒜ジハード",
            &glued,
            &region
        ));
        // Not at the continuation indent: a new paragraph.
        assert!(!continues_wrap(
            &a,
            "前の列",
            &next(8.),
            "次の段落",
            &para(None),
            &region
        ));
        // A line ending before the column end is not wrapped.
        assert!(!continues_wrap(
            &g(0., 300., 76.),
            "前の列",
            &next(0.),
            "続き",
            &para(Some('（')),
            &region
        ));
        // A paragraph whose first line and continuation share one indent
        // cannot tell a continuation from a new paragraph.
        let flush = Paragraph {
            first: Some(&rest),
            rest: Some(&rest),
            open: None,
        };
        assert!(!continues_wrap(
            &a,
            "前の列",
            &next(0.),
            "続き",
            &flush,
            &region
        ));
        // A first line: the continuation is one em off it.
        let one = |first| Paragraph {
            first: Some(first),
            rest: None,
            open: None,
        };
        assert!(continues_wrap(
            &first,
            "前の列",
            &g(0., 200., 88.),
            "続き",
            &one(&first),
            &region
        ));
        assert!(continues_wrap(
            &first,
            "前の列",
            &g(16., 200., 88.),
            "続き",
            &one(&first),
            &region
        ));
        assert!(!continues_wrap(
            &first,
            "前の列",
            &g(8., 200., 88.),
            "続き",
            &one(&first),
            &region
        ));
        // Begun on an earlier page: a full stop outside brackets keeps the break.
        let earlier = Paragraph {
            first: None,
            rest: Some(&rest),
            open: None,
        };
        assert!(continues_wrap(
            &a,
            "前の列",
            &next(0.),
            "続き",
            &earlier,
            &region
        ));
        assert!(!continues_wrap(
            &a,
            "終わる。",
            &next(0.),
            "続き",
            &earlier,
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
}
