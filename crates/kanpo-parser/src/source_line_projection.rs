//! Forward provenance for the renderer's parallel-column composition.
//! Real text drives the existing grammar; tokens only observe its operations.
use crate::{
    source_underlines::Basis,
    trace::{Line, PageTrace, Word, WordStatus},
    vertical::Col,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    Word {
        word: usize,
        scalar: usize,
    },
    ParallelJoin {
        before: Vec<usize>,
        after: Vec<usize>,
    },
    RelocatedWord {
        word: usize,
        scalar: usize,
        target_word: usize,
    },
    Whitespace,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Token {
    pub character: char,
    pub origin: Origin,
}
pub(crate) type Text = Vec<Token>;
#[derive(Default)]
pub(crate) struct Capture {
    pub entries: BTreeMap<usize, Text>,
    pub prefixes: Vec<Prefix>,
    /// Two-lane splits observed by the column merge, by owner column.
    pub splits: BTreeMap<usize, Pending>,
}
/// A two-lane split as the column merge saw it. `text` is the owner entry
/// and `lanes` the token range of each lane in it (right lane first). The
/// left lane continues into the entry of `rest` (its own column's glyphs
/// below the right lane) and then into one of `next` (the head of a later
/// column), when those entries directly follow it in a projected line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pending {
    pub text: Text,
    pub lanes: [std::ops::Range<usize>; 2],
    pub rest: Option<(usize, Text)>,
    pub next: Vec<(usize, Text)>,
}
/// A two-lane split (割注・分行) inside a projected line: token ranges of the
/// right and the left lane in source reading order. Tokens between them are
/// the renderer's joiner. The left lane may continue for `head` scalars
/// into the next line of the field, the head of a later column whose
/// source Word starts that line (see [`Capture::two`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub lanes: [std::ops::Range<usize>; 2],
    pub head: usize,
    /// Candidate heads (source Word, scalar count) while the next line is
    /// unknown; resolved into `head` by the field stream.
    pub next: Vec<(usize, usize)>,
}
#[derive(Clone)]
pub(crate) struct Prefix {
    pub word: usize,
    pub target: usize,
    pub text: String,
}
pub(crate) fn prefix_len(c: &Col, until: f32) -> usize {
    let chars = c.text.chars().count();
    let pitch = (c.y1 - c.y) / chars.max(1) as f32;
    (0..chars)
        .take_while(|k| c.y + pitch * (*k as f32 + 0.5) < until)
        .count()
}
pub(crate) fn value(tokens: &[Token]) -> String {
    tokens.iter().map(|t| t.character).collect()
}
fn word_tokens(word: &Word) -> Text {
    let mut scalar = 0;
    word.text
        .chars()
        .map(|character| {
            let origin = if character.is_whitespace() {
                Origin::Whitespace
            } else {
                let at = scalar;
                scalar += 1;
                Origin::Word {
                    word: word.id,
                    scalar: at,
                }
            };
            Token { character, origin }
        })
        .collect()
}
fn owners(tokens: &[Token]) -> Vec<usize> {
    let mut out = Vec::new();
    for t in tokens {
        if let Origin::Word { word, .. } = t.origin {
            if !out.contains(&word) {
                out.push(word);
            }
        }
    }
    out
}
fn append(a: &mut Text, b: Text, separator: bool) {
    if separator {
        a.push(Token {
            character: '・',
            origin: Origin::ParallelJoin {
                before: owners(a),
                after: owners(&b),
            },
        });
    }
    a.extend(b);
}
impl Capture {
    pub fn seed(&mut self, cols: &[Col], words: &[Word]) {
        self.entries.clear();
        self.splits.clear();
        let mut counts = BTreeMap::<usize, usize>::new();
        for c in cols {
            *counts.entry(c.id).or_default() += 1;
        }
        for c in cols {
            if counts[&c.id] != 1 {
                continue;
            }
            let Some(w) = words.get(c.id).filter(|w| w.id == c.id && w.text == c.text) else {
                continue;
            };
            self.entries.insert(c.id, word_tokens(w));
        }
    }
    /// Seed each merged enclosed block of exactly two lanes from its source
    /// Words. The renderer separates the lanes with an ideographic space;
    /// the lanes are the token ranges between the bracketed parents.
    pub fn enclosed(&mut self, cols: &[Col], words: &[Word], merged: &[crate::vertical::enclosed_warichu::Lanes]) {
        for m in merged {
            let observed = (|| {
                let [right, left] = &m.lanes[..] else { return None };
                let tokens = |id: &usize| words.get(*id).filter(|w| w.id == *id).map(word_tokens);
                let mut out = tokens(&m.above)?;
                let mut lanes = [0..0, 0..0];
                for (k, lane) in [right, left].into_iter().enumerate() {
                    if k == 1 {
                        out.push(Token { character: '\u{3000}', origin: Origin::Whitespace });
                    }
                    let start = out.len();
                    for id in lane {
                        out.extend(tokens(id)?);
                    }
                    lanes[k] = start..out.len();
                }
                out.extend(tokens(&m.below)?);
                let [owner] = cols.iter().filter(|c| c.id == m.above).collect::<Vec<_>>()[..] else { return None };
                (value(&out) == owner.text && lanes.iter().all(|l| !l.is_empty())).then_some((out, lanes))
            })();
            if let Some((text, lanes)) = observed {
                self.splits.insert(m.above, Pending { text: text.clone(), lanes, rest: None, next: vec![] });
                self.entries.insert(m.above, text);
            }
        }
    }
    fn get(&self, c: &Col) -> Option<Text> {
        self.entries
            .get(&c.id)
            .filter(|t| value(t) == c.text)
            .cloned()
    }
    fn ordered(&self, cols: &[Col], ids: &[usize], compact: bool, sort: bool) -> Option<Text> {
        let mut own = ids
            .iter()
            .map(|&id| cols.get(id))
            .collect::<Option<Vec<_>>>()?;
        if sort {
            own.sort_by(|a, b| a.y.total_cmp(&b.y));
        }
        let mut out = Vec::new();
        for c in own {
            out.extend(self.get(c)?);
        }
        if compact {
            out.retain(|t| !t.character.is_whitespace());
        }
        Some(out)
    }
    pub fn three(
        &mut self,
        cols: &[Col],
        spaced: &[usize],
        left: &[usize],
        third: &[usize],
        owner: usize,
        actual_parts: &[String; 3],
        joins: [bool; 3],
        actual: &str,
    ) {
        let observed = (|| {
            let parts = [
                self.ordered(cols, spaced, false, false)?,
                self.ordered(cols, left, true, true)?,
                self.ordered(cols, third, true, true)?,
            ];
            if parts
                .iter()
                .zip(actual_parts)
                .any(|(p, text)| value(p) != *text)
            {
                return None;
            }
            let mut out = Vec::new();
            for (part, join) in parts.into_iter().zip(joins) {
                append(&mut out, part, join);
            }
            (value(&out) == actual).then_some(out)
        })();
        for &id in spaced.iter().chain(left).chain(third) {
            self.entries.remove(&cols[id].id);
        }
        if let Some(text) = observed {
            self.entries.insert(owner, text);
        }
    }
    pub fn two(
        &mut self,
        cols: &[Col],
        spaced: &[usize],
        left: &[usize],
        right: &Col,
        actual_left: &str,
        join: bool,
        actual: &str,
    ) {
        let observed = (|| {
            let mut out = self.ordered(cols, spaced, false, false)?;
            if value(&out) != right.text {
                return None;
            }
            let mut tail = Vec::new();
            let mut rest = BTreeMap::new();
            for &id in left {
                let c = &cols[id];
                let tokens = self.get(c)?;
                let k = prefix_len(c, right.y1);
                let pitch = (c.y1 - c.y) / c.text.chars().count().max(1) as f32;
                tail.extend(
                    tokens[..k]
                        .iter()
                        .cloned()
                        .enumerate()
                        .map(|(i, t)| (c.y + pitch * i as f32, t)),
                );
                if k < tokens.len() {
                    rest.insert(c.id, tokens[k..].to_vec());
                }
            }
            tail.sort_by(|a, b| a.0.total_cmp(&b.0));
            let tail = tail
                .into_iter()
                .map(|(_, t)| t)
                .filter(|t| !t.character.is_whitespace())
                .collect::<Vec<_>>();
            if value(&tail) != actual_left {
                return None;
            }
            let lanes = [0..out.len(), out.len() + usize::from(join)..out.len() + usize::from(join) + tail.len()];
            append(&mut out, tail, join);
            (value(&out) == actual).then_some((out, rest, lanes))
        })();
        for &id in spaced.iter().chain(left) {
            self.entries.remove(&cols[id].id);
        }
        if let Some((text, rest, lanes)) = observed {
            if let Some((rest, next)) = self.left_lane(cols, spaced, left, right, &rest) {
                let pending = Pending { text: text.clone(), lanes, rest, next };
                self.splits.insert(right.id, pending);
            }
            self.entries.insert(right.id, text);
            self.entries.extend(rest);
        }
    }
    /// Where the left lane goes after the right lane ends, from glyph
    /// geometry only; `None` when its extent is unknown. The merge returns
    /// a left column's glyphs below the right lane to the parent column
    /// (`rest`); they stay on the lane when that column is exactly one lane
    /// wide at the lane position. A lane that ends a column, with nothing
    /// directly below it, may continue at the head of a later column: a
    /// lane-wide column whose right edge is the centre of the parent column
    /// that resumes directly below it, with nothing directly above it and
    /// no right lane beside it.
    fn left_lane(
        &self,
        cols: &[Col],
        spaced: &[usize],
        left: &[usize],
        right: &Col,
        rest: &BTreeMap<usize, Text>,
    ) -> Option<(Option<(usize, Text)>, Vec<(usize, Text)>)> {
        let w = right.x1 - right.x;
        let eps = w * 0.05;
        let near = |a: f32, b: f32| (a - b).abs() <= eps;
        let [lane] = left else {
            return rest.is_empty().then(|| (None, vec![]));
        };
        let c = &cols[*lane];
        let rest = match rest.iter().next() {
            None => None,
            Some((&id, tokens)) if rest.len() == 1 && id == c.id && near(c.x, right.x - w) && near(c.x1, right.x) => {
                Some((id, tokens.clone()))
            }
            Some(_) => return None,
        };
        let member = |j: usize| spaced.contains(&j) || left.contains(&j);
        // The merge accepts a left lane with a remainder without seeing the
        // parent column; the lanes are a split only beside a parent column
        // (centred between them) that ends directly above or resumes
        // directly below them.
        let top = c.y.min(right.y);
        let parent = cols.iter().enumerate().any(|(j, p)| {
            !member(j)
                && near((p.x + p.x1) / 2., right.x)
                && ((p.y1 - top).abs() < w * 0.75 || (p.y - c.y1.max(right.y1)).abs() < w * 0.75)
        });
        if rest.is_some() && !parent {
            return None;
        }
        let overlaps = |p: &Col, x0: f32, x1: f32| p.x < x1 - eps && p.x1 > x0 + eps;
        let bottom = c.y1.max(right.y1);
        let below = cols.iter().enumerate().any(|(j, p)| {
            !member(j) && overlaps(p, c.x, right.x1) && p.y >= bottom - eps && p.y < bottom + w * 1.5
        });
        let mut next = Vec::new();
        for (j, q) in cols.iter().enumerate() {
            if below || member(j) || q.x1 > c.x + eps || !near(q.x1 - q.x, w) {
                continue;
            }
            let centre = q.x1;
            let parent = cols.iter().any(|p| near((p.x + p.x1) / 2., centre) && (p.y - q.y1).abs() < w * 0.75);
            let above = cols.iter().enumerate().any(|(k, p)| {
                k != j && overlaps(p, q.x, centre + w) && p.y1 <= q.y + eps && p.y1 > q.y - w * 1.5
            });
            let beside = cols.iter().any(|p| near(p.x, centre) && near(p.x1 - p.x, w) && p.y < q.y1 && p.y1 > q.y);
            if parent && !above && !beside {
                if let Some(tokens) = self.get(q) {
                    next.push((q.id, tokens));
                }
            }
        }
        Some((rest, next))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Record {
    pub page: usize,
    pub region: usize,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<usize>,
    pub field: crate::source_underlines::Field,
    pub offset: usize,
    pub text: String,
    pub tokens: Vec<Token>,
    /// Two-lane splits by token index. In-memory provenance for writers.
    #[serde(skip)]
    pub splits: Vec<Split>,
}

pub(crate) struct Page {
    cols: Vec<Col>,
    words: Vec<Word>,
    capture: Capture,
    geometry: BTreeMap<usize, (Basis, f64, f64, f64)>,
    /// The words of each plain line the page reads alone. A table cell
    /// with the same words (a line a statement form continues across pages)
    /// is that source line.
    plain_lines: BTreeSet<Vec<usize>>,
}
impl Page {
    pub fn new(
        node: scraper::ElementRef,
        width: f32,
        height: f32,
        input: &crate::PageInput,
        source: &kanpo_pdf::Aj1PageSources,
    ) -> Self {
        let (cols, _, capture) =
            crate::vertical::source_line_projection(node, width, height, input.rules.as_ref());
        // Late source normalizations can restore a Word omitted by the first
        // column pass. Re-run them from the original input, independently of
        // the observed/final document. Never borrow a result-only spelling.
        let original = crate::analyze_item(std::slice::from_ref(input));
        let words = original
            .pages
            .first()
            .map(|p| p.words.clone())
            .unwrap_or_default();
        let plain_lines = original
            .pages
            .first()
            .into_iter()
            .flat_map(|p| p.regions.iter().flat_map(|r| &r.lines))
            .filter(|l| l.table.is_none())
            .map(|l| l.words.iter().copied().collect::<BTreeSet<_>>().into_iter().collect())
            .collect();
        let mut geometry = BTreeMap::new();
        for (word, ids) in original
            .pages
            .first()
            .map(|p| crate::source_baseline_shifts::occurrences(p, source.page()))
            .unwrap_or_default()
        {
            let observed = (|| {
                let mut points = Vec::new();
                for id in ids {
                    let g = source.page().glyphs.get(id)?;
                    if g.invisible {
                        return None;
                    }
                    let basis = Basis::glyph(g, source.glyph_text_axes(id)?)?;
                    let a = basis.point([g.x, g.y]);
                    let b = basis.point([g.end_x, g.end_y]);
                    if !a.iter().chain(&b).all(|v| v.is_finite()) || a[1] >= b[1] {
                        return None;
                    }
                    points.push((basis, a[0], a[1], b[1]));
                }
                let first = *points.first()?;
                if points.iter().any(|p| p.0 != first.0 || p.1 != first.1) {
                    return None;
                }
                Some((
                    first.0,
                    first.1,
                    points.iter().map(|p| p.2).reduce(f64::min)?,
                    points.iter().map(|p| p.3).reduce(f64::max)?,
                ))
            })();
            if let Some(entry) = observed {
                geometry.insert(word, entry);
            }
        }
        Self {
            cols,
            words,
            capture,
            geometry,
            plain_lines,
        }
    }
    fn validate(
        &self,
        mut tokens: Text,
        line: &Line,
        trace: &PageTrace,
        relocated: &BTreeMap<usize, usize>,
    ) -> Option<Text> {
        tokens.retain(|t| !t.character.is_whitespace());
        if value(&tokens)
            != line
                .text
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        {
            return None;
        }
        let ids = line.words.iter().copied().collect::<BTreeSet<_>>();
        if ids.len() != line.words.len() {
            return None;
        }
        for &id in &ids {
            let word = trace.words.get(id).filter(|w| {
                w.id == id && (w.status == WordStatus::Used || relocated.contains_key(&id))
            })?;
            let original = self.words.get(id)?;
            if original.raw != word.raw
                || original.source_box != word.source_box
                || original.text != word.text
            {
                return None;
            }
            let expected = word
                .text
                .chars()
                .filter(|c| !c.is_whitespace())
                .enumerate()
                .collect::<Vec<_>>();
            let own = tokens
                .iter()
                .enumerate()
                .filter_map(|(pos, t)| match t.origin {
                    Origin::Word { word, scalar } | Origin::RelocatedWord { word, scalar, .. }
                        if word == id =>
                    {
                        Some((pos, scalar, t.character))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            if own.len() != expected.len()
                || own
                    .iter()
                    .zip(expected)
                    .any(|((_, i, c), (j, d))| *i != j || *c != d)
                || own.windows(2).any(|w| w[1].0 != w[0].0 + 1)
            {
                return None;
            }
        }
        for t in &tokens {
            match &t.origin {
                Origin::Word { word, .. } if ids.contains(word) => {}
                Origin::RelocatedWord {
                    word, target_word, ..
                } if relocated.get(word) == Some(target_word) && ids.contains(target_word) => {}
                Origin::ParallelJoin { before, after }
                    if !before.is_empty()
                        && !after.is_empty()
                        && before.iter().chain(after).all(|id| ids.contains(id)) => {}
                _ => return None,
            }
        }
        Some(tokens)
    }
    /// The complete two-lane splits inside `tokens` (a validated line or
    /// cell projection), located by token identity: each source scalar
    /// occurs once on a page, so a split matches at most one position.
    pub fn splits(&self, tokens: &[Token]) -> Vec<Split> {
        let mut out = Vec::new();
        let unchanged = |(id, text): &(usize, Text)| self.capture.entries.get(id) == Some(text);
        let compact = |text: &[Token]| text.iter().filter(|t| !t.character.is_whitespace()).cloned().collect::<Vec<_>>();
        for (id, Pending { text, lanes, rest, next }) in &self.capture.splits {
            if self.capture.entries.get(id) != Some(text) || rest.as_ref().is_some_and(|r| !unchanged(r)) {
                continue;
            }
            // Projections drop whitespace; map lane ranges to compact indices.
            let mut own = Vec::new();
            let mut ranges = [usize::MAX..0, usize::MAX..0];
            for (i, t) in text.iter().enumerate() {
                if t.character.is_whitespace() {
                    continue;
                }
                for (lane, range) in lanes.iter().zip(&mut ranges) {
                    if lane.contains(&i) {
                        range.start = range.start.min(own.len());
                        range.end = own.len() + 1;
                    }
                }
                own.push(t.clone());
            }
            // Only a left lane that ends the owner entry continues: into its
            // remainder, which follows it in the line, then possibly into a
            // later column's head.
            let tail = ranges[1].end == own.len();
            if own.is_empty() || ranges.iter().any(|r| r.start >= r.end) || (!tail && (rest.is_some() || !next.is_empty())) {
                continue;
            }
            own.extend(rest.iter().flat_map(|(_, t)| compact(t)));
            let found = (0..=tokens.len().saturating_sub(own.len()))
                .filter(|&at| tokens.get(at..at + own.len()) == Some(&own[..]))
                .collect::<Vec<_>>();
            let [at] = found[..] else { continue };
            let after = &tokens[at + own.len()..];
            let heads = next
                .iter()
                .filter(|n| unchanged(n))
                .map(|(_, t)| compact(t))
                .filter(|t| !t.is_empty() && after.starts_with(t))
                .collect::<Vec<_>>();
            let mut more = Vec::new();
            if tail {
                ranges[1].end = own.len();
                if let [head] = &heads[..] {
                    ranges[1].end += head.len();
                } else if after.is_empty() {
                    more = next.iter().filter(|n| unchanged(n)).map(|(id, t)| (*id, compact(t).len())).filter(|n| n.1 > 0).collect();
                }
            }
            out.push(Split { lanes: ranges.map(|r| r.start + at..r.end + at), head: 0, next: more });
        }
        out.sort_by_key(|s| s.lanes[0].start);
        out
    }
    pub fn line(&self, line: &Line, trace: &PageTrace) -> Option<Text> {
        let ids = line.words.iter().copied().collect::<BTreeSet<_>>();
        let mut active = Vec::new();
        for c in &self.cols {
            let Some(tokens) = self
                .capture
                .entries
                .get(&c.id)
                .filter(|t| value(t) == c.text)
            else {
                continue;
            };
            let own = owners(tokens);
            if !own.is_empty() && own.iter().all(|id| ids.contains(id)) {
                active.push((c.id, tokens));
            }
        }
        let declared = line
            .words
            .iter()
            .flat_map(|id| {
                active
                    .iter()
                    .filter(move |(owner, _)| owner == id)
                    .flat_map(|(_, t)| t.iter().cloned())
            })
            .collect::<Vec<_>>();
        if let Some(tokens) = self.validate(declared, line, trace, &BTreeMap::new()) {
            return Some(tokens);
        }
        // Complete canonical source Words may use physical row order, including
        // a Word restored by a later source normalization than the column pass.
        // Parallel columns overlap primary spans and cannot enter this path.
        self.physical(line, trace)
    }
    fn physical(&self, line: &Line, trace: &PageTrace) -> Option<Text> {
        let ids = line.words.iter().copied().collect::<BTreeSet<_>>();
        let mut ordered = Vec::new();
        for id in ids {
            let word = self.words.get(id).filter(|w| w.id == id)?;
            ordered.push((self.geometry.get(&id)?, word_tokens(word)));
        }
        let first = ordered.first()?.0;
        if ordered
            .iter()
            .any(|(g, _)| g.0 != first.0 || g.1 != first.1)
        {
            return None;
        }
        ordered.sort_by(|a, b| a.0 .2.total_cmp(&b.0 .2));
        if ordered.windows(2).any(|w| w[0].0 .3 > w[1].0 .2) {
            return None;
        }
        self.validate(
            ordered.into_iter().flat_map(|(_, t)| t).collect(),
            line,
            trace,
            &BTreeMap::new(),
        )
    }
    fn unowned(trace: &PageTrace, id: usize) -> bool {
        trace
            .words
            .get(id)
            .is_some_and(|w| w.id == id && w.status != WordStatus::Used)
            && trace.regions.iter().flat_map(|r| &r.lines).all(|l| {
                !l.words.contains(&id)
                    && l.table
                        .as_ref()
                        .is_none_or(|t| t.cells.iter().all(|c| !c.words.contains(&id)))
            })
    }
    pub fn cell(&self, cell: &crate::trace::TableCell, trace: &PageTrace) -> Option<Text> {
        if !self
            .capture
            .prefixes
            .iter()
            .any(|p| cell.words.contains(&p.target))
        {
            let line = Line::text(cell.text.clone(), cell.words.clone());
            let words: Vec<usize> = cell.words.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
            if self.plain_lines.contains(&words) {
                return self.line(&line, trace);
            }
            // 複数の行の欄（罫線の表の科目の欄）は 1 つの元の行に収まらないので、欄の語の順で全体を確かめる。元の行の
            // 基線（欄の最初の語と同じ軸の語の基線）が字の高さ以上離れた欄だけ（1 行の欄は元の 1 行の基線と送りで確かめる）。
            return self.physical(&line, trace).or_else(|| {
                let mut basis = None;
                let mut baselines = Vec::new();
                let mut height = f32::INFINITY;
                for &id in &cell.words {
                    let g = self.geometry.get(&id)?;
                    // 別の書体の軸で組まれた字（「△」）の基線は比べない。
                    if *basis.get_or_insert(g.0) == g.0 {
                        baselines.push(g.1);
                    }
                    let w = trace.words.get(id).filter(|w| w.id == id)?;
                    height = height.min(w.y1 - w.y0);
                }
                let spread = baselines.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    - baselines.iter().copied().fold(f64::INFINITY, f64::min);
                if !(height.is_finite() && spread >= height as f64) {
                    return None;
                }
                let tokens = ordered_cell(trace, cell)?
                    .into_iter()
                    .map(|id| self.words.get(id).filter(|w| w.id == id).map(word_tokens))
                    .collect::<Option<Vec<_>>>()?
                    .concat();
                self.validate(tokens, &line, trace, &BTreeMap::new())
            });
        }
        let ordered = ordered_cell(trace, cell)?;
        let mut tokens = Vec::new();
        let mut relocated = BTreeMap::new();
        for id in ordered {
            tokens.extend(word_tokens(self.words.get(id).filter(|w| w.id == id)?));
        }
        // 欄の語として組まれた符号（罫線の表の欄で、行の中の「（△）」として読んだもの）は欄の語の順に既にあるので、
        // 前の語へ移さない。
        let minus = self
            .capture
            .prefixes
            .iter()
            .filter(|p| !cell.words.contains(&p.word))
            .map(|p| p.target)
            .collect();
        let texts = self.cols.iter().map(|c| (c.id, c.text.clone())).collect();
        let mut rendered = value(&tokens);
        let mut edits = Vec::new();
        crate::vertical::insert_source_prefixes(
            &mut rendered,
            &cell.words,
            &minus,
            &texts,
            Some(&mut edits),
        );
        for (id, at, character) in edits {
            let candidates = self
                .capture
                .prefixes
                .iter()
                .filter(|p| p.target == id)
                .collect::<Vec<_>>();
            let [prefix] = candidates.as_slice() else {
                return None;
            };
            if self
                .capture
                .prefixes
                .iter()
                .filter(|p| p.word == prefix.word || p.target == id)
                .count()
                != 1
                || !Self::unowned(trace, prefix.word)
            {
                return None;
            }
            let word = self
                .words
                .get(prefix.word)
                .filter(|w| w.id == prefix.word)?;
            let mut own = word_tokens(word);
            own.retain(|t| !t.character.is_whitespace());
            if value(&own) != prefix.text
                || own.len() != 1
                || own[0].character != character
                || relocated.insert(prefix.word, id).is_some()
            {
                return None;
            }
            for token in &mut own {
                let Origin::Word { word, scalar } = token.origin else {
                    return None;
                };
                token.origin = Origin::RelocatedWord {
                    word,
                    scalar,
                    target_word: id,
                };
            }
            let current = value(&tokens);
            let index = if at == current.len() {
                tokens.len()
            } else {
                current.char_indices().position(|(i, _)| i == at)?
            };
            tokens.splice(index..index, own);
        }
        if value(&tokens) != rendered {
            return None;
        }
        let mut line = Line::text(cell.text.clone(), cell.words.clone());
        line.words.extend(relocated.keys().copied());
        self.validate(tokens, &line, trace, &relocated)
    }
    pub fn auxiliary_locations(
        &self,
        trace: &PageTrace,
    ) -> BTreeMap<usize, (usize, usize, Option<usize>)> {
        let mut out = BTreeMap::<usize, Vec<(usize, usize, Option<usize>)>>::new();
        for (ri, r) in trace.regions.iter().enumerate() {
            for (li, l) in r.lines.iter().enumerate() {
                if let Some(table) = &l.table {
                    for (ci, cell) in table.cells.iter().enumerate() {
                        if let Some(tokens) = self.cell(cell, trace) {
                            for token in tokens {
                                if let Origin::RelocatedWord { word, .. } = token.origin {
                                    out.entry(word).or_default().push((ri, li, Some(ci)));
                                }
                            }
                        }
                    }
                }
            }
        }
        out.into_iter()
            .filter_map(|(id, v)| (v.len() == 1).then_some((id, v[0])))
            .collect()
    }
}

pub(crate) fn ordered_cell(page: &PageTrace, cell: &crate::trace::TableCell) -> Option<Vec<usize>> {
    if cell.words.iter().collect::<BTreeSet<_>>().len() != cell.words.len() {
        return None;
    }
    let cols = cell
        .words
        .iter()
        .map(|&id| {
            let w = page
                .words
                .get(id)
                .filter(|w| w.id == id && w.status == WordStatus::Used)?;
            Some(Col {
                id,
                x: w.x0,
                x1: w.x1,
                y: w.y0,
                y1: w.y1,
                text: w.text.clone(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let ordered = crate::shinkyu::cell_source_word_order(cols.clone());
    // 横組みの欄の行を高さの区切りで分けると、行からずれて置かれた字（括弧の中の「△」。行より半字ほど上に置かれる）が
    // 上の行の頭に入る。その順では欄の字が並ばないときだけ、表を組んだときと同じまとめ方の行で、1 語だけの行の語が
    // 高さの 3 割以上重なる行がほかに 1 つだけあればその行に入れて左から並べた順を使う（その順で欄の字がそのまま
    // 並ぶときに限る）。
    let spelled = |order: &[usize]| {
        order
            .iter()
            .filter_map(|id| cols.iter().find(|c| c.id == *id))
            .flat_map(|c| c.text.chars())
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let own: String = cell.text.chars().filter(|c| !c.is_whitespace()).collect();
    let ordered = if spelled(&ordered) == own {
        ordered
    } else {
        displaced_marks_order(&cols)
            .filter(|order| spelled(order) == own)
            .or_else(|| {
                (spelled(&cell.words) == own && crate::inline_frame_flow::continued_cell_order(&cols, &cell.words))
                    .then(|| cell.words.clone())
            })
            .unwrap_or(ordered)
    };
    (ordered.len() == cell.words.len()
        && ordered.iter().collect::<BTreeSet<_>>() == cell.words.iter().collect::<BTreeSet<_>>())
    .then_some(ordered)
}

/// [`ordered_cell`] の代わりの順: 欄の行に束ね、1 語だけの行の語を、高さの 3 割以上重なるただ 1 つのほかの行へ入れる。
/// 2 行以上の欄だけ（1 行の欄は元の 1 行の基線と送りで確かめる）。
fn displaced_marks_order(cols: &[Col]) -> Option<Vec<usize>> {
    let mut lines = crate::horizontal::cell_line_words(cols);
    let span = |l: &[Col]| {
        (
            l.iter().map(|c| c.y).fold(f32::INFINITY, f32::min),
            l.iter().map(|c| c.y1).fold(f32::NEG_INFINITY, f32::max),
        )
    };
    let mut i = 0;
    while i < lines.len() {
        if lines[i].len() == 1 {
            let w = lines[i][0].clone();
            let h = (w.y1 - w.y).max(1.0);
            let hosts: Vec<usize> = (0..lines.len())
                .filter(|&j| j != i && {
                    let (y0, y1) = span(&lines[j]);
                    y1.min(w.y1) - y0.max(w.y) >= h * 0.3
                })
                .collect();
            if let [j] = hosts[..] {
                lines.remove(i);
                let j = if j > i { j - 1 } else { j };
                lines[j].push(w);
                lines[j].sort_by(|a, b| a.x.total_cmp(&b.x));
                continue;
            }
        }
        i += 1;
    }
    (lines.len() >= 2).then(|| lines.into_iter().flatten().map(|c| c.id).collect())
}

#[cfg(test)]
#[path = "source_line_projection_tests.rs"]
mod tests;
