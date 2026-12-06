//! Sets a lone mark of a comparison row level with the paragraph it faces.
//!
//! The page prints the mark on the line of that paragraph. Word stacks the
//! paragraphs of each cell from the cell's top, each as tall as the lines it
//! wraps to in the cell's width, so the mark is level only when the
//! paragraphs above it are as tall as those above the paragraph it faces.
//! The space before the mark makes up the difference. It is estimated from
//! what the writer hands Word: cell widths, indents, sizes and text.

use super::{lone_mark, Mark};
use docx_rs::{Paragraph, TableCell, TableCellContent, TableChild, TableRowChild};
use kanpo_parser::media::Field;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;

thread_local! {
    /// Where each paragraph of a comparison cell starts in its field's
    /// stream, by paragraph id: (field, position). The writer builds cells
    /// several calls below the row that levels them, and a paragraph keeps
    /// its id (unique in the thread, as docx-rs numbers them) on the way up.
    static STARTS: RefCell<BTreeMap<String, (usize, usize)>> = const { RefCell::new(BTreeMap::new()) };
}

/// Forget the paragraphs of the document written before.
pub(crate) fn clear() {
    STARTS.with(|s| s.borrow_mut().clear());
}

/// Record that `p`, a paragraph of a cell, starts at `position` of `field`.
pub(crate) fn note(p: &Paragraph, field: Field, position: Option<usize>) {
    let side = match field {
        Field::After => 0,
        Field::Before => 1,
        Field::Paragraph => return,
    };
    if let Some(position) = position {
        STARTS.with(|s| s.borrow_mut().insert(p.id.clone(), (side, position)));
    }
}

/// The line pitch of Word's single spacing in ems, for the MS Mincho and MS
/// Gothic faces the writer names and no document grid: Word adds three
/// tenths of the em to the faces' own height of one em.
const PITCH: f32 = 1.3;

/// The left and right margin, in twips, of a cell whose table sets none.
const CELL_MARGIN: f32 = 108.;

/// A paragraph of one of the two cells as Word gets it.
struct Para {
    id: String,
    /// The cell that holds it: for each table down from the row's cell, the
    /// table's place among the tables of its cell, its row and its column.
    path: Vec<[usize; 3]>,
    /// The height of its lines, in points, where Word's setting is known.
    lines: Option<f32>,
    /// The pitch of its lines, in points.
    pitch: Option<f32>,
    /// The space before and after it the writer already set, in twips.
    before: u32,
    after: u32,
    mark: bool,
    /// Where it starts in its field's stream.
    pos: Option<usize>,
}

/// What Word stacks in a cell: a paragraph (its place in the list of its
/// field) or the rows of a table.
enum Block {
    Para(usize),
    Table(Vec<Vec<Cell>>),
}

struct Cell {
    /// Its first column in the grid of its table.
    col: usize,
    merge: Merge,
    blocks: Vec<Block>,
}

/// How a cell shares its column with the rows below and above it.
#[derive(Clone, Copy, PartialEq)]
enum Merge {
    /// A cell of its row alone.
    Own,
    /// The first cell of a cell that spans rows: it holds the content.
    Restart,
    /// The rest of a cell that spans rows.
    Continue,
}

/// The cell of one field of a comparison row.
struct Side {
    paras: Vec<Para>,
    cell: Cell,
}

/// Where Word sets the top of a paragraph's text, in points.
#[derive(Clone, Copy)]
struct Top {
    /// Below the top of its cell.
    cell: f32,
    /// Below the top of the comparison row, where everything above its
    /// cell has a known height.
    row: Option<f32>,
}

impl Side {
    /// The top of each paragraph, by its place in `paras`, with `spaces`
    /// (by place too) given before paragraphs. A paragraph below something
    /// of unknown height in its cell has none.
    fn tops(&self, spaces: &BTreeMap<usize, f32>) -> BTreeMap<usize, Top> {
        let mut out = BTreeMap::new();
        self.stack(&self.cell, Some(0.), spaces, &mut out);
        out
    }

    /// Stack the blocks of `cell`, whose top is `origin` below the top of
    /// the row, and return their height.
    fn stack(&self, cell: &Cell, origin: Option<f32>, spaces: &BTreeMap<usize, f32>, tops: &mut BTreeMap<usize, Top>) -> Option<f32> {
        let mut y = Some(0.);
        let lower = |y: Option<f32>, end: Option<f32>| y.zip(end).map(|(y, end)| y.max(end));
        for block in &cell.blocks {
            match block {
                Block::Para(i) => {
                    let p = &self.paras[*i];
                    let top = y.map(|y| y + p.before as f32 / 20. + spaces.get(i).copied().unwrap_or(0.));
                    if let Some(top) = top {
                        tops.insert(*i, Top { cell: top, row: origin.map(|o| o + top) });
                    }
                    y = top.zip(p.lines).map(|(top, lines)| top + lines + p.after as f32 / 20.);
                }
                Block::Table(rows) => {
                    // Where the content of each cell that spans rows ends,
                    // by column, until the rows it spans end.
                    let mut spanning = BTreeMap::<usize, Option<f32>>::new();
                    for row in rows {
                        // The rows a cell spans end no higher than its
                        // content: its last row takes what is missing.
                        for col in spanning.keys().copied().collect::<Vec<_>>() {
                            if !row.iter().any(|cell| cell.col == col && cell.merge == Merge::Continue) {
                                y = lower(y, spanning.remove(&col).flatten());
                            }
                        }
                        // A row is as tall as the tallest cell of its own.
                        // The rest of a spanning cell holds nothing Word
                        // shows, and sizes its row only where no other cell
                        // does.
                        let mut ends = [None, None];
                        for cell in row {
                            let height = self.stack(cell, origin.zip(y).map(|(o, y)| o + y), spaces, tops);
                            let end = y.zip(height).map(|(y, h)| y + h);
                            match cell.merge {
                                Merge::Restart => drop(spanning.insert(cell.col, end)),
                                merge => {
                                    let own = &mut ends[(merge == Merge::Continue) as usize];
                                    *own = Some(own.map_or(end, |tallest| lower(tallest, end)));
                                }
                            }
                        }
                        y = ends[0].or(ends[1]).unwrap_or(y);
                    }
                    for end in spanning.into_values() {
                        y = lower(y, end);
                    }
                }
            }
        }
        y
    }
}

/// Give each mark of `marks` the space before that sets it level with the
/// paragraph it faces. `cells` are the after and before cells of one
/// comparison row, `size` the size in half-points of a paragraph that states
/// none.
///
/// A mark faces a paragraph when exactly one of the lines printed level
/// with it begins a paragraph of the same cell of the facing field: the
/// row's cell itself, or the same row and column of the table in the same
/// place. The space is what the paragraphs above the two in their own
/// cells call for. The rows of two facing tables need not start level in
/// Word (a row above is taller in one); the space never makes up for that,
/// but is no more than sets the mark level where the mark's row starts
/// lower. Marks are taken from the top down, so a mark below another counts
/// the space the one above received. A mark already lower than the
/// paragraph it faces is left alone, as is one with something of unknown
/// height above it in its cell or above the paragraph it faces (an image,
/// a reading set above its text); a mark that begins the row's cell then
/// keeps the printed distance.
pub(crate) fn level(cells: [&mut TableCell; 2], marks: &[Mark], size: usize) {
    if marks.is_empty() {
        return;
    }
    let sides = [0, 1].map(|side| {
        let mut paras = vec![];
        let view = serde_json::to_value(&*cells[side]).unwrap_or_default();
        let cell = STARTS.with(|starts| read(&view, CELL_MARGIN, size as f32 / 2., side, &mut vec![], &starts.borrow(), &mut paras));
        Side { paras, cell }
    });
    // (the mark's side, the mark, the paragraph it faces, the printed drop)
    let mut pairs = marks
        .iter()
        .filter_map(|mark| {
            let (side, other) = (mark.field, 1 - mark.field);
            let m = sides[side].paras.iter().position(|p| p.mark && p.pos == Some(mark.pos))?;
            let mut faced = sides[other]
                .paras
                .iter()
                .enumerate()
                .filter(|(_, p)| p.path == sides[side].paras[m].path && p.pos.is_some_and(|pos| mark.faces.contains(&pos)))
                .map(|(i, _)| i);
            let f = faced.next().filter(|_| faced.next().is_none());
            (f.is_some() || mark.drop.is_some()).then_some((side, m, f, mark.drop))
        })
        .collect::<Vec<_>>();
    // From the top down: both fields list their paragraphs in that order.
    pairs.sort_by_key(|&(side, m, f, _)| if side == 0 { (Some(m), f) } else { (f, Some(m)) });
    let mut spaces: [BTreeMap<usize, f32>; 2] = Default::default();
    for (side, m, f, drop) in pairs {
        let tops = [0, 1].map(|s| sides[s].tops(&spaces[s]));
        let level = f.and_then(|f| tops[1 - side].get(&f)).zip(tops[side].get(&m)).zip(sides[side].paras[m].pitch);
        let space = match (level, drop) {
            (Some(((faced, own), pitch)), _) => {
                let in_cell = faced.cell - own.cell;
                let in_row = faced.row.zip(own.row).map(|(faced, own)| faced - own);
                Some(in_row.map_or(in_cell, |in_row| in_row.min(in_cell))).filter(|d| *d >= 0.5 * pitch)
            }
            (None, drop) => drop,
        };
        if let Some(space) = space {
            spaces[side].insert(m, space);
        }
    }
    let [after, before] = cells;
    for (side, cell) in [after, before].into_iter().enumerate() {
        for (&m, &pt) in &spaces[side] {
            let p = &sides[side].paras[m];
            if let Some(paragraph) = find(cell, &p.id) {
                let spacing = paragraph.property.line_spacing.take().unwrap_or_default();
                paragraph.property.line_spacing = Some(spacing.before(p.before + (pt * 20.).round() as u32));
            }
        }
    }
}

/// The paragraph of `cell`, or of a table inside it, with `id`.
fn find<'a>(cell: &'a mut TableCell, id: &str) -> Option<&'a mut Paragraph> {
    cell.children.iter_mut().find_map(|child| match child {
        TableCellContent::Paragraph(p) => (p.id == id).then_some(&mut **p),
        TableCellContent::Table(t) => t.rows.iter_mut().find_map(|TableChild::TableRow(row)| {
            row.cells.iter_mut().find_map(|TableRowChild::TableCell(cell)| find(cell, id))
        }),
        _ => None,
    })
}

/// Read `cell` (a serialized [`TableCell`] whose table sets `margin` twips
/// at the left and right of its cells), listing its paragraphs and those of
/// the tables inside it into `paras`. `size` is the size in points of a
/// paragraph that states none.
fn read(cell: &Value, margin: f32, size: f32, side: usize, path: &mut Vec<[usize; 3]>, starts: &BTreeMap<String, (usize, usize)>, paras: &mut Vec<Para>) -> Cell {
    let width = cell["property"]["width"]["width"].as_f64().map(|w| (w as f32 - 2. * margin) / 20.);
    let col = path.last().map_or(0, |place| place[2]);
    let mut blocks = vec![];
    let mut tables = 0;
    for child in cell["children"].as_array().into_iter().flatten() {
        let data = &child["data"];
        match child["type"].as_str() {
            Some("table") => {
                let sides = &data["property"]["margins"];
                let margin = match (sides["left"]["val"].as_f64(), sides["right"]["val"].as_f64()) {
                    (Some(l), Some(r)) => (l + r) as f32 / 2.,
                    _ => CELL_MARGIN,
                };
                let mut rows = vec![];
                for (r, row) in data["rows"].as_array().into_iter().flatten().enumerate() {
                    let mut c = 0;
                    let mut cells = vec![];
                    for cell in row["data"]["cells"].as_array().into_iter().flatten() {
                        path.push([tables, r, c]);
                        cells.push(read(&cell["data"], margin, size, side, path, starts, paras));
                        path.pop();
                        c += cell["data"]["property"]["gridSpan"].as_u64().unwrap_or(1) as usize;
                    }
                    rows.push(cells);
                }
                blocks.push(Block::Table(rows));
                tables += 1;
            }
            // Anything else is listed as a paragraph of unknown height.
            kind => {
                let id = data["id"].as_str().unwrap_or_default().to_string();
                let set = width.filter(|_| kind == Some("paragraph")).and_then(|w| Setting::of(data, w, size));
                let spacing = &data["property"]["lineSpacing"];
                let space = |key: &str| spacing[key].as_u64().unwrap_or(0) as u32;
                blocks.push(Block::Para(paras.len()));
                paras.push(Para {
                    path: path.clone(),
                    lines: set.as_ref().map(|s| s.lines as f32 * s.pitch),
                    pitch: set.as_ref().map(|s| s.pitch),
                    before: space("before"),
                    after: space("after"),
                    mark: lone_mark(&text(data)),
                    pos: starts.get(&id).filter(|s| s.0 == side).map(|s| s.1),
                    id,
                });
            }
        }
    }
    let merge = match cell["property"]["verticalMerge"].as_str() {
        None => Merge::Own,
        Some("restart") => Merge::Restart,
        Some(_) => Merge::Continue,
    };
    Cell { col, merge, blocks }
}

/// The text of a serialized paragraph.
fn text(paragraph: &Value) -> String {
    let runs = paragraph["children"].as_array().into_iter().flatten().filter(|c| c["type"] == "run");
    runs.flat_map(|r| r["data"]["children"].as_array().into_iter().flatten())
        .filter_map(|c| c["data"]["text"].as_str().filter(|_| c["type"] == "text"))
        .collect()
}

/// How Word sets a paragraph: the lines it wraps to and their pitch.
struct Setting {
    lines: usize,
    /// In points.
    pitch: f32,
}

impl Setting {
    /// `paragraph` (serialized) in a cell `width` points wide inside its
    /// margins, text that states no size being `default` points. Nothing
    /// for a paragraph holding more than plain text and breaks.
    fn of(paragraph: &Value, width: f32, default: f32) -> Option<Setting> {
        let property = &paragraph["property"];
        let size = |run: &Value| run["sz"].as_f64().map(|half| half as f32 / 2.);
        let own = size(&property["runProperty"]).unwrap_or(default);
        let mut glyphs = vec![];
        let mut largest = own;
        for child in paragraph["children"].as_array().into_iter().flatten() {
            match child["type"].as_str()? {
                "run" => {
                    // A styled run is one the writer rewrites after the
                    // build: a reading set above its text, two lines set in
                    // one.
                    if !child["data"]["runProperty"]["style"].is_null() {
                        return None;
                    }
                    let size = size(&child["data"]["runProperty"]).unwrap_or(own);
                    largest = largest.max(size);
                    for part in child["data"]["children"].as_array().into_iter().flatten() {
                        match part["type"].as_str()? {
                            "text" => glyphs.extend(part["data"]["text"].as_str()?.chars().map(|c| Glyph::Char(c, size))),
                            "break" => glyphs.push(Glyph::Break),
                            "tab" => glyphs.push(Glyph::Char('\u{3000}', size)),
                            "commentRangeStart" | "commentRangeEnd" => {}
                            _ => return None,
                        }
                    }
                }
                "commentRangeStart" | "commentRangeEnd" | "bookmarkStart" | "bookmarkEnd" => {}
                _ => return None,
            }
        }
        let size = largest;
        let spacing = &property["lineSpacing"];
        let pitch = match (spacing["line"].as_f64(), spacing["lineRule"].as_str()) {
            (Some(line), Some("exact" | "atLeast")) => line as f32 / 20.,
            (Some(line), _) => line as f32 / 240. * PITCH * size,
            (None, _) => PITCH * size,
        };
        let indent = &property["indent"];
        let twips = |v: &Value| v.as_f64().unwrap_or(0.) as f32 / 20.;
        let rest = width - twips(&indent["start"]) - twips(&indent["end"]);
        let special = twips(&indent["specialIndent"]["val"]);
        let first = match indent["specialIndent"]["type"].as_str() {
            Some("hanging") => rest + special,
            Some("firstLine") => rest - special,
            _ => rest,
        };
        Some(Setting { lines: lines(&glyphs, first, rest), pitch })
    }
}

/// A character of a paragraph with its size in points, or a line break.
#[derive(Clone, Copy)]
enum Glyph {
    Char(char, f32),
    Break,
}

/// Characters Word keeps together on a line: one full-width character, a
/// run of half-width letters and digits, or a space.
struct Unit {
    width: f32,
    first: char,
    last: char,
    space: bool,
    newline: bool,
}

/// A character the faces set half an em wide.
fn half(c: char) -> bool {
    c.is_ascii() || ('\u{FF61}'..='\u{FF9F}').contains(&c)
}

/// Characters Word's standard line breaking keeps off the start of a line.
const NOT_FIRST: &str = "!%),.:;?]}¢°’”‰′″℃、。々〉》」』】〕゛゜ゝゞ・ヽヾ！％），．：；？］｝｡｣､･ﾞﾟ￠";
/// Characters it keeps off the end of a line.
const NOT_LAST: &str = "$([\\{£¥‘“〈《「『【〔＄（［｛｢￡￥";
/// Closing marks it lets hang past the end of a line.
const HANGS: &str = "、。，．,.";

/// The lines `glyphs` wrap to in Word, the first line `first` points wide
/// and the others `rest`: left-aligned Japanese text without compression of
/// punctuation, with Word's standard set of characters barred from the
/// start and the end of a line, closing 「、」「。」 hanging past the end,
/// and a quarter em between Japanese and half-width letters or digits.
fn lines(glyphs: &[Glyph], first: f32, rest: f32) -> usize {
    let mut units: Vec<Unit> = vec![];
    for &glyph in glyphs {
        let Glyph::Char(c, size) = glyph else {
            units.push(Unit { width: 0., first: '\n', last: '\n', space: false, newline: true });
            continue;
        };
        let width = if half(c) { size / 2. } else { size };
        let word = |c: char| half(c) && !c.is_whitespace();
        let letter = |c: char| c.is_alphanumeric();
        match units.last_mut().filter(|u| !u.newline && !u.space && word(u.last) && word(c)) {
            Some(unit) => {
                unit.width += width;
                unit.last = c;
            }
            None => {
                // Word sets Japanese a quarter em off Latin letters and digits.
                let apart = units.last().is_some_and(|u| !u.newline && letter(u.last) && letter(c) && half(u.last) != half(c));
                units.push(Unit { width: width + if apart { size / 4. } else { 0. }, first: c, last: c, space: c.is_whitespace(), newline: false });
            }
        }
    }
    let breaks = |a: &Unit, b: &Unit| !NOT_LAST.contains(a.last) && !NOT_FIRST.contains(b.first) && !b.space;
    let (mut count, mut limit, mut x) = (1, first, 0.);
    // The first unit of the current line, and whether its end hangs.
    let (mut start, mut hung) = (0, false);
    for i in 0..units.len() {
        let unit = &units[i];
        if unit.newline {
            (count, limit, x, start, hung) = (count + 1, rest, 0., i + 1, false);
            continue;
        }
        if unit.space || i == start || (!hung && x + unit.width <= limit + 0.01) {
            x += unit.width;
            continue;
        }
        if !hung && unit.first == unit.last && HANGS.contains(unit.first) {
            x += unit.width;
            hung = true;
            continue;
        }
        // The line breaks at the last place before this unit it may.
        let at = (start + 1..=i).rev().find(|&k| breaks(&units[k - 1], &units[k])).unwrap_or(i);
        (count, limit, start, hung) = (count + 1, rest, at, false);
        x = units[at..=i].iter().map(|u| u.width).sum();
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapped(text: &str, first: f32, rest: f32) -> usize {
        lines(&text.chars().map(|c| Glyph::Char(c, 8.)).collect::<Vec<_>>(), first, rest)
    }

    /// A cell holding a one-column table: per row, the paragraphs of its
    /// cell as (text, position in `field`).
    fn nested(field: Field, rows: &[&[(&str, usize)]]) -> TableCell {
        use docx_rs::{Run, Table, TableRow, WidthType};
        let rows = rows.iter().map(|paragraphs| {
            let mut cell = TableCell::new().width(4000, WidthType::Dxa);
            for &(text, position) in *paragraphs {
                let p = Paragraph::new().size(16).add_run(Run::new().size(16).add_text(text));
                note(&p, field, Some(position));
                cell = cell.add_paragraph(p);
            }
            TableRow::new(vec![cell])
        });
        TableCell::new().width(4252, WidthType::Dxa).add_table(Table::new(rows.collect()))
    }

    /// The space before the paragraph `text` of `cell`, in twips.
    fn space(cell: &TableCell, text: &str) -> Option<u64> {
        let view = serde_json::to_string(cell).unwrap();
        let paragraph = view.split("\"type\":\"paragraph\"").find(|p| p.contains(text)).unwrap();
        paragraph.split_once("\"lineSpacing\":{\"before\":").map(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap())
    }

    #[test]
    fn a_mark_in_a_table_takes_the_lines_above_the_paragraph_it_faces() {
        // 「（新設）」 faces 「乙」, under 「（略）」 in the same row of the
        // facing table: one line of 8pt.
        let mut after = nested(Field::After, &[&[("甲", 0)], &[("（略）", 1), ("乙", 4)]]);
        let mut before = nested(Field::Before, &[&[("甲", 0)], &[("（新設）", 1)]]);
        let marks = [Mark { field: 1, pos: 1, faces: vec![4], drop: None }];
        level([&mut after, &mut before], &marks, 16);
        assert_eq!(space(&before, "（新設）"), Some(208));
        // No line printed level with it begins a paragraph of that cell.
        let mut before = nested(Field::Before, &[&[("甲", 0)], &[("（新設）", 1)]]);
        level([&mut after, &mut before], &[Mark { field: 1, pos: 1, faces: vec![2], drop: None }], 16);
        assert_eq!(space(&before, "（新設）"), None);
    }

    #[test]
    fn a_mark_whose_row_starts_lower_takes_no_more_than_sets_it_level() {
        // The row above the mark's is a line taller than the row above the
        // facing one, so the mark already stands beside 「乙」.
        let mut after = nested(Field::After, &[&[("甲", 0)], &[("（略）", 1), ("乙", 4)]]);
        let mut before = nested(Field::Before, &[&[("甲", 0), ("丙", 1)], &[("（新設）", 2)]]);
        level([&mut after, &mut before], &[Mark { field: 1, pos: 2, faces: vec![4], drop: None }], 16);
        assert_eq!(space(&before, "（新設）"), None);
        // A facing row that starts lower is not made up for: the mark takes
        // the one line 「（略）」 takes above 「乙」.
        let mut after = nested(Field::After, &[&[("甲", 0), ("丙", 1)], &[("（略）", 2), ("乙", 5)]]);
        let mut before = nested(Field::Before, &[&[("甲", 0)], &[("（新設）", 1)]]);
        level([&mut after, &mut before], &[Mark { field: 1, pos: 1, faces: vec![5], drop: None }], 16);
        assert_eq!(space(&before, "（新設）"), Some(208));
    }

    #[test]
    fn full_width_text_wraps_at_the_width_of_its_line() {
        assert_eq!(wrapped(&"あ".repeat(24), 192., 192.), 1);
        assert_eq!(wrapped(&"あ".repeat(25), 192., 192.), 2);
        // A hanging first line holds one character more.
        assert_eq!(wrapped(&"あ".repeat(49), 200., 192.), 2);
        assert_eq!(wrapped(&"あ".repeat(50), 200., 192.), 3);
    }

    #[test]
    fn closing_marks_hang_or_take_a_character_down_with_them() {
        // 「。」 hangs past the end of a full line.
        assert_eq!(wrapped(&format!("{}。", "あ".repeat(24)), 192., 192.), 1);
        // 「）」 may not start a line: the character before it goes down too,
        // so the second line holds one more.
        let text = format!("{}）{}", "あ".repeat(24), "い".repeat(22));
        assert_eq!(wrapped(&text, 192., 192.), 2);
        assert_eq!(wrapped(&format!("{text}い"), 192., 192.), 3);
        // 「（」 may not end a line.
        let text = format!("{}（{}", "あ".repeat(23), "い".repeat(23));
        assert_eq!(wrapped(&text, 192., 192.), 2);
        assert_eq!(wrapped(&format!("{text}い"), 192., 192.), 3);
    }

    #[test]
    fn half_width_runs_stay_together_a_quarter_em_off_the_japanese() {
        // 22 full-width characters and 「1234」: 22 + 2 ems and a quarter em.
        assert_eq!(wrapped(&format!("{}1234", "あ".repeat(22)), 196., 196.), 1);
        assert_eq!(wrapped(&format!("{}1234", "あ".repeat(22)), 192., 192.), 2);
        assert_eq!(wrapped(&format!("{}1234{}", "あ".repeat(22), "い".repeat(23)), 192., 192.), 3);
    }
}
