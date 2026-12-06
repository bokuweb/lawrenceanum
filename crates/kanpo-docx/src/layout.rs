//! Table geometry from the parsed source, without changing the public model.
use kanpo_parser::{model::NestedTable, trace::Table};
#[path = "alignment.rs"]
mod alignment;
pub(crate) use alignment::{indented_cells, Across, Alignment};
#[path = "column_grid.rs"]
mod column_grid;

pub(crate) fn header_rows(t: &NestedTable) -> usize {
    let end = t
        .merges
        .iter()
        .filter(|m| m.row == 0)
        .map(|m| m.rowspan)
        .max()
        .unwrap_or(0);
    if end > 1
        && end < t.rows.len()
        && t.merges
            .iter()
            .any(|m| m.row == 0 && m.colspan > 1 && m.rowspan < end)
    {
        end
    } else {
        0
    }
}

/// The values every fragment that holds a cell's row gives that cell alike:
/// `candidates` are (the rows of the joined table a fragment holds, its
/// values by cell of the joined table).
fn agreed<T: Clone + PartialEq>(
    candidates: Vec<(std::ops::Range<usize>, std::collections::BTreeMap<(usize, usize), T>)>,
) -> std::collections::BTreeMap<(usize, usize), T> {
    candidates
        .iter()
        .flat_map(|(_, c)| c)
        .filter(|&(key, value)| {
            candidates.iter().filter(|(rows, _)| rows.contains(&key.0)).all(|(_, c)| c.get(key) == Some(value))
        })
        .map(|(key, value)| (*key, value.clone()))
        .collect()
}

pub(crate) struct Layout<'a> {
    tables: Vec<&'a Table>,
    spacing: crate::spacing::Spacing,
    pages: Option<&'a [kanpo_parser::trace::PageTrace]>,
    derived: std::cell::RefCell<std::collections::BTreeMap<String, Option<Vec<f32>>>>,
    /// The size of the document's text in points, 0 until set.
    em: std::cell::Cell<f32>,
    /// Per table joined on a finer grid, the original table that opens it.
    origins: std::cell::RefCell<std::collections::BTreeMap<String, Option<NestedTable>>>,
    /// Per field, the start positions of the paragraphs set in the middle of
    /// their column (`Indents::centred`).
    centred: std::cell::RefCell<[std::collections::BTreeSet<usize>; 3]>,
    /// Per page, the horizontal rules the page draws (`SourceStyles::rules`).
    rules: std::cell::RefCell<Vec<Vec<kanpo_pdf::rules::HRule>>>,
}

pub(crate) struct PhysicalImageTable {
    pub widths: Vec<usize>,
    pub heights: Vec<f32>,
    pub scale: f32,
}

impl<'a> Layout<'a> {
    pub fn new(analysis: &'a kanpo_parser::Analysis) -> Self {
        Self {
            spacing: crate::spacing::Spacing::new(analysis),
            pages: Some(&analysis.pages),
            derived: Default::default(),
            origins: Default::default(),
            em: Default::default(),
            centred: Default::default(),
            rules: Default::default(),
            tables: analysis
                .pages
                .iter()
                .flat_map(|p| &p.regions)
                .flat_map(|r| &r.lines)
                .filter_map(|l| l.table.as_ref())
                .collect(),
        }
    }

    pub fn set_rules(&self, rules: &[Vec<kanpo_pdf::rules::HRule>]) {
        *self.rules.borrow_mut() = rules.to_vec();
    }

    pub fn set_em(&self, points: f32) {
        self.em.set(points);
    }

    pub fn set_centred(&self, centred: [std::collections::BTreeSet<usize>; 3]) {
        *self.centred.borrow_mut() = centred;
    }

    /// Whether the paragraph of `field` starting at scalar `position` is
    /// set in the middle of its column.
    pub fn centred(&self, field: kanpo_parser::media::Field, position: Option<usize>) -> bool {
        position.is_some_and(|p| self.centred.borrow()[crate::indents::index(field)].contains(&p))
    }

    pub fn label_gaps(&self, text: &str, prose: bool, field: kanpo_parser::media::Field) -> Vec<(usize, usize)> {
        self.spacing.gaps_in(text, prose, field)
    }

    pub fn columns(&self, t: &NestedTable, width: usize) -> Vec<usize> {
        if let Some(Some(edges)) = self
            .derived
            .borrow()
            .get(&serde_json::to_string(t).unwrap())
        {
            if let Some(columns) = scale_columns(edges, width) {
                return column_grid::holding(self, t, edges, columns, width);
            }
        }
        let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        let sources = self.tables.iter().filter(|source| supports_prefix(source, t) && column_edges(source).is_some()).collect::<Vec<_>>();
        let candidates = sources.iter().filter_map(|source| physical_columns(source, width)).collect::<Vec<_>>();
        if let Some(first) = candidates
            .first()
            .filter(|first| candidates.iter().all(|c| c == *first))
        {
            return match sources.first().and_then(|source| column_edges(source)) {
                Some(edges) => column_grid::holding(self, t, &edges, first.clone(), width),
                None => first.clone(),
            };
        }
        if candidates.is_empty() {
            if let Some(columns) = column_grid::columns(self, t, width) {
                return columns;
            }
        }
        // Explicitly declare even a geometry-free grid: an empty Word tblGrid
        // lets applications assign a horizontally merged header to wrong columns.
        (0..cols)
            .map(|c| width * (c + 1) / cols - width * c / cols)
            .collect()
    }

    /// The original tables `t` is made of, each with its page, the row of
    /// `t` it starts at and its reading axis: the table itself, or the
    /// fragments of a table joined over page and column breaks. The first
    /// fragment of a statement form is known by its cut rows. A later
    /// fragment is one whose rows, not all blank, spell rows of `t` at one
    /// place only, and only a table without a whole original is read from
    /// such fragments.
    fn fragments(&self, t: &NestedTable) -> Vec<(usize, &'a Table, &'a kanpo_parser::trace::PageTrace, usize)> {
        let mut out = vec![];
        let mut later = vec![];
        // The fragments that spell the first rows of `t` and no other rows,
        // without cut rows of their own.
        let mut opening = vec![];
        let compact = |s: String| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        for page in self.pages.unwrap_or_default() {
            for source in page
                .regions
                .iter()
                .flat_map(|r| &r.lines)
                .filter_map(|l| l.table.as_ref())
            {
                let own = source.to_nested();
                let n = own.rows.len();
                if n == 0 || n > t.rows.len() {
                    continue;
                }
                let mut transposed = source.clone();
                for c in &mut transposed.cells {
                    c.x0 = c.y0;
                    c.x1 = c.y1;
                }
                let axis = if column_edges(source).is_some() {
                    Some(0)
                } else if column_edges(&transposed).is_some() {
                    Some(1)
                } else {
                    None
                };
                // A fragment continued from another column of the page
                // often has cells in its first column only: the edges they
                // give must agree along one axis and disagree along the
                // other.
                let partial = match (known_edges(source), known_edges(&transposed)) {
                    (true, false) => Some(0),
                    (false, true) => Some(1),
                    _ => None,
                };
                let mut starts = vec![];
                for start in 0..=t.rows.len() - n {
                    // A cell merged over a break is in each fragment as
                    // many rows long as the fragment holds of it.
                    let merges = t
                        .merges
                        .iter()
                        .filter(|m| m.row < start + n && m.row + m.rowspan > start)
                        .map(|m| (m.row.max(start) - start, m.col, (m.row + m.rowspan).min(start + n) - m.row.max(start), m.colspan))
                        .filter(|m| m.2 > 1 || m.3 > 1)
                        .collect::<std::collections::BTreeSet<_>>();
                    if own.merges.iter().map(|m| (m.row, m.col, m.rowspan, m.colspan)).collect::<std::collections::BTreeSet<_>>() != merges
                        || own.rows.iter().zip(&t.rows[start..]).any(|(a, b)| {
                            a.len() != b.len()
                                || a.iter().zip(b).any(|(a, b)| {
                                    b.iter().any(|r| r.table.is_some())
                                        || compact(a.iter().map(|r| r.text.as_str()).collect())
                                            != compact(b.iter().map(|r| r.text.as_str()).collect())
                                })
                        })
                    {
                        continue;
                    }
                    starts.push(start);
                }
                let blank = source.cells.iter().all(|c| c.text.trim().is_empty());
                match (&starts[..], axis, partial) {
                    ([0, ..], Some(axis), _) if n == t.rows.len() || crate::borders::cut_rows(source) => {
                        out.push((0, source, page, axis))
                    }
                    (&[start], axis, partial) if start > 0 && !blank => {
                        later.extend(axis.or(partial).map(|axis| (start, source, page, axis)))
                    }
                    (&[0], Some(axis), _) if !blank => opening.push((0, source, page, axis)),
                    _ => {}
                }
            }
        }
        if !out.iter().any(|f| f.1.rows == t.rows.len()) {
            // A table continued over breaks whose first fragment has ruled
            // rows: that fragment is read too when it and the later ones
            // hold every row of `t` once, in order.
            if let ([first], true) = (&opening[..], out.is_empty()) {
                let mut rest = later.iter().map(|f| (f.0, f.1.rows)).collect::<Vec<_>>();
                rest.sort();
                let mut at = first.1.rows;
                if !rest.is_empty() && rest.iter().all(|&(start, rows)| start == std::mem::replace(&mut at, start + rows)) && at == t.rows.len() {
                    out.push(*first);
                }
            }
            out.extend(later);
        }
        out
    }

    pub fn alignments(
        &self,
        t: &NestedTable,
    ) -> std::collections::BTreeMap<(usize, usize), Alignment> {
        // A caption row is written centred unless the page shows another
        // alignment: there a cell set from its start is aligned so too.
        let captions = header_rows(t);
        let candidates = self
            .fragments(t)
            .into_iter()
            .map(|(start, source, page, axis)| {
                let mut map = alignment::source(source, page, axis);
                for key in alignment::start_set(source, page, axis) {
                    if key.0 + start < captions {
                        map.entry(key).or_insert(Alignment::Left);
                    }
                }
                // A caption cell whose lines fill it is set as the caption
                // cells of its row that show their alignment and start as
                // far in as it does, where those all agree.
                let leads = alignment::leads(source, page, axis);
                let like = |a: &(usize, usize), b: &(usize, usize)| {
                    a.0 == b.0 && matches!((leads.get(a), leads.get(b)), (Some(x), Some(y)) if (x - y).abs() <= 0.1)
                };
                let decided = alignment::filled(source, page, axis)
                    .into_iter()
                    .filter(|key| key.0 + start < captions && !map.contains_key(key))
                    .filter_map(|key| {
                        let mut shown = map.iter().filter(|(other, _)| like(&key, other)).map(|(_, v)| *v);
                        let first = shown.next()?;
                        shown.all(|v| v == first).then_some((key, first))
                    })
                    .collect::<Vec<_>>();
                map.extend(decided);
                (start..start + source.rows, map.into_iter().map(|((r, c), v)| ((r + start, c), v)).collect())
            })
            .collect::<Vec<_>>();
        agreed(candidates)
    }

    /// Where each cell of `t` sets its lines across the reading axis
    /// ([`alignment::across`]), where every fragment holding the cell's row
    /// shows the same.
    pub fn across(&self, t: &NestedTable) -> std::collections::BTreeMap<(usize, usize), Across> {
        let candidates = self
            .fragments(t)
            .into_iter()
            .map(|(start, source, page, axis)| {
                let map = alignment::across(source, page, axis);
                (start..start + source.rows, map.into_iter().map(|((r, c), v)| ((r + start, c), v)).collect())
            })
            .collect::<Vec<_>>();
        agreed(candidates)
    }

    /// The alignment of each paragraph of the cells of `t` whose original
    /// lines are anchored differently ([`alignment::source_lines`]): a
    /// paragraph that is one original line has that line's alignment, one
    /// wrapped over several lines none. A cell is listed only when its
    /// paragraphs spell its original lines in order.
    pub fn paragraph_alignments(
        &self,
        t: &NestedTable,
    ) -> std::collections::BTreeMap<(usize, usize), Vec<Option<Alignment>>> {
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let candidates = self
            .fragments(t)
            .into_iter()
            .map(|(start, source, page, axis)| {
                let cells = alignment::source_lines(source, page, axis)
                    .into_iter()
                    .filter_map(|((r, c), lines)| {
                        let text = t.rows.get(r + start)?.get(c)?.iter().map(|r| r.text.as_str()).collect::<String>();
                        let mut lines = lines.into_iter().peekable();
                        let mut out = vec![];
                        for paragraph in text.split('\n').map(compact).filter(|p| !p.is_empty()) {
                            let (first, alignment) = lines.next()?;
                            let mut read = first;
                            let mut wrapped = false;
                            while read.len() < paragraph.len() {
                                read.push_str(&lines.next()?.0);
                                wrapped = true;
                            }
                            if read != paragraph {
                                return None;
                            }
                            out.push(alignment.filter(|_| !wrapped));
                        }
                        lines.peek().is_none().then_some(((r + start, c), out))
                    })
                    .collect();
                (start..start + source.rows, cells)
            })
            .collect::<Vec<_>>();
        agreed(candidates)
    }

    /// The original table that opens `t`, with its page and reading axis:
    /// the one table of the document whose rows, not all blank, spell the
    /// first rows of `t` cell by cell and whose merged cells are those of
    /// `t` as far as its rows reach (a cell merged over the break that ends
    /// the fragment goes on in the next one). A cell of the fragment's last
    /// row may go on too: it spells the start of its cell of `t`. A table
    /// whose header was set on the grid of its next page
    /// ([`Layout::register_origin`]) opens as that header did. Only the
    /// tables of `page` count: two tables of the document may open alike (a
    /// statement printed twice, once cut short), but not two on one page.
    fn opening(&self, t: &NestedTable, page: &'a kanpo_parser::trace::PageTrace) -> Option<(&'a Table, usize)> {
        let origin = self.origins.borrow().get(&serde_json::to_string(t).unwrap()).cloned();
        let t = match &origin {
            Some(origin) => origin.as_ref()?,
            None => t,
        };
        let compact = |s: String| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let mut found = vec![];
        for source in page.regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()) {
            let own = source.to_nested();
            let n = own.rows.len();
            if n == 0 || n > t.rows.len() || source.cells.iter().all(|c| c.text.trim().is_empty()) {
                continue;
            }
            let merges = t
                .merges
                .iter()
                .filter(|m| m.row < n)
                .map(|m| kanpo_parser::model::CellMerge { rowspan: m.rowspan.min(n - m.row), ..*m })
                .filter(|m| m.rowspan > 1 || m.colspan > 1)
                .collect::<Vec<_>>();
            // The same merged cells, in whatever order each lists them.
            let listed = |merges: &[kanpo_parser::model::CellMerge]| merges.iter().map(|m| (m.row, m.col, m.rowspan, m.colspan)).collect::<std::collections::BTreeSet<_>>();
            if listed(&own.merges) != listed(&merges)
                || own.rows.iter().zip(&t.rows).enumerate().any(|(r, (a, b))| {
                    a.len() != b.len()
                        || a.iter().zip(b).any(|(a, b)| {
                            let (a, b) = (compact(a.iter().map(|r| r.text.as_str()).collect()), (b.iter().any(|r| r.table.is_some()), compact(b.iter().map(|r| r.text.as_str()).collect())));
                            b.0 || !(a == b.1 || (r + 1 == n && n < t.rows.len() && !a.is_empty() && b.1.starts_with(&a)))
                        })
                })
            {
                continue;
            }
            let mut transposed = source.clone();
            for c in &mut transposed.cells {
                c.x0 = c.y0;
                c.x1 = c.y1;
            }
            let axis = match (column_edges(source).is_some(), column_edges(&transposed).is_some()) {
                (true, _) => Some(0),
                (false, true) => Some(1),
                _ => match (known_edges(source), known_edges(&transposed)) {
                    (true, false) => Some(0),
                    (false, true) => Some(1),
                    _ => None,
                },
            };
            found.push((source, axis));
        }
        match &found[..] {
            &[(source, Some(axis))] => Some((source, axis)),
            _ => None,
        }
    }

    /// How far inside its column the page sets table `t`, in ems before
    /// and after it along the lines of `column`, the original column of the
    /// text the table is written in: the table's first rule stands one or
    /// more whole ems (the em of the table's text) past the column's top,
    /// and its last rule whole ems before the column's end, or level with
    /// it. `None` unless the original table that opens `t`
    /// ([`Layout::opening`]) stands on the page and along the axis of
    /// `column`, or when its first rule is off the em grid or further in
    /// than a provision is indented.
    pub fn insets(&self, t: &NestedTable, column: Option<crate::indents::Column>) -> Option<(usize, usize)> {
        let column = column?;
        let page = self.pages?.get(column.page)?;
        let (source, axis) = self.opening(t, page)?;
        if axis != column.axis {
            return None;
        }
        // The table's own first and last rule: the bounds of its cells. The
        // bounds of a table cut at a break can reach to a frame around it.
        let along = |c: &kanpo_parser::trace::TableCell| if axis == 1 { (c.y0, c.y1) } else { (c.x0, c.x1) };
        let start = source.cells.iter().map(|c| along(c).0).reduce(f32::min)?;
        let far = source.cells.iter().map(|c| along(c).1).reduce(f32::max)?;
        let em = crate::indents::body_em(source.cells.iter().flat_map(|c| &c.words).filter_map(|&id| {
            let b = page.original_glyph_bounds(id)?;
            Some(if axis == 1 { (b[2] - b[0], b[3] - b[1]) } else { (b[3] - b[1], b[2] - b[0]) })
        }))?;
        // A table set inside its column has its lines to itself: a box
        // that follows other text on its line stands where that text ends.
        // (Text before the table's first rule or after its last.)
        let across = |b: [f32; 4]| if axis == 1 { (b[0], b[2]) } else { (b[1], b[3]) };
        let (near, off) = source.cells.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), c| {
            let (a, b) = across([c.x0, c.y0, c.x1, c.y1]);
            (lo.min(a), hi.max(b))
        });
        let own = source.cells.iter().flat_map(|c| &c.words).collect::<std::collections::BTreeSet<_>>();
        if page.words.iter().any(|w| {
            let b = [w.x0, w.y0, w.x1, w.y1];
            let (a, z) = across(b);
            let (lo, hi) = if axis == 1 { (b[1], b[3]) } else { (b[0], b[2]) };
            !own.contains(&w.id)
                && !w.text.trim().is_empty()
                && w.status == kanpo_parser::trace::WordStatus::Used
                && a.max(near) + 1. < z.min(off)
                && (hi <= start + 1. || lo >= far - 1.)
                && hi > column.top
                && lo < column.end
        }) {
            return None;
        }
        let whole = |v: f32| ((v - v.round()).abs() <= 0.25).then_some(v.round());
        let before = whole((start - column.top) / em).filter(|v| (1. ..=10.).contains(v))?;
        let after = whole((column.end - far) / em).filter(|v| (0. ..=10.).contains(v)).unwrap_or(0.);
        Some((before as usize, after as usize))
    }

    pub fn padding(&self, t: &NestedTable, width: usize) -> Option<usize> {
        let mut candidates = Vec::new();
        for page in self.pages? {
            for source in page
                .regions
                .iter()
                .flat_map(|r| &r.lines)
                .filter_map(|l| l.table.as_ref())
                .filter(|s| supports_prefix(s, t))
            {
                let axis = if column_edges(source).is_some() {
                    0
                } else {
                    let mut transposed = source.clone();
                    for c in &mut transposed.cells {
                        c.x0 = c.y0;
                        c.x1 = c.y1;
                    }
                    if column_edges(&transposed).is_none() {
                        continue;
                    }
                    1
                };
                let mut gaps = Vec::new();
                let mut valid = true;
                for c in &source.cells {
                    if c.text.trim().is_empty() {
                        continue;
                    }
                    let words = c
                        .words
                        .iter()
                        .filter_map(|id| page.words.get(*id))
                        .filter(|w| !w.text.trim().is_empty())
                        .collect::<Vec<_>>();
                    if words.is_empty() {
                        valid = false;
                        break;
                    }
                    let (left, right) = if axis == 0 {
                        (c.x0, c.x1)
                    } else {
                        (c.y0, c.y1)
                    };
                    // A line that opens with a bracket set half an em
                    // back, so that its stroke stands level with the lines
                    // around it (「（四七〇MHz…」 inside a cell), keeps its
                    // blank half before the cell's inset: the other lines
                    // of the cell show the inset.
                    let starts = words.iter().filter_map(|w| Some((page.original_glyph_bounds(w.id)?, w.text.starts_with(OPENING)))).collect::<Vec<_>>();
                    let others = starts.iter().filter(|s| !s.1).map(|s| s.0[axis]).fold(f32::INFINITY, f32::min);
                    let mut lo = right;
                    for w in words {
                        let Some(b) = page.original_glyph_bounds(w.id) else {
                            valid = false;
                            break;
                        };
                        let em = b[3 - axis] - b[1 - axis];
                        if w.text.starts_with(OPENING) && ((others - b[axis]) / em - 0.5).abs() <= 0.1 {
                            continue;
                        }
                        // Hanging end punctuation can extend its em envelope
                        // into/past the trailing inset. It is not evidence of
                        // zero cell padding. Use the authored leading bearing
                        // for Word's shared symmetric inset instead.
                        if b[axis] < left || right <= b[axis] {
                            valid = false;
                            break;
                        }
                        lo = lo.min(b[axis]);
                    }
                    gaps.push(lo - left);
                }
                if !valid {
                    continue;
                }
                let Some(gap) = gaps.into_iter().reduce(f32::min) else {
                    continue;
                };
                let extent = if axis == 0 {
                    source.x1 - source.x0
                } else {
                    source.y1 - source.y0
                };
                if gap.is_finite() && gap > 0. && extent > 0. {
                    candidates.push((gap / extent * width as f32).round() as usize);
                }
            }
        }
        let first = *candidates.first()?;
        candidates.iter().all(|v| *v == first).then_some(first)
    }

    /// The side margin of the cells of `t` written with columns `grid`:
    /// [`Layout::padding`], or less where that would cost a column a
    /// character of its longest printed line ([`column_grid::margin`]).
    pub fn margin(&self, t: &NestedTable, width: usize, grid: &[usize]) -> Option<usize> {
        let given = self.padding(t, width);
        match column_grid::printed(self, t, 0).or_else(|| column_grid::printed(self, t, 1)) {
            Some(printed) if printed.len() == grid.len() => column_grid::margin(&printed, grid, given),
            _ => given,
        }
    }

    pub fn source_columns(
        &self,
        t: &NestedTable,
    ) -> Option<(usize, kanpo_parser::trace::Role, bool, Vec<f32>)> {
        let mut candidates = Vec::new();
        for (page, p) in self.pages?.iter().enumerate() {
            for r in &p.regions {
                for l in &r.lines {
                    let Some(source) = l.table.as_ref().filter(|s| s.to_nested() == *t) else {
                        continue;
                    };
                    let (normal, edges) = if let Some(e) = column_edges(source) {
                        (true, e)
                    } else {
                        let mut s = source.clone();
                        for c in &mut s.cells {
                            c.x0 = c.y0;
                            c.x1 = c.y1;
                        }
                        (false, column_edges(&s)?)
                    };
                    let origin = edges[0];
                    candidates.push((
                        page,
                        r.role,
                        normal,
                        edges.into_iter().map(|x| x - origin).collect(),
                    ));
                }
            }
        }
        (candidates.len() == 1).then(|| candidates.remove(0))
    }

    /// The original table whose header `t` was made from on a finer grid
    /// ([`Layout::register_origin`]), with its page, the axis its columns
    /// run across, and its cells moved onto the columns of that grid: a
    /// cell between two bounds of the grid spans the columns between them.
    /// `None` when that header is not one table of the document or a bound
    /// of it is not one bound of the grid.
    pub(crate) fn origin_on_grid(&self, t: &NestedTable) -> Option<(Table, &'a kanpo_parser::trace::PageTrace, usize)> {
        let key = serde_json::to_string(t).unwrap();
        let origin = self.origins.borrow().get(&key).cloned()??;
        let fine = self.derived.borrow().get(&key).cloned()??;
        let mut found = vec![];
        for page in self.pages? {
            for source in page.regions.iter().flat_map(|r| &r.lines).filter_map(|l| l.table.as_ref()).filter(|s| s.to_nested() == origin) {
                found.push((source, page));
            }
        }
        let [(source, page)] = found[..] else { return None };
        let mut turned = source.clone();
        for c in &mut turned.cells {
            c.x0 = c.y0;
            c.x1 = c.y1;
        }
        let (axis, edges) = match column_edges(source) {
            Some(edges) => (0, edges),
            None => (1, column_edges(&turned)?),
        };
        let at = |x: f32| {
            let mut near = fine.iter().enumerate().filter(|(_, f)| (*f - (x - edges[0])).abs() <= 1.).map(|(i, _)| i);
            match (near.next(), near.next()) {
                (Some(i), None) => Some(i),
                _ => None,
            }
        };
        let mut moved = source.clone();
        moved.cols = fine.len() - 1;
        for c in &mut moved.cells {
            let (a, b) = (at(edges[c.col])?, at(edges[c.col + c.colspan])?);
            (b > a).then_some(())?;
            (c.col, c.colspan) = (a, b - a);
        }
        Some((moved, page, axis))
    }

    /// Record that `t` was made from the original table `origin` and the
    /// table after it, on a finer grid than `origin` has.
    pub fn register_origin(&self, t: &NestedTable, origin: NestedTable) {
        let key = serde_json::to_string(t).unwrap();
        self.origins
            .borrow_mut()
            .entry(key)
            .and_modify(|old| {
                if old.as_ref() != Some(&origin) {
                    *old = None
                }
            })
            .or_insert(Some(origin));
    }

    pub fn register_columns(&self, t: &NestedTable, edges: Vec<f32>) {
        let key = serde_json::to_string(t).unwrap();
        self.derived
            .borrow_mut()
            .entry(key)
            .and_modify(|old| {
                if old.as_ref() != Some(&edges) {
                    *old = None
                }
            })
            .or_insert(Some(edges));
    }

    /// Invert a source-proved vertical table only when both physical axes agree
    /// with every logical span. The image-bearing source layout then remains a
    /// single editable table, rather than placing its image beside subfields.
    pub fn physical_image_table(
        &self,
        t: &NestedTable,
        width: usize,
        max_height: f32,
    ) -> Option<PhysicalImageTable> {
        let mut candidates = Vec::new();
        for source in &self.tables {
            if source.to_nested() != *t || physical_columns(source, width).is_some() {
                continue;
            }
            let mut physical = (*source).clone();
            physical.cols = source.rows;
            physical.rows = source.cols;
            for c in &mut physical.cells {
                let (row, col, rowspan, colspan) = (c.row, c.col, c.rowspan, c.colspan);
                c.row = col;
                c.col = source.rows.checked_sub(row + rowspan)?;
                c.rowspan = colspan;
                c.colspan = rowspan;
            }
            let xs = column_edges(&physical)?;
            let mut ys_table = physical.clone();
            ys_table.cols = physical.rows;
            for c in &mut ys_table.cells {
                c.col = c.row;
                c.colspan = c.rowspan;
                c.x0 = c.y0;
                c.x1 = c.y1;
            }
            let ys = column_edges(&ys_table)?;
            let (w, h) = (xs.last()? - xs[0], ys.last()? - ys[0]);
            let scale = 1_f32.min(width as f32 / 20. / w).min(max_height / h);
            if !scale.is_finite() || scale <= 0. {
                continue;
            }
            let widths = xs
                .windows(2)
                .map(|p| ((p[1] - p[0]) * scale * 20.).round() as usize)
                .collect::<Vec<_>>();
            let heights = ys
                .windows(2)
                .map(|p| ((p[1] - p[0]) * scale * 20.).round())
                .collect::<Vec<_>>();
            candidates.push(PhysicalImageTable {
                widths,
                heights,
                scale,
            });
        }
        let first = candidates.pop()?;
        candidates
            .iter()
            .all(|c| c.widths == first.widths && c.heights == first.heights)
            .then_some(first)
    }
}

/// The brackets that open a passage: at the head of a line their blank
/// half may be set outside the measure.
const OPENING: [char; 8] = ['（', '［', '〔', '「', '『', '【', '〈', '《'];

fn column_edges(t: &Table) -> Option<Vec<f32>> {
    let mut edges: Vec<Option<f32>> = vec![None; t.cols + 1];
    for c in &t.cells {
        for (i, x) in [(c.col, c.x0), (c.col + c.colspan, c.x1)] {
            let slot = edges.get_mut(i)?;
            if !x.is_finite() || slot.is_some_and(|old| (old - x).abs() > 1.) {
                return None;
            }
            *slot = Some(x);
        }
    }
    let edges = edges.into_iter().collect::<Option<Vec<_>>>()?;
    let span = edges.last()? - edges[0];
    if span <= 0. || edges.windows(2).any(|p| p[1] <= p[0]) {
        return None;
    }
    Some(edges)
}

/// Whether the column edges the cells of `t` give agree and stand in order,
/// where some columns may have no cell.
fn known_edges(t: &Table) -> bool {
    let mut edges: Vec<Option<f32>> = vec![None; t.cols + 1];
    for c in &t.cells {
        for (i, x) in [(c.col, c.x0), (c.col + c.colspan, c.x1)] {
            let Some(slot) = edges.get_mut(i) else { return false };
            if !x.is_finite() || slot.is_some_and(|old| (old - x).abs() > 1.) {
                return false;
            }
            *slot = Some(x);
        }
    }
    let known = edges.into_iter().flatten().collect::<Vec<_>>();
    known.len() >= 2 && known.windows(2).all(|p| p[1] > p[0])
}

fn physical_columns(t: &Table, width: usize) -> Option<Vec<usize>> {
    let edges = column_edges(t)?;
    scale_columns(&edges, width)
}
fn scale_columns(edges: &[f32], width: usize) -> Option<Vec<usize>> {
    let span = edges.last()? - edges[0];
    let scaled = edges
        .iter()
        .map(|x| (((x - edges[0]) / span) as f64 * width as f64).round() as usize)
        .collect::<Vec<_>>();
    let result = scaled.windows(2).map(|p| p[1] - p[0]).collect::<Vec<_>>();
    (!result.contains(&0)).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanpo_parser::trace::TableCell;

    fn source() -> Table {
        let xs = [0., 10., 30., 50., 100.];
        let ys = [0., 20., 60., 100.];
        let shapes = [
            (0, 0, 1, 2),
            (0, 2, 2, 1),
            (0, 3, 2, 1),
            (1, 0, 1, 1),
            (1, 1, 1, 1),
            (2, 0, 1, 1),
            (2, 1, 1, 1),
            (2, 2, 1, 1),
            (2, 3, 1, 1),
        ];
        Table {
            x0: 0.,
            y0: 0.,
            x1: 100.,
            y1: 100.,
            rows: 3,
            cols: 4,
            cells: shapes
                .into_iter()
                .map(|(row, col, rowspan, colspan)| TableCell {
                    row,
                    col,
                    rowspan,
                    colspan,
                    x0: xs[col],
                    x1: xs[col + colspan],
                    y0: ys[row],
                    y1: ys[row + rowspan],
                    text: format!("field-{row}-{col}"),
                    words: vec![],
                })
                .collect(),
        }
    }

    #[test]
    fn source_widths_are_translation_scale_and_continuation_independent() {
        let original = source();
        let mut nested = original.to_nested();
        nested.rows[2][0][0].text.push_str(" continuation");
        for (scale, dx, dy) in [(1., 0., 0.), (1.5, 100., 40.), (0.7, 31., 55.)] {
            let mut s = original.clone();
            for c in &mut s.cells {
                c.x0 = c.x0 * scale + dx;
                c.x1 = c.x1 * scale + dx;
                c.y0 = c.y0 * scale + dy;
                c.y1 = c.y1 * scale + dy;
            }
            assert_eq!(
                Layout {
                    tables: vec![&s],
                    spacing: Default::default(),
                    pages: None,
                    derived: Default::default(),
                    origins: Default::default(),
                    em: Default::default(),
                    centred: Default::default(),
                    rules: Default::default(),
                }
                .columns(&nested, 1000),
                vec![100, 200, 200, 500]
            );
        }
        assert_eq!(header_rows(&nested), 2);
    }

    #[test]
    fn original_cell_anchors_need_complete_tables_and_original_glyph_geometry() {
        let mut counts = [0usize; 3];
        for pdf in [
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf").as_slice(),
        ] {
            let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
            let a = &source.source_layout;
            let layout = Layout::new(a);
            for t in a
                .pages
                .iter()
                .flat_map(|p| &p.regions)
                .flat_map(|r| &r.lines)
                .filter_map(|l| l.table.as_ref())
            {
                let target = t.to_nested();
                let map = layout.alignments(&target);
                for value in map.values() {
                    counts[match value {
                        Alignment::Left => 0,
                        Alignment::Center => 1,
                        Alignment::Right => 2,
                    }] += 1;
                }
                if map.is_empty() {
                    continue;
                }
                let mut wrong = target.clone();
                wrong.rows[0][0].push(kanpo_parser::model::Run::plain("異なるセル"));
                assert!(
                    layout.alignments(&wrong).is_empty(),
                    "complete table identity is required"
                );
                let mut unknown = a.clone();
                for p in &mut unknown.pages {
                    for w in &mut p.words {
                        w.id += 100000;
                    }
                }
                assert!(
                    Layout::new(&unknown).alignments(&target).is_empty(),
                    "guessed rectangles cannot supply alignment"
                );
            }
        }
        eprintln!(
            "SOURCE-CELL-ALIGNMENTS left={} center={} right={}",
            counts[0], counts[1], counts[2]
        );
        assert!(
            counts.iter().all(|&n| n > 0),
            "originals exercise every alignment: {counts:?}"
        );
    }

    #[test]
    fn table_insets_use_original_leading_bearings_despite_hanging_end_punctuation() {
        let source = kanpo_parser::media::analyze_pdf(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-04.pdf"
        ))
        .unwrap();
        let a = &source.source_layout;
        let t = a.pages[0]
            .regions
            .iter()
            .flat_map(|r| &r.lines)
            .filter_map(|l| l.table.as_ref())
            .find(|t| t.cols == 4)
            .unwrap()
            .to_nested();
        assert_eq!(Layout::new(a).padding(&t, 6560), Some(80));
        assert_eq!(Layout::new(a).padding(&t, 13120), Some(160));
        let mut wrong = t.clone();
        for row in &mut wrong.rows {
            for cell in row {
                for run in cell {
                    run.text.push('異');
                }
            }
        }
        assert_eq!(Layout::new(a).padding(&wrong, 6560), None);
        let mut unknown = a.clone();
        for p in &mut unknown.pages {
            for w in &mut p.words {
                w.id += 100000;
            }
        }
        assert_eq!(Layout::new(&unknown).padding(&t, 6560), None);
    }

    #[test]
    fn conflicting_geometry_or_mismatched_header_uses_explicit_fallback_grid() {
        let a = source();
        let mut b = a.clone();
        for c in &mut b.cells {
            if c.x0 == 50. {
                c.x0 = 60.;
            }
            if c.x1 == 50. {
                c.x1 = 60.;
            }
        }
        let mut model = a.to_nested();
        assert_eq!(
            Layout {
                tables: vec![&a, &b],
                spacing: Default::default(),
                pages: None,
                derived: Default::default(),
                origins: Default::default(),
                em: Default::default(),
                centred: Default::default(),
                rules: Default::default(),
            }
            .columns(&model, 1000),
            vec![250; 4]
        );
        model.rows[0][0][0].text.push_str(" extra");
        assert_eq!(
            Layout {
                tables: vec![&a],
                spacing: Default::default(),
                pages: None,
                derived: Default::default(),
                origins: Default::default(),
                em: Default::default(),
                centred: Default::default(),
                rules: Default::default(),
            }
            .columns(&model, 1000),
            vec![250; 4]
        );
        let mut vertical = a.clone();
        for c in &mut vertical.cells {
            std::mem::swap(&mut c.x0, &mut c.y0);
            std::mem::swap(&mut c.x1, &mut c.y1);
        }
        assert!(physical_columns(&vertical, 1000).is_none());
    }
}

fn supports_prefix(source: &Table, t: &NestedTable) -> bool {
    if source.cols != t.rows.iter().map(Vec::len).max().unwrap_or(0)
        || source.rows > t.rows.len()
        || !source.cells.iter().any(|c| !c.text.trim().is_empty())
    {
        return false;
    }
    let nested = source.to_nested();
    // A merge reaching the fragment's last row may continue on the next page.
    if !nested.merges.iter().all(|m| {
        t.merges.contains(m)
            || (m.row + m.rowspan == source.rows
                && t.merges.iter().any(|n| {
                    (n.row, n.col, n.colspan) == (m.row, m.col, m.colspan) && n.rowspan > m.rowspan
                }))
    }) {
        return false;
    }
    // A joined continuation may extend the final row's text. All
    // nonempty source fields must still match at their own positions.
    if !nested.rows.iter().enumerate().all(|(r, row)| {
        row.iter().enumerate().all(|(c, runs)| {
            let text: String = runs.iter().map(|r| r.text.as_str()).collect();
            text.is_empty()
                || t.rows
                    .get(r)
                    .and_then(|row| row.get(c))
                    .is_some_and(|target| {
                        let target_text =
                            target.iter().map(|r| r.text.as_str()).collect::<String>();
                        target.iter().all(|r| r.table.is_none())
                            && (target_text == text
                                || (r + 1 == source.rows && target_text.starts_with(&text)))
                    })
        })
    }) {
        return false;
    }

    true
}
