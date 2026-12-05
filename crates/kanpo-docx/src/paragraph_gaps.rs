//! Keep independent comparison items apart when native line geometry rules out
//! an ordinary wrap. Bind by complete forward field positions, never spelling.
use kanpo_parser::{
    media::{Block, Document, Field, Inline, Table},
    trace::{Line, PageTrace, Role, WordStatus},
    Analysis,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

#[derive(Clone, Copy)]
pub(crate) struct Geometry {
    pub(crate) bounds: [f32; 4],
    pub(crate) em: f32,
    pub(crate) axis: usize,
}

pub(crate) fn geometry(page: &PageTrace, line: &Line, counts: &BTreeMap<usize, usize>) -> Option<Geometry> {
    let boxes = line_boxes(page, line, counts)?;
    flow(&boxes)
}

/// Original word boxes of a line whose words are all bound to it exactly once.
fn line_boxes(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<Vec<[f32; 4]>> {
    Some(line_words(page, line, counts)?.into_iter().map(|(_, b)| b).collect())
}

/// The Words of a line, bound to it exactly once, with their original boxes,
/// in the order that spells its text: the order the line lists them in, or,
/// where it lists one out of place (a circled number read in after layout
/// comes last, 「その他採用…」「⑪」), their order along the line, when only
/// one direction of reading spells the text.
fn line_words(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<Vec<(usize, [f32; 4])>> {
    if line.table.is_some() || line.words.is_empty() {
        return None;
    }
    let mut words = vec![];
    for &id in &line.words {
        let w = page.words.get(id)?;
        if w.id != id || w.status != WordStatus::Used || counts.get(&id) != Some(&1) {
            return None;
        }
        words.push((id, page.original_glyph_bounds(id)?));
    }
    let text = compact(&line.text);
    let spells = |words: &[(usize, [f32; 4])]| {
        words.iter().map(|&(id, _)| compact(&page.words[id].text)).collect::<String>() == text
    };
    if spells(&words) {
        return Some(words);
    }
    let mut orders = [0, 1].map(|axis| {
        let mut order = words.clone();
        order.sort_by(|a, b| a.1[axis].total_cmp(&b.1[axis]));
        order
    });
    match orders.each_ref().map(|o| spells(o)) {
        [true, false] => Some(std::mem::take(&mut orders[0])),
        [false, true] => Some(std::mem::take(&mut orders[1])),
        [true, true] if orders[0].iter().map(|w| w.0).eq(orders[1].iter().map(|w| w.0)) => {
            Some(std::mem::take(&mut orders[0]))
        }
        _ => None,
    }
}

/// The geometry of the leading words of a line, up to the first word that
/// leaves its flow (a sideways 「MHz」 in a vertical line). It locates where
/// the line starts, not how far it runs.
pub(crate) fn head_geometry(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<Geometry> {
    let boxes = line_boxes(page, line, counts)?;
    (1..=boxes.len()).rev().find_map(|n| flow(&boxes[..n]))
}

/// Where a line starts and where it ends, when its leading and trailing words
/// share one flow (a vertical line with a sideways 「MHz」 in the middle), and
/// how wide it is set across.
pub(crate) fn span_geometry(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<Geometry> {
    let boxes = line_boxes(page, line, counts)?;
    if let Some(g) = flow(&boxes) {
        return Some(g);
    }
    let head = (1..=boxes.len()).rev().find_map(|n| flow(&boxes[..n]))?;
    let tail = (0..boxes.len()).find_map(|n| flow(&boxes[n..]))?;
    let axis = head.axis;
    let cross = 1 - axis;
    let center = |g: &Geometry| (g.bounds[cross] + g.bounds[cross + 2]) / 2.;
    let em = head.em.min(tail.em);
    (tail.axis == axis
        && head.em <= 1.2 * tail.em
        && tail.em <= 1.2 * head.em
        && (center(&head) - center(&tail)).abs() <= 0.25 * em
        && tail.bounds[axis] >= head.bounds[axis + 2] - 0.25 * em)
        .then(|| {
            // Across the line, the sideways words between widen it.
            let mut bounds = head.bounds;
            bounds[axis + 2] = tail.bounds[axis + 2];
            for b in &boxes {
                bounds[cross] = bounds[cross].min(b[cross]);
                bounds[cross + 2] = bounds[cross + 2].max(b[cross + 2]);
            }
            Geometry { bounds, em, axis }
        })
}

/// How much of a line must fit on the line before it if that line had room
/// for it: a run of half-width letters only as a whole (a line cannot end
/// before 「Individuals#2006」), full-width text one em at a time.
pub(crate) fn lead_extent(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<f32> {
    let words = line_words(page, line, counts)?;
    let boxes = words.iter().map(|w| w.1).collect::<Vec<_>>();
    let head = (1..=boxes.len()).rev().find_map(|n| flow(&boxes[..n]))?;
    let extent = boxes[0][head.axis + 2] - boxes[0][head.axis];
    let chars = compact(&page.words[words[0].0].text)
        .chars()
        .count()
        .max(1);
    Some(if extent / chars as f32 >= 0.75 * head.em {
        head.em
    } else {
        extent
    })
}

/// The first space in a line: the space after a provision label
/// (「一　当該…」「第十条　…」).
#[derive(Clone, Copy)]
pub(crate) struct LineGap {
    /// Scalars before it.
    pub(crate) at: usize,
    /// Where the label before it ends, when the original leaves the space
    /// between two Words rather than spelling it.
    pub(crate) label_end: Option<f32>,
}

/// The first gap of at least half an em that the original leaves between two
/// Words in the leading flow of a line, or the first space the line spells.
pub(crate) fn first_gap(
    page: &PageTrace,
    line: &Line,
    counts: &BTreeMap<usize, usize>,
) -> Option<LineGap> {
    let words = line_words(page, line, counts)?;
    let boxes = words.iter().map(|w| w.1).collect::<Vec<_>>();
    let (n, head) = (1..=boxes.len())
        .rev()
        .find_map(|n| flow(&boxes[..n]).map(|g| (n, g)))?;
    let axis = head.axis;
    let spelled = {
        let t = line.text.trim_start();
        t.find(char::is_whitespace).map(|b| LineGap {
            at: t[..b].chars().count(),
            label_end: None,
        })
    };
    let mut seen = 0;
    let measured = boxes[..n].windows(2).enumerate().find_map(|(k, w)| {
        seen += compact(&page.words[words[k].0].text).chars().count();
        (w[1][axis] - w[0][axis + 2] >= 0.5 * head.em).then_some(LineGap {
            at: seen,
            label_end: Some(w[0][axis + 2]),
        })
    });
    match (spelled, measured) {
        (Some(a), Some(b)) => Some(if a.at < b.at { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// A space wider than this many ems is no space a sentence sets: a contents
/// entry before its page number, the cells of a table printed without rules.
const WIDE: f32 = 1.25;

/// A line cut at every space wider than [`WIDE`]: the runs of text the
/// original sets apart along it.
#[derive(Clone)]
pub(crate) struct Pieces {
    pub(crate) axis: usize,
    pub(crate) em: f32,
    /// Where the line sits across its axis (the middle of its Words).
    pub(crate) cross: f32,
    /// The largest Word across the line: the type size it is set in, where
    /// `em` is the smallest.
    pub(crate) size: f32,
    /// Start and end of each run along the line, in order.
    pub(crate) runs: Vec<[f32; 2]>,
    /// Where a Word starts after a space of half an em or more: the start of
    /// a run, or of the text after a label inside one (「振　替　単　位　振替
    /// 法の…」 runs its last letter and the text after it together).
    pub(crate) starts: Vec<f32>,
}

impl Pieces {
    /// The line from its first run to its last, as a [`Geometry`].
    pub(crate) fn geometry(&self) -> Geometry {
        let (axis, cross) = (self.axis, 1 - self.axis);
        let mut bounds = [0.; 4];
        bounds[axis] = self.runs[0][0];
        bounds[axis + 2] = self.runs[self.runs.len() - 1][1];
        bounds[cross] = self.cross - self.size / 2.;
        bounds[cross + 2] = self.cross + self.size / 2.;
        Geometry { bounds, em: self.em, axis }
    }
}

/// The box around all Words of a line bound to it.
pub(crate) fn line_bounds(page: &PageTrace, line: &Line, counts: &BTreeMap<usize, usize>) -> Option<[f32; 4]> {
    line_boxes(page, line, counts)?.into_iter().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// The runs of a line whose Words all sit on one line of one size. Unlike
/// [`flow`], Words may overlap (a half-width comma in a full-width box) and
/// need not run long along the line, so a heading spaced out letter by letter
/// (「内　用　薬」) has runs too.
pub(crate) fn pieces(page: &PageTrace, line: &Line, counts: &BTreeMap<usize, usize>) -> Option<Pieces> {
    let boxes = line_boxes(page, line, counts)?;
    let chars = line.words.iter().map(|&id| compact(&page.words[id].text).chars().count()).sum::<usize>();
    let mut choices = vec![];
    for axis in [0, 1] {
        let cross = 1 - axis;
        let em = boxes.iter().map(|b| b[cross + 2] - b[cross]).reduce(f32::min)?;
        let center = (boxes[0][cross] + boxes[0][cross + 2]) / 2.;
        // The Words must hold their letters along the axis at that size:
        // printed lines merged into one (each Word a line across the page)
        // read down the page would set twenty letters in one em.
        let along = boxes.iter().map(|b| b[axis + 2] - b[axis]).sum::<f32>();
        if em > 0.
            && along >= 0.25 * em * chars as f32
            && boxes.iter().all(|b| {
                b[cross + 2] - b[cross] <= 1.2 * em && ((b[cross] + b[cross + 2]) / 2. - center).abs() <= 0.25 * em
            })
        {
            choices.push((axis, em, center));
        }
    }
    // A line of one Word lies on both axes: it runs along the one it is
    // longer on. One square Word gives no axis.
    if choices.len() == 2 {
        choices.retain(|&(axis, em, _)| boxes.iter().any(|b| b[axis + 2] - b[axis] > 1.5 * em));
    }
    let [(axis, em, cross)] = choices[..] else { return None };
    let size = boxes.iter().map(|b| b[3 - axis] - b[1 - axis]).fold(em, f32::max);
    let mut along = boxes.iter().map(|b| [b[axis], b[axis + 2]]).collect::<Vec<_>>();
    along.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut runs: Vec<[f32; 2]> = vec![];
    let mut starts = vec![];
    for s in along {
        if runs.last().is_none_or(|last| s[0] - last[1] >= 0.5 * em) {
            starts.push(s[0]);
        }
        match runs.last_mut() {
            Some(last) if s[0] - last[1] < WIDE * em => last[1] = last[1].max(s[1]),
            _ => runs.push(s),
        }
    }
    Some(Pieces { axis, em, cross, size, runs, starts })
}

fn flow(boxes: &[[f32; 4]]) -> Option<Geometry> {
    let mut choices = vec![];
    for axis in [0, 1] {
        let cross = 1 - axis;
        let em = boxes
            .iter()
            .map(|b| b[cross + 2] - b[cross])
            .reduce(f32::min)?;
        let center = (boxes[0][cross] + boxes[0][cross + 2]) / 2.;
        if !boxes.iter().any(|b| b[axis + 2] - b[axis] > 1.5 * em)
            || boxes.iter().any(|b| {
                b[cross + 2] - b[cross] > 1.2 * em
                    || ((b[cross] + b[cross + 2]) / 2. - center).abs() > 0.25 * em
            })
            || boxes
                .windows(2)
                .any(|b| b[1][axis] < b[0][axis + 2] - 0.25 * em)
        {
            continue;
        }
        let mut bounds = boxes[0];
        for b in &boxes[1..] {
            for i in 0..2 {
                bounds[i] = bounds[i].min(b[i]);
                bounds[i + 2] = bounds[i + 2].max(b[i + 2]);
            }
        }
        choices.push(Geometry { bounds, em, axis });
    }
    (choices.len() == 1).then(|| choices[0])
}

fn independent(a: Geometry, b: Geometry, region: &[Option<Geometry>]) -> bool {
    if a.axis != b.axis || a.em > 1.2 * b.em || b.em > 1.2 * a.em {
        return false;
    }
    let axis = a.axis;
    let cross = 1 - axis;
    let em = a.em.min(b.em);
    let center = |g: Geometry| (g.bounds[cross] + g.bounds[cross + 2]) / 2.;
    // Several independent cells can occupy different portions of the same
    // physical column, even when the trace has not represented them as a table.
    // A longer line in another lane cannot certify this cell's available width.
    if region.iter().flatten().any(|left| {
        region.iter().flatten().any(|right| {
            left.axis == axis
                && right.axis == axis
                && (center(*left) - center(*right)).abs() <= 0.25 * left.em.min(right.em)
                && left.bounds[axis + 2] <= right.bounds[axis]
        })
    }) {
        return false;
    }
    let pitch = if axis == 1 {
        center(a) - center(b)
    } else {
        center(b) - center(a)
    };
    // Same leading anchor, adjacent physical lines, and enough unused space
    // to fit the entire next line plus one em (at least three em). Wrapping
    // an indivisible long token does not qualify. A longer line in this region proves
    // available flow space; page size or a desired Word width supplies none.
    let end = region
        .iter()
        .flatten()
        .filter(|g| g.axis == axis && g.em <= 1.2 * em && em <= 1.2 * g.em)
        .map(|g| g.bounds[axis + 2])
        .reduce(f32::max)
        .unwrap_or(a.bounds[axis + 2]);
    (a.bounds[axis] - b.bounds[axis]).abs() <= 0.25 * em
        && (0.8 * em..=2. * em).contains(&pitch)
        && end - a.bounds[axis + 2] >= (b.bounds[axis + 2] - b.bounds[axis] + em).max(3. * em)
}

pub(crate) fn apply(analysis: &Analysis, documents: &mut [Document]) {
    let mut streams = [String::new(), String::new()];
    let mut positions = [0, 0];
    let mut cuts: [BTreeSet<usize>; 2] = Default::default();
    for page in &analysis.pages {
        let mut counts = BTreeMap::new();
        for region in &page.regions {
            for line in &region.lines {
                for &id in &line.words {
                    *counts.entry(id).or_insert(0) += 1;
                }
            }
        }
        for region in &page.regions {
            let fi = match region.role {
                Role::After => 0,
                Role::Before => 1,
                _ => continue,
            };
            let geometry = region
                .lines
                .iter()
                .map(|l| geometry(page, l, &counts))
                .collect::<Vec<_>>();
            for (i, line) in region.lines.iter().enumerate() {
                if let Some((a, b)) = i
                    .checked_sub(1)
                    .and_then(|j| Some((geometry[j]?, geometry[i]?)))
                {
                    if independent(a, b, &geometry) {
                        cuts[fi].insert(positions[fi]);
                    }
                }
                let text = compact(&line.text);
                positions[fi] += text.chars().count();
                streams[fi].push_str(&text);
            }
        }
    }
    for (fi, field) in [Field::After, Field::Before].into_iter().enumerate() {
        if cuts[fi].is_empty()
            || streams[fi] != kanpo_parser::source_underlines::field_text(analysis, field)
            || streams[fi]
                != documents
                    .iter()
                    .map(|d| d.field_text(field))
                    .collect::<String>()
        {
            continue;
        }
        let mut cursor = 0;
        for doc in &mut *documents {
            for block in &mut doc.blocks {
                if let Block::Shinkyu { rows, .. } = block {
                    for row in rows {
                        let (runs, table) = if fi == 0 {
                            (&mut row.after, &mut row.after_table)
                        } else {
                            (&mut row.before, &mut row.before_table)
                        };
                        insert(runs, &cuts[fi], &mut cursor);
                        if let Some(table) = table {
                            insert_table(table, &cuts[fi], &mut cursor);
                        }
                    }
                }
            }
        }
    }
}

fn insert_table(table: &mut Table, cuts: &BTreeSet<usize>, cursor: &mut usize) {
    for row in &mut table.rows {
        for cell in row {
            insert(cell, cuts, cursor);
        }
    }
}
fn insert(runs: &mut [Inline], cuts: &BTreeSet<usize>, cursor: &mut usize) {
    let mut at_start = true;
    for run in runs {
        match run {
            Inline::Text { text, .. } => {
                let mut result = String::new();
                for c in text.chars() {
                    if !c.is_whitespace() {
                        if cuts.contains(cursor) && !at_start {
                            result.push('\n');
                        }
                        *cursor += 1;
                        at_start = false;
                    } else if c == '\n' {
                        at_start = true;
                    }
                    result.push(c);
                }
                *text = result;
            }
            Inline::Table { table } => {
                insert_table(table, cuts, cursor);
                at_start = true;
            }
            Inline::Image { .. } => {
                at_start = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spare_flow_space_and_same_anchor_work_in_both_axes_at_arbitrary_scale() {
        for axis in [0, 1] {
            for (scale, dx, dy) in [(0.6, 42., 71.), (1., 0., 0.), (1.8, 93., 23.)] {
                let g = |start: f32, end: f32, cross: f32| {
                    let b = if axis == 0 {
                        [start, cross, end, cross + 8.]
                    } else {
                        [cross, start, cross + 8., end]
                    };
                    Geometry {
                        bounds: [
                            b[0] * scale + dx,
                            b[1] * scale + dy,
                            b[2] * scale + dx,
                            b[3] * scale + dy,
                        ],
                        em: 8. * scale,
                        axis,
                    }
                };
                let a = g(16., 72., 40.);
                let b = g(16., 112., if axis == 0 { 52. } else { 28. });
                let region = [Some(g(0., 320., 80.)), Some(a), Some(b)];
                assert!(independent(a, b, &region));
                let parallel = [region.as_slice(), &[Some(g(128., 320., 40.))]].concat();
                assert!(
                    !independent(a, b, &parallel),
                    "another cell in the same physical column has an unknown separator"
                );
                assert!(
                    !independent(g(16., 312., 40.), b, &region),
                    "filled line wraps normally"
                );
                assert!(
                    !independent(g(16., 224., 40.), b, &region),
                    "next line would not fit the remaining space"
                );
                assert!(
                    !independent(a, g(32., 112., if axis == 0 { 52. } else { 28. }), &region),
                    "changed leading anchor"
                );
                assert!(
                    !independent(
                        a,
                        b,
                        &[
                            Some(a),
                            Some(g(16., 72., if axis == 0 { 52. } else { 28. }))
                        ]
                    ),
                    "no proof of unused flow space"
                );
                assert!(
                    !independent(a, g(16., 112., 80.), &region),
                    "not an adjacent physical line"
                );
            }
        }
    }

    #[test]
    fn unknown_occurrences_and_changed_complete_fields_cannot_supply_breaks() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let docs = || {
            a.articles
                .iter()
                .map(|a| Document::from(&a.document))
                .collect::<Vec<_>>()
        };
        let mut documents = docs();
        apply(&a, &mut documents);
        assert_ne!(
            serde_json::to_value(&documents).unwrap(),
            serde_json::to_value(docs()).unwrap()
        );
        let once = serde_json::to_value(&documents).unwrap();
        apply(&a, &mut documents);
        assert_eq!(
            serde_json::to_value(&documents).unwrap(),
            once,
            "existing paragraphs must not acquire extra empty lines"
        );
        let mut unknown = a.clone();
        for page in &mut unknown.pages {
            for word in &mut page.words {
                word.id += 100000;
            }
        }
        let mut documents = docs();
        let before = serde_json::to_value(&documents).unwrap();
        apply(&unknown, &mut documents);
        assert_eq!(serde_json::to_value(&documents).unwrap(), before);
        let mut documents = docs();
        for doc in &mut documents {
            for block in &mut doc.blocks {
                if let Block::Shinkyu { rows, .. } = block {
                    for row in rows {
                        row.after.push(Inline::Text {
                            text: "異なる原文".into(),
                            underline: false,
                        });
                        row.before.push(Inline::Text {
                            text: "異なる原文".into(),
                            underline: false,
                        });
                    }
                }
            }
        }
        let before = serde_json::to_value(&documents).unwrap();
        apply(&a, &mut documents);
        assert_eq!(serde_json::to_value(&documents).unwrap(), before);
    }

    #[test]
    fn narrow_parallel_cells_keep_their_wrapped_sentences_together() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf");
        let a = crate::analyze(pdf, &[]).unwrap();
        let mut documents = a
            .articles
            .iter()
            .map(|a| Document::from(&a.document))
            .collect::<Vec<_>>();
        let before = serde_json::to_value(&documents).unwrap();
        apply(&a, &mut documents);
        assert_eq!(serde_json::to_value(&documents).unwrap(), before);
    }
}

/// Keep a supplementary-provisions heading (「附　則」) as its own paragraph.
///
/// The parser joins a short column with the next one unless the text marks a
/// break, so the original heading column 「附則」 ran into the provision after
/// it (「附則この省令は、…」). A paragraph is cut after the heading only where
/// an original line consists of the heading alone and the paragraph continues
/// with the complete text of the original line that follows it, once.
pub(crate) fn apply_headings(analysis: &Analysis, documents: &mut [Document]) {
    let mut keys = Vec::new();
    for page in &analysis.pages {
        for region in &page.regions {
            if matches!(region.role, Role::After | Role::Before) {
                continue;
            }
            for w in region.lines.windows(2) {
                let used = w[0]
                    .words
                    .iter()
                    .all(|&id| page.words.get(id).is_some_and(|w| w.status == WordStatus::Used));
                if used && !w[0].words.is_empty() && w[0].table.is_none() && compact(&w[0].text) == "附則" {
                    let next = compact(&w[1].text);
                    if !next.is_empty() && w[1].table.is_none() {
                        keys.push(format!("附則{next}"));
                    }
                }
            }
        }
    }
    for key in keys {
        // (document, block, inline, byte) of the scalar right after 「附則」.
        let mut found = Vec::new();
        for (d, doc) in documents.iter().enumerate() {
            for (b, block) in doc.blocks.iter().enumerate() {
                let Block::Paragraph { runs } = block else { continue };
                let mut scalars: Vec<(char, usize, usize)> = Vec::new();
                let mut starts = vec![0];
                for (k, run) in runs.iter().enumerate() {
                    match run {
                        Inline::Text { text, .. } => {
                            for (i, c) in text.char_indices() {
                                if c == '\n' {
                                    starts.push(scalars.len());
                                } else if !c.is_whitespace() {
                                    scalars.push((c, k, i));
                                }
                            }
                        }
                        _ => starts.push(usize::MAX),
                    }
                }
                for &s in &starts {
                    let Some(seg) = scalars.get(s..) else { continue };
                    if seg.len() > 2 && seg.iter().map(|x| x.0).take(key.chars().count()).eq(key.chars()) {
                        found.push((d, b, seg[2].1, seg[2].2));
                    }
                }
            }
        }
        let [(d, b, k, i)] = found[..] else { continue };
        if let Block::Paragraph { runs } = &mut documents[d].blocks[b] {
            if let Inline::Text { text, .. } = &mut runs[k] {
                text.insert(i, '\n');
            }
        }
    }
}

/// Article number at the start of `text` (「第30条」「第三十条」「第３０条」).
fn starts_article(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('第') else { return false };
    let n = rest
        .chars()
        .take_while(|c| "〇一二三四五六七八九十百千".contains(*c) || c.is_ascii_digit() || ('０'..='９').contains(c))
        .count();
    n > 0 && rest.chars().nth(n) == Some('条')
}

/// Rejoin an article citation wrapped after a law number in body prose.
///
/// The parser starts a paragraph at a line beginning 「第…条」, which also
/// cuts 「…（昭和42年法律第81号）」＋「第30条の45に規定する…」. The cut is
/// removed only where the original proves a wrap: the previous vertical line
/// reaches the end of the column and ends with the law number, and the next
/// line starts one em or more below the top of the region, where no article
/// heading is set.
pub(crate) fn apply_citation_joins(analysis: &Analysis, documents: &mut [Document]) {
    let mut keys = Vec::new();
    for page in &analysis.pages {
        for region in &page.regions {
            if matches!(region.role, Role::After | Role::Before) {
                continue;
            }
            // (bounds, em) of each vertical line made of bound original Words.
            let lines = region
                .lines
                .iter()
                .map(|l| {
                    if l.table.is_some() || l.words.is_empty() {
                        return None;
                    }
                    let boxes = l
                        .words
                        .iter()
                        .map(|&id| {
                            page.words
                                .get(id)
                                .filter(|w| w.status == WordStatus::Used)
                                .and_then(|_| page.original_glyph_bounds(id))
                        })
                        .collect::<Option<Vec<_>>>()?;
                    let em = boxes.iter().map(|b| b[2] - b[0]).reduce(f32::min)?;
                    let mut u = boxes[0];
                    for b in &boxes[1..] {
                        u = [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])];
                    }
                    (em > 0. && u[3] - u[1] > 1.5 * (u[2] - u[0])).then_some((u, em))
                })
                .collect::<Vec<_>>();
            let Some(top) = lines.iter().flatten().map(|(u, _)| u[1]).reduce(f32::min) else { continue };
            let Some(end) = lines.iter().flatten().map(|(u, _)| u[3]).reduce(f32::max) else { continue };
            for i in 1..region.lines.len() {
                let (Some((a, ea)), Some((b, eb))) = (lines[i - 1], lines[i]) else { continue };
                let em = ea.min(eb);
                let pitch = (a[0] + a[2]) / 2. - (b[0] + b[2]) / 2.;
                let (at, bt) = (compact(&region.lines[i - 1].text), compact(&region.lines[i].text));
                if (0.8 * em..=2.2 * em).contains(&pitch)
                    && end - a[3] <= em
                    && b[1] - top >= 0.75 * em
                    && at.ends_with("号）")
                    && starts_article(&bt)
                {
                    keys.push((at, bt));
                }
            }
        }
    }
    for (before, after) in keys {
        let mut found = Vec::new();
        for (d, doc) in documents.iter().enumerate() {
            for (b, block) in doc.blocks.iter().enumerate() {
                let Block::Paragraph { runs } = block else { continue };
                // Paragraph segments as compact text with the position of the
                // newline that ends each of them.
                let mut segments: Vec<(String, Option<(usize, usize)>)> = vec![(String::new(), None)];
                for (k, run) in runs.iter().enumerate() {
                    match run {
                        Inline::Text { text, .. } => {
                            for (i, c) in text.char_indices() {
                                if c == '\n' {
                                    segments.last_mut().unwrap().1 = Some((k, i));
                                    segments.push((String::new(), None));
                                } else if !c.is_whitespace() {
                                    segments.last_mut().unwrap().0.push(c);
                                }
                            }
                        }
                        _ => segments.push((String::new(), None)),
                    }
                }
                for w in segments.windows(2) {
                    if let (Some(at), true) = (w[0].1, w[0].0.ends_with(&before) && w[1].0.starts_with(&after)) {
                        found.push((d, b, at));
                    }
                }
            }
        }
        let [(d, b, (k, i))] = found[..] else { continue };
        if let Block::Paragraph { runs } = &mut documents[d].blocks[b] {
            if let Inline::Text { text, .. } = &mut runs[k] {
                text.remove(i);
            }
        }
    }
}
