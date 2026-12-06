//! Retain certified double underlines without changing native text or public Run.
use anyhow::{ensure, Result};
use kanpo_parser::{
    media::{Document, Inline, Table},
    source_underlines::Field,
    trace::WordStatus,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Underline {
    None,
    Single,
    Double,
}
impl Underline {
    pub fn value(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Single => Some("single"),
            Self::Double => Some("double"),
        }
    }
}
#[derive(Default)]
pub(crate) struct SourceStyles {
    base_font: u16,
    fields: [Option<SourceField>; 3],
    annotations: crate::annotations::SourceAnnotations,
    borders: std::rc::Rc<crate::borders::Borders>,
    /// Per page, the horizontal rules the page draws (display coordinates).
    rules: Vec<Vec<kanpo_pdf::rules::HRule>>,
    /// The source pages as the PDF sets them: every glyph, whether or not
    /// the text kept it.
    pages: std::rc::Rc<Vec<kanpo_pdf::Page>>,
    /// Per page, the (font, CID) of the glyphs the underline analysis bound
    /// to a character as a piece of its rule (`GlyphBinding`).
    rule_glyphs: std::rc::Rc<Vec<BTreeSet<(usize, u32)>>>,
}
struct SourceField {
    expected: String,
    double: Vec<bool>,
}
struct FieldStyle {
    expected: String,
    double: Vec<bool>,
    observed: String,
    annotations: Vec<crate::annotations::Mark>,
    position: usize,
    invalid_transform: bool,
}
pub(crate) struct Styles {
    base_font: u16,
    fields: [Option<RefCell<FieldStyle>>; 3],
    annotations: crate::annotations::Writer,
    borders: std::rc::Rc<crate::borders::Borders>,
    pages: std::rc::Rc<Vec<kanpo_pdf::Page>>,
    rule_glyphs: std::rc::Rc<Vec<BTreeSet<(usize, u32)>>>,
    /// Unverified readings of painted characters, keyed by (field, scalar
    /// position of the source character they precede).
    insertions: RefCell<std::collections::BTreeMap<(usize, usize), String>>,
    /// Blanks inside original lines (`spacing::line_gaps`), keyed by (field,
    /// scalar position of the character they precede).
    gaps: RefCell<BTreeMap<(usize, usize), crate::spacing::LineGap>>,
    /// Per run of lines set in columns ([`crate::tabs`]), whether every line
    /// of it has room for its stops: a run takes tabs whole or not at all.
    runs: RefCell<BTreeMap<usize, bool>>,
    indents: RefCell<crate::indents::Indents>,
    comments: std::cell::Cell<usize>,
    /// Whether the writer is inside a block frame's own box.
    framed: std::cell::Cell<bool>,
}
const FIELDS: [Field; 3] = [Field::Paragraph, Field::After, Field::Before];
fn index(f: Field) -> usize {
    match f {
        Field::Paragraph => 0,
        Field::After => 1,
        Field::Before => 2,
    }
}
impl SourceStyles {
    /// Per page, the horizontal rules the page draws.
    pub fn rules(&self) -> &[Vec<kanpo_pdf::rules::HRule>] {
        &self.rules
    }
    pub fn default_font(&self) -> usize {
        if self.base_font == 0 {
            21
        } else {
            self.base_font as usize
        }
    }
    pub fn from_media(source: &kanpo_parser::media::MediaAnalysis, pdf: &[u8]) -> Result<Self> {
        let mut out = Self::default();
        out.annotations = crate::annotations::SourceAnnotations::new(source)?;
        let mut sizes = BTreeMap::<u16, usize>::new();
        for b in &source.fonts.bindings {
            if let Some(size) = crate::annotations::half_points(b.points) {
                *sizes.entry(size).or_default() += b.length;
            }
        }
        // Only a document fallback: every certified native scalar keeps its
        // own explicit size. Unknown/OCR text uses the predominant source size.
        out.base_font = sizes
            .into_iter()
            .max_by_key(|&(size, count)| (count, size))
            .map_or(0, |(size, _)| size);
        out.borders = std::rc::Rc::new(crate::borders::Borders::from_media(pdf, source)?);
        let pages = kanpo_pdf::extract_pages(pdf).unwrap_or_default();
        out.rules = pages.iter().map(|p| kanpo_pdf::page_rules(p).horizontal).collect();
        // A rule piece is named by its place among the page's glyphs; it
        // counts only where that glyph's box holds the piece's ink.
        let mut rule_glyphs = vec![BTreeSet::new(); pages.len()];
        for binding in &source.underlines.glyph_bindings {
            for piece in &binding.decoration_components {
                let glyph = pages.get(binding.page).and_then(|p| p.glyphs.get(piece.glyph));
                if let Some(g) = glyph.filter(|g| (0..2).all(|i| g.bbox[i] <= piece.bounds[i] + 0.5 && piece.bounds[i + 2] <= g.bbox[i + 2] + 0.5)) {
                    rule_glyphs[binding.page].insert((g.font, g.cid));
                }
            }
        }
        out.rule_glyphs = std::rc::Rc::new(rule_glyphs);
        out.pages = std::rc::Rc::new(pages);
        for field in FIELDS {
            if !source.underlines.applied_fields.contains(&field) {
                continue;
            }
            let spans = source
                .underlines
                .parallel_bindings
                .iter()
                .filter(|s| s.field == field && s.parallel_strokes == 2)
                .collect::<Vec<_>>();
            let expected = source
                .documents
                .iter()
                .map(|d| d.field_text(field))
                .collect::<String>();
            let mut double = vec![false; expected.chars().count()];
            let mut valid = true;
            for span in spans {
                let Some(range) = crate::annotations::range(
                    &source.documents,
                    span.document,
                    field,
                    span.offset,
                    span.length,
                )
                .filter(|r| r.end <= double.len()) else {
                    valid = false;
                    break;
                };
                let word = source
                    .source_layout
                    .pages
                    .get(span.source_word.page)
                    .and_then(|p| p.words.get(span.source_word.word));
                if span.length == 0
                    || word.is_none_or(|w| {
                        w.id != span.source_word.word || w.status != WordStatus::Used
                    })
                    || double[range.clone()].iter().any(|&b| b)
                {
                    valid = false;
                    break;
                }
                double[range].fill(true);
            }
            if valid {
                out.fields[index(field)] = Some(SourceField { expected, double });
            }
        }
        Ok(out)
    }
    pub fn rebind_fonts(
        &mut self,
        pdf: &[u8],
        analysis: &kanpo_parser::Analysis,
        documents: &[Document],
        source: &kanpo_parser::media::MediaAnalysis,
    ) -> Result<()> {
        if FIELDS.iter().any(|&f| {
            documents
                .iter()
                .map(|d| d.field_text(f))
                .collect::<String>()
                != source
                    .documents
                    .iter()
                    .map(|d| d.field_text(f))
                    .collect::<String>()
        }) {
            let fonts = kanpo_parser::media::fonts::analyze_documents(pdf, analysis, documents)?;
            self.annotations.rebind_fonts(documents, &fonts)?;
        }
        Ok(())
    }
    pub fn bind(&self, documents: &[Document]) -> Styles {
        Styles {
            base_font: self.base_font,
            insertions: RefCell::default(),
            gaps: RefCell::default(),
            runs: RefCell::default(),
            indents: RefCell::default(),
            comments: std::cell::Cell::new(0),
            framed: std::cell::Cell::new(false),
            borders: self.borders.clone(),
            pages: self.pages.clone(),
            rule_glyphs: self.rule_glyphs.clone(),
            annotations: self.annotations.writer(),
            fields: std::array::from_fn(|i| {
                let actual = documents
                    .iter()
                    .map(|d| d.field_text(FIELDS[i]))
                    .collect::<String>();
                let double = self.fields[i]
                    .as_ref()
                    .filter(|source| source.expected == actual)
                    .map_or_else(
                        || vec![false; actual.chars().count()],
                        |source| source.double.clone(),
                    );
                Some(RefCell::new(FieldStyle {
                    annotations: self.annotations.marks(FIELDS[i], &actual),
                    expected: actual,
                    double,
                    observed: String::new(),
                    position: 0,
                    invalid_transform: false,
                }))
            }),
        }
    }
}
impl Styles {
    pub fn default_font(&self) -> usize {
        if self.base_font == 0 {
            21
        } else {
            self.base_font as usize
        }
    }
    /// The source pages as the PDF sets them, indexed by page.
    pub fn pages(&self) -> &[kanpo_pdf::Page] {
        &self.pages
    }
    /// Per page, the (font, CID) of the glyphs that set a rule beside a
    /// character.
    pub fn rule_glyphs(&self) -> &[BTreeSet<(usize, u32)>] {
        &self.rule_glyphs
    }
    /// What each source page paints, indexed by page.
    pub fn paint(&self) -> &[Option<Vec<[f64; 4]>>] {
        self.borders.paint()
    }
    pub fn table_borders(
        &self,
        t: &kanpo_parser::model::NestedTable,
        field: Field,
        physical: bool,
    ) -> crate::borders::CellPlan {
        self.borders.table(t, field, physical, self.framed.get())
    }
    /// Run `write` as the content of a block frame's box: tables in it no
    /// longer take the frame's sides as their own dashed edges.
    pub fn in_frame<T>(&self, write: impl FnOnce() -> T) -> T {
        let outer = self.framed.replace(true);
        let out = write();
        self.framed.set(outer);
        out
    }
    /// The scalar position the next text of `field` is written at.
    pub fn position(&self, field: Field) -> Option<usize> {
        Some(self.fields[index(field)].as_ref()?.borrow().position)
    }
    /// The original column of `field` at the position about to be written.
    pub fn column(&self, field: Field) -> Option<crate::indents::Column> {
        self.indents.borrow().column(field, self.position(field)?)
    }
    /// The block frames of `field` that enclose exactly the text being
    /// written at their positions: (scalar range, stroke size).
    pub fn block_frames(&self, field: Field) -> Vec<(std::ops::Range<usize>, u8)> {
        let Some(state) = &self.fields[index(field)] else {
            return vec![];
        };
        let state = state.borrow();
        self.borders
            .frames()
            .iter()
            .filter(|f| {
                f.field == field
                    && state.expected.chars().skip(f.range.start).take(f.range.len()).eq(f.text.chars())
            })
            .map(|f| (f.range.clone(), f.size))
            .collect()
    }
    /// The lines after a table of `field` that end a frame begun inside that
    /// table, where they are exactly the text being written at their
    /// positions: (scalar range, stroke size).
    pub fn frame_tails(&self, field: Field) -> Vec<(std::ops::Range<usize>, u8)> {
        let Some(state) = &self.fields[index(field)] else {
            return vec![];
        };
        let state = state.borrow();
        self.borders
            .tails()
            .iter()
            .filter(|f| {
                f.field == field
                    && state.expected.chars().skip(f.range.start).take(f.range.len()).eq(f.text.chars())
            })
            .map(|f| (f.range.clone(), f.size))
            .collect()
    }
    /// Permute source scalars by the same certified cell map as an image table.
    /// This is positional identity, including repeated/identical cell strings.
    pub fn remap_table(
        &self,
        field: Field,
        original: &Table,
        physical: &Table,
        map: &[((usize, usize), (usize, usize))],
    ) {
        fn text(items: &[Inline]) -> String {
            items
                .iter()
                .map(|i| match i {
                    Inline::Text { text, .. } => text
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect::<String>(),
                    Inline::Image { .. } => String::new(),
                    Inline::Table { table } => {
                        table.rows.iter().flatten().map(|c| text(c)).collect()
                    }
                })
                .collect()
        }
        let Some(state) = &self.fields[index(field)] else {
            return;
        };
        let mut state = state.borrow_mut();
        let remapped = (|| {
            let expected = state.expected.chars().collect::<Vec<_>>();
            let start = state.position;
            let mut offset = start;
            let mut cells = BTreeMap::new();
            for (r, row) in original.rows.iter().enumerate() {
                for (c, cell) in row.iter().enumerate() {
                    let chars = text(cell).chars().collect::<Vec<_>>();
                    let end = offset.checked_add(chars.len())?;
                    if expected.get(offset..end)? != chars.as_slice() {
                        return None;
                    }
                    cells.insert(
                        (r, c),
                        chars
                            .into_iter()
                            .zip(
                                state
                                    .double
                                    .get(offset..end)?
                                    .iter()
                                    .copied()
                                    .zip(state.annotations.get(offset..end)?.iter().copied()),
                            )
                            .collect::<Vec<_>>(),
                    );
                    offset = end;
                }
            }
            let mut moved = BTreeMap::new();
            let mut seen = BTreeSet::new();
            for &(source, target) in map {
                if !seen.insert(source) || moved.contains_key(&target) {
                    return None;
                }
                moved.insert(target, cells.get(&source)?.clone());
            }
            if cells
                .iter()
                .any(|(key, chars)| !chars.is_empty() && !seen.contains(key))
            {
                return None;
            }
            let mut scalars = Vec::new();
            for (r, row) in physical.rows.iter().enumerate() {
                for (c, cell) in row.iter().enumerate() {
                    let own = moved.remove(&(r, c)).unwrap_or_default();
                    if own.iter().map(|(c, _)| *c).collect::<String>() != text(cell) {
                        return None;
                    }
                    scalars.extend(own);
                }
            }
            if !moved.is_empty() || scalars.len() != offset - start {
                return None;
            }
            Some((start, offset, expected, scalars))
        })();
        let Some((start, end, mut expected, scalars)) = remapped else {
            state.invalid_transform = true;
            return;
        };
        expected.splice(start..end, scalars.iter().map(|(c, _)| *c));
        state.expected = expected.into_iter().collect();
        state
            .double
            .splice(start..end, scalars.iter().map(|(_, (double, _))| *double));
        state.annotations.splice(
            start..end,
            scalars.into_iter().map(|(_, (_, annotation))| annotation),
        );
    }
    pub fn set_indents(&self, indents: crate::indents::Indents) {
        *self.indents.borrow_mut() = indents;
    }
    /// Indent `p`, about to receive `text` of `field`, as its original lines
    /// are indented (see `indents`).
    pub fn indent_paragraph(&self, p: docx_rs::Paragraph, field: Field, text: &str, size: usize) -> docx_rs::Paragraph {
        let Some(position) = self.fields[index(field)].as_ref().map(|s| s.borrow().position) else {
            return p;
        };
        let indents = self.indents.borrow();
        if let Some(end) = indents.end_indent(field, position, text, size) {
            return p.align(docx_rs::AlignmentType::Right).indent(None, None, Some(end), None);
        }
        match indents.indent(field, position, text, size) {
            Some((left, special)) => p.indent(Some(left), special, None, None),
            None => p,
        }
    }
    /// How far before the end of the text area the right tab stop of the
    /// paragraph about to be written stands ([`crate::indents::Indents::tab_stop`]).
    pub fn tab_stop(&self, field: Field, size: usize) -> Option<usize> {
        let position = self.fields[index(field)].as_ref()?.borrow().position;
        self.indents.borrow().tab_stop(field, position, size)
    }
    /// Readings to insert, keyed by field and source scalar position.
    pub fn set_insertions(&self, insertions: &[(Field, usize, String)]) {
        *self.insertions.borrow_mut() = insertions.iter().map(|(f, p, t)| ((index(*f), *p), t.clone())).collect();
    }
    /// Blanks inside original lines, for the fields whose written text is
    /// still exactly the source stream the positions index.
    pub fn set_gaps(&self, streams: &[String; 3], gaps: Vec<crate::spacing::LineGap>) {
        let valid = std::array::from_fn::<bool, 3, _>(|i| {
            self.fields[i]
                .as_ref()
                .is_some_and(|s| s.borrow().expected == streams[i])
        });
        *self.gaps.borrow_mut() = gaps
            .into_iter()
            .filter(|g| valid[index(g.field)])
            .map(|g| ((index(g.field), g.position), g))
            .collect();
    }
    /// [`Styles::place_columns`] with no tabs.
    #[cfg(test)]
    pub fn place_gaps(&self, field: Field, line: Vec<(String, bool)>) -> Vec<(String, bool)> {
        self.place_columns(field, line, None).0
    }
    /// Put the original in-line blanks into `line` of `field`, about to be
    /// written at the field's current position. A blank goes only between two
    /// characters of the line that are still the two source characters it was
    /// measured between. Where the text already has full-width spaces there,
    /// they are kept and widened to the source width (「法律第　号」 printed
    /// three characters wide becomes 「法律第　　　号」); any other whitespace
    /// stays as written. A blank between two underlined characters is
    /// underlined as the page's rule runs across it or stops, where the page
    /// shows that.
    ///
    /// In a text area `area` = (width in twips, scale) wide, where the
    /// paragraph is one original line whose columns line up with the lines
    /// around it ([`crate::tabs`], D25), the blanks before its columns are
    /// tabs instead, returned with the paragraph's tab stops. Tabs are never
    /// underlined.
    pub fn place_columns(&self, field: Field, line: Vec<(String, bool)>, area: Option<(usize, f32)>) -> (Vec<(String, bool)>, Vec<(crate::tabs::Stop, usize)>) {
        let Some(state) = self.fields[index(field)].as_ref() else {
            return (line, vec![]);
        };
        let (start, expected) = {
            let s = state.borrow();
            (s.position, s.expected.chars().collect::<Vec<_>>())
        };
        let gaps = self.gaps.borrow();
        if gaps.range((index(field), start)..(index(field), usize::MAX)).next().is_none() {
            return (line, vec![]);
        }
        // The gaps written as tabs, and the paragraph's stops.
        let n = line.iter().flat_map(|(s, _)| s.chars()).filter(|c| !c.is_whitespace()).count();
        let tabs = gaps
            .range((index(field), start)..(index(field), start + n))
            .filter_map(|(&(_, p), g)| Some((p, g.tab?)))
            .collect::<Vec<_>>();
        // The blanks that can be tabs: between their two characters, with
        // nothing written there but full-width spaces. A line takes its tabs
        // all or none.
        let mut clear = BTreeSet::new();
        let (mut position, mut previous, mut plain) = (start, None, true);
        for c in line.iter().flat_map(|(s, _)| s.chars()) {
            if c.is_whitespace() {
                plain &= c == '\u{3000}';
                continue;
            }
            if let (Some(gap), Some(before)) = (gaps.get(&(index(field), position)), previous) {
                if plain && before == gap.before && c == gap.after {
                    clear.insert(position);
                }
            }
            (position, previous, plain) = (position + 1, Some(c), true);
        }
        let column = self.column(field);
        let text = line.iter().map(|(s, _)| s.as_str()).collect::<String>();
        let stops = area
            .zip(column)
            .filter(|_| !tabs.is_empty() && tabs.iter().all(|(p, t)| t.head == start && t.len == n && clear.contains(p)))
            .filter(|_| !self.indents.borrow().against_end(field, start, &text))
            .filter(|_| tabs.iter().all(|(_, t)| t.run == tabs[0].1.run))
            .and_then(|((width, scale), column)| {
                let stops = |own: &[crate::tabs::Tab]| crate::tabs::stops(own, column.top, column.end, width, scale);
                let run = tabs[0].1.run;
                let whole = *self.runs.borrow_mut().entry(run).or_insert_with(|| {
                    let mut lines = BTreeMap::<usize, Vec<crate::tabs::Tab>>::new();
                    for t in gaps.values().filter_map(|g| g.tab).filter(|t| t.run == run) {
                        lines.entry(t.head).or_default().push(t);
                    }
                    lines.values().all(|own| stops(own).is_some())
                });
                let own = tabs.iter().map(|(_, t)| *t).collect::<Vec<_>>();
                stops(&own).filter(|_| whole)
            })
            .unwrap_or_default();
        let tabbed = if stops.is_empty() { BTreeSet::new() } else { tabs.iter().map(|(p, _)| *p).collect() };
        // The line's own chunks are kept as they are; a blank widens the
        // whitespace already written before its character, in that
        // whitespace's style (a space the text keeps between two underlined
        // fields is not underlined); with none, it goes into the chunk of the
        // character it precedes, or alone between two chunks of different
        // styles (underlined only when both neighbors are).
        let mut out: Vec<(String, bool)> = Vec::new();
        let mut position = start;
        // The previous non-whitespace character and its style, and the
        // whitespace written since it: `Some(n)` for n full-width spaces,
        // `None` once any other whitespace appears, with the style of the
        // last of it.
        let mut previous: Option<(char, bool)> = None;
        let mut written = Some(0usize);
        let mut space_style = None;
        for (text, style) in line {
            let mut own = String::new();
            for c in text.chars() {
                if c.is_whitespace() {
                    written = written.filter(|_| c == '\u{3000}').map(|n| n + 1);
                    space_style = Some(style);
                } else {
                    if tabbed.contains(&position) {
                        // The blank is a tab: the full-width spaces already
                        // written before the character go.
                        let mut left = written.unwrap_or(0);
                        while left > 0 && own.ends_with('\u{3000}') {
                            own.pop();
                            left -= 1;
                        }
                        while left > 0 && own.is_empty() {
                            match out.last_mut() {
                                Some((t, _)) if t.ends_with('\u{3000}') => {
                                    t.pop();
                                    left -= 1;
                                    if t.is_empty() {
                                        out.pop();
                                    }
                                }
                                _ => break,
                            }
                        }
                        if !own.is_empty() {
                            out.push((std::mem::take(&mut own), style));
                        }
                        out.push(("\t".into(), false));
                    } else if let (Some(gap), Some((before, before_style)), Some(written)) =
                        (gaps.get(&(index(field), position)), previous, written)
                    {
                        // Between two underlined characters the page
                        // shows whether the rule runs on across the blank
                        // (`spacing::ruled`): the whole blank, the spaces
                        // already written too, is then styled as the rule
                        // runs.
                        let ruled = gap.ruled.filter(|_| before_style && style);
                        let restyle = ruled.is_some_and(|r| written > 0 && space_style != Some(r));
                        if before == gap.before
                            && c == gap.after
                            && (written < gap.spaces || restyle)
                            && position > 0
                            && expected.get(position - 1) == Some(&gap.before)
                            && expected.get(position) == Some(&gap.after)
                        {
                            let target = ruled.unwrap_or_else(|| space_style.unwrap_or(before_style && style));
                            let mut n = gap.spaces.saturating_sub(written);
                            if restyle {
                                let mut left = written;
                                while left > 0 && own.ends_with('\u{3000}') {
                                    own.pop();
                                    (left, n) = (left - 1, n + 1);
                                }
                                while left > 0 {
                                    match out.last_mut() {
                                        Some((t, _)) if own.is_empty() && t.ends_with('\u{3000}') => {
                                            t.pop();
                                            (left, n) = (left - 1, n + 1);
                                            if t.is_empty() {
                                                out.pop();
                                            }
                                        }
                                        _ => break,
                                    }
                                }
                            }
                            let blank = "\u{3000}".repeat(n);
                            if target == style {
                                own.push_str(&blank);
                            } else {
                                if !own.is_empty() {
                                    out.push((std::mem::take(&mut own), style));
                                }
                                out.push((blank, target));
                            }
                        }
                    }
                    position += 1;
                    previous = Some((c, style));
                    written = Some(0);
                    space_style = None;
                }
                own.push(c);
            }
            out.push((own, style));
        }
        (out, stops)
    }
    /// Add the runs for `text` to `p`, placing any pending painted-character
    /// reading right before its source character: highlighted, inside a
    /// comment that says the reading is unverified. The reading is not part of
    /// the certified source field, so field positions are unaffected.
    pub fn add_word_runs(
        &self,
        mut p: docx_rs::Paragraph,
        field: Field,
        text: &str,
        underlined: bool,
        bold: bool,
        scale: f32,
    ) -> docx_rs::Paragraph {
        let mut position = self.fields[index(field)].as_ref().map_or(0, |s| s.borrow().position);
        let mut segment = String::new();
        for c in text.chars() {
            if !c.is_whitespace() {
                let reading = self.insertions.borrow_mut().remove(&(index(field), position));
                if let Some(reading) = reading {
                    // The parser renders the empty-looking seam where the
                    // shape is painted as a space; the reading fills it.
                    let kept = segment.trim_end().len();
                    segment.truncate(kept);
                    for r in self.word_runs_scaled(field, &segment, underlined, bold, scale) {
                        p = p.add_run(r);
                    }
                    segment.clear();
                    let id = self.comments.get() + 1;
                    self.comments.set(id);
                    let note = docx_rs::Comment::new(id).author("kanpo-docx").add_paragraph(
                        docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(
                            "原本では文字ではなく図形で描かれた字を、同じPDFの字形と照合して読み取った候補です（未確認）。原本で確認してください。",
                        )),
                    );
                    let mut run = docx_rs::Run::new().add_text(reading).highlight("yellow");
                    if bold {
                        run = run.bold();
                    }
                    if scale != 1. {
                        run = run.size((self.default_font() as f32 * scale).round().max(1.) as usize);
                    }
                    p = p.add_comment_start(note).add_run(run).add_comment_end(id);
                }
                position += 1;
            }
            segment.push(c);
        }
        for r in self.word_runs_scaled(field, &segment, underlined, bold, scale) {
            p = p.add_run(r);
        }
        p
    }
    pub fn word_runs_scaled(
        &self,
        field: Field,
        text: &str,
        underlined: bool,
        bold: bool,
        scale: f32,
    ) -> Vec<docx_rs::Run> {
        let start = self.fields[index(field)]
            .as_ref()
            .map_or(0, |s| s.borrow().position);
        let chunks = self.runs(field, text, underlined);
        let mut position = start;
        let mut parts: Vec<(String, Underline, crate::annotations::Mark)> = Vec::new();
        for (text, underline) in chunks {
            for c in text.chars() {
                let underline = if c == '\t' { Underline::None } else { underline };
                let mark = if c.is_whitespace() {
                    // Spaces inherit neighboring native typography, never
                    // ruby, baseline shifts or the text enclosure.
                    let next = self.fields[index(field)]
                        .as_ref()
                        .and_then(|s| {
                            let s = s.borrow();
                            s.annotations
                                .get(position)
                                .or_else(|| {
                                    position.checked_sub(1).and_then(|i| s.annotations.get(i))
                                })
                                .copied()
                        })
                        .unwrap_or_default();
                    // Whitespace between the lanes of one split is the
                    // renderer's lane boundary, like the 「・」 joiner.
                    let previous = self.fields[index(field)].as_ref().and_then(|s| {
                        position.checked_sub(1).and_then(|i| s.borrow().annotations.get(i).copied())
                    });
                    let between = previous
                        .filter(|p| p.warichu != 0 && p.warichu == next.warichu && (p.lane, next.lane) == (1, 2))
                        .map_or(0, |p| p.warichu);
                    crate::annotations::Mark {
                        font: next.font,
                        family: next.family,
                        weight: next.weight,
                        warichu: between,
                        joiner: between != 0,
                        ..Default::default()
                    }
                } else {
                    let m = self.fields[index(field)]
                        .as_ref()
                        .and_then(|s| s.borrow().annotations.get(position).copied())
                        .unwrap_or_default();
                    position += 1;
                    m
                };
                if let Some((text, _, _)) = parts
                    .last_mut()
                    .filter(|(t, u, m)| *u == underline && *m == mark && (c == '\t') == t.ends_with('\t'))
                {
                    text.push(c);
                } else {
                    parts.push((c.to_string(), underline, mark));
                }
            }
        }
        parts
            .into_iter()
            .map(|(text, underline, mark)| {
                let mut r = docx_rs::Run::new();
                for (k, piece) in text.split('\t').enumerate() {
                    if k > 0 {
                        r = r.add_tab();
                    }
                    if !piece.is_empty() {
                        r = r.add_text(piece);
                    }
                }
                if mark.font == 0 && scale != 1. {
                    r = r.size((self.default_font() as f32 * scale).round().max(1.) as usize);
                }
                if bold {
                    r = r.bold();
                }
                if let Some(kind) = underline.value() {
                    r = r.underline(kind);
                }
                self.annotations.decorate_scaled(r, mark, scale)
            })
            .collect()
    }
    pub fn paragraph_font(&self, field: Field, text: &str) -> Option<usize> {
        let state = self.fields[index(field)].as_ref()?.borrow();
        let n = text.chars().filter(|c| !c.is_whitespace()).count();
        let fonts = state
            .annotations
            .get(state.position..state.position.checked_add(n)?)?;
        fonts
            .iter()
            .map(|m| m.font)
            .filter(|n| *n > 0)
            .max()
            .map(usize::from)
    }
    pub fn finish_xml(&self, xml: String) -> Result<String> {
        self.annotations.finish(xml)
    }
    pub fn runs(&self, field: Field, text: &str, underlined: bool) -> Vec<(String, Underline)> {
        let base = if underlined {
            Underline::Single
        } else {
            Underline::None
        };
        let Some(state) = &self.fields[index(field)] else {
            return vec![(text.into(), base)];
        };
        let mut state = state.borrow_mut();
        let mut out: Vec<(String, Underline)> = Vec::new();
        for c in text.chars() {
            let mut style = base;
            if !c.is_whitespace() {
                if state.double.get(state.position) == Some(&true) {
                    style = Underline::Double;
                }
                state.position += 1;
                state.observed.push(c);
            }
            if let Some((text, _)) = out.last_mut().filter(|(_, previous)| *previous == style) {
                text.push(c);
            } else {
                out.push((c.to_string(), style));
            }
        }
        out
    }
    pub fn finish(&self) -> Result<()> {
        for (field, state) in FIELDS.into_iter().zip(&self.fields) {
            if let Some(state) = state {
                let state = state.borrow();
                ensure!(
                    !state.invalid_transform
                        && state.observed == state.expected
                        && state.position == state.double.len(),
                    "certified decoration source field changed while writing {:?}",
                    field
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanpo_parser::media::{Block, Inline};
    fn document(text: &str) -> Document {
        Document {
            format: "prose".into(),
            blocks: vec![Block::Paragraph {
                runs: vec![Inline::Text {
                    text: text.into(),
                    underline: true,
                }],
            }],
        }
    }
    #[test]
    fn a_widened_blank_keeps_the_style_of_the_space_it_widens() {
        // Two underlined fields of an unruled list with the plain space the
        // text keeps between them, set four em apart: the added blanks stay
        // plain like that space, not underlined with the next field.
        let mut source = SourceStyles::default();
        source.fields[0] = Some(SourceField { expected: "甲乙".into(), double: vec![false, false] });
        let styles = source.bind(&[document("甲乙")]);
        let gap = crate::spacing::LineGap { field: Field::Paragraph, position: 1, spaces: 4, before: '甲', after: '乙', ruled: None, tab: None };
        styles.set_gaps(&["甲乙".into(), String::new(), String::new()], vec![gap]);
        assert_eq!(
            styles.place_gaps(Field::Paragraph, vec![("甲".into(), true), ("　".into(), false), ("乙".into(), true)]),
            vec![("甲".into(), true), ("　".into(), false), ("　　　".into(), false), ("乙".into(), true)]
        );
        // With no space written, the blank joins a chunk of its own style.
        assert_eq!(
            styles.place_gaps(Field::Paragraph, vec![("甲".into(), true), ("乙".into(), true)]),
            vec![("甲".into(), true), ("　　　　乙".into(), true)]
        );
    }
    #[test]
    fn scalar_offsets_survive_run_boundaries_and_non_source_spaces() {
        let mut source = SourceStyles::default();
        source.fields[0] = Some(SourceField {
            expected: "甲𠀀乙丁".into(),
            double: vec![false, true, true, false],
        });
        let styles = source.bind(&[document("甲𠀀乙丁")]);
        assert_eq!(
            styles.runs(Field::Paragraph, "甲　𠀀", true),
            vec![
                ("甲　".into(), Underline::Single),
                ("𠀀".into(), Underline::Double)
            ]
        );
        assert_eq!(
            styles.runs(Field::Paragraph, "乙丁", true),
            vec![
                ("乙".into(), Underline::Double),
                ("丁".into(), Underline::Single)
            ]
        );
        styles.finish().unwrap();
        let wrong = source.bind(&[document("甲𠀀乙異")]);
        assert_eq!(
            wrong.runs(Field::Paragraph, "甲𠀀乙異", true),
            vec![("甲𠀀乙異".into(), Underline::Single)]
        );
        wrong.finish().unwrap();
    }
    #[test]
    fn a_writer_reorder_cannot_silently_move_the_original_decoration() {
        let mut source = SourceStyles::default();
        source.fields[0] = Some(SourceField {
            expected: "甲乙".into(),
            double: vec![false, true],
        });
        let styles = source.bind(&[document("甲乙")]);
        styles.runs(Field::Paragraph, "乙甲", true);
        assert!(styles.finish().is_err());
    }

    #[test]
    fn a_certified_cell_permutation_moves_glyph_identity_even_for_identical_strings() {
        let mut source = SourceStyles::default();
        source.fields[0] = Some(SourceField {
            expected: "甲甲".into(),
            double: vec![true, false],
        });
        let styles = source.bind(&[document("甲甲")]);
        let cell = || {
            vec![Inline::Text {
                text: "甲".into(),
                underline: true,
            }]
        };
        let original = Table {
            rows: vec![vec![cell(), cell()]],
            merges: Vec::new(),
            seams: vec![],
        };
        styles.remap_table(
            Field::Paragraph,
            &original,
            &original,
            &[((0, 0), (0, 1)), ((0, 1), (0, 0))],
        );
        assert_eq!(
            styles.runs(Field::Paragraph, "甲甲", true),
            vec![
                ("甲".into(), Underline::Single),
                ("甲".into(), Underline::Double)
            ]
        );
        styles.finish().unwrap();
        let missing = source.bind(&[document("甲甲")]);
        missing.remap_table(Field::Paragraph, &original, &original, &[((0, 0), (0, 1))]);
        missing.runs(Field::Paragraph, "甲甲", true);
        assert!(
            missing.finish().is_err(),
            "incomplete cell maps cannot authorize a source permutation"
        );
    }

    #[test]
    fn a_blank_between_underlined_characters_is_underlined_as_the_page_s_rule_runs() {
        let mut source = SourceStyles::default();
        source.fields[0] = Some(SourceField { expected: "甲乙".into(), double: vec![false, false] });
        let styles = source.bind(&[document("甲乙")]);
        let gap = |ruled| crate::spacing::LineGap { field: Field::Paragraph, position: 1, spaces: 4, before: '甲', after: '乙', ruled, tab: None };
        let streams = ["甲乙".to_string(), String::new(), String::new()];
        let spaced = || vec![("甲".to_string(), true), ("　".to_string(), false), ("乙".to_string(), true)];
        let solid = || vec![("甲".to_string(), true), ("乙".to_string(), true)];
        // One rule under both characters and the blank: the space the text
        // keeps is underlined with the blanks that widen it.
        styles.set_gaps(&streams, vec![gap(Some(true))]);
        assert_eq!(styles.place_gaps(Field::Paragraph, spaced()), vec![("甲".into(), true), ("　　　　乙".into(), true)]);
        assert_eq!(styles.place_gaps(Field::Paragraph, solid()), vec![("甲".into(), true), ("　　　　乙".into(), true)]);
        // A rule under each character and none under the blank.
        styles.set_gaps(&streams, vec![gap(Some(false))]);
        assert_eq!(
            styles.place_gaps(Field::Paragraph, spaced()),
            vec![("甲".into(), true), ("　".into(), false), ("　　　".into(), false), ("乙".into(), true)]
        );
        assert_eq!(styles.place_gaps(Field::Paragraph, solid()), vec![("甲".into(), true), ("　　　　".into(), false), ("乙".into(), true)]);
        // A blank already as wide as printed is restyled too.
        styles.set_gaps(&streams, vec![crate::spacing::LineGap { spaces: 1, ..gap(Some(true)) }]);
        assert_eq!(styles.place_gaps(Field::Paragraph, spaced()), vec![("甲".into(), true), ("　乙".into(), true)]);
        // The rule says nothing about a blank beside a character that is
        // not underlined.
        styles.set_gaps(&streams, vec![gap(Some(true))]);
        assert_eq!(
            styles.place_gaps(Field::Paragraph, vec![("甲".into(), true), ("　".into(), false), ("乙".into(), false)]),
            vec![("甲".into(), true), ("　".into(), false), ("　　　乙".into(), false)]
        );
    }
}
