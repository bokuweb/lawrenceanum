//! 解析結果（[`kanpo_parser::Analysis`]）を DOCX に書く。
//!
//! 記事ごとに、最初の行を太字の見出しにし、本文の段落（行ごとの段落）・本文の中の表・新旧対照表（2 列の表）を
//! 順に書く。記事の間は空の段落で区切る。表の結合セルは、左上のマスに `gridSpan` と縦の結合（`vMerge`）を付け、
//! 結合で覆われるマスは書かない（横）か、縦の結合の続きにする（縦）。

use crate::decorations::{SourceStyles, Styles};
use crate::layout::{header_rows, Layout};
use crate::pictures::Pictures;
use anyhow::{anyhow, ensure, Result};
use docx_rs::{
    AlignmentType, Docx, HeightRule, PageOrientationType, Paragraph, Run as DRun, RunFonts, Table,
    TableCell, TableCellContent, TableCellMargins, TableLayoutType, TableRow, TextDirectionType, VAlignType, VMergeType, WidthType,
};
use kanpo_parser::media::{Block, Document, Field, Inline, Table as MediaTable};
use kanpo_parser::model::{CellMerge, NestedTable, Run};

/// 本文の書体。字の大きさは原本の有効サイズを半ポイントで保持する。
const FONT: &str = "ＭＳ 明朝";
#[cfg(test)]
const SIZE: usize = 21;

/// 解析結果を DOCX のバイト列にする。
pub fn write(analysis: &kanpo_parser::Analysis) -> Result<Vec<u8>> {
    let documents = analysis
        .articles
        .iter()
        .map(|a| Document::from(&a.document))
        .collect::<Vec<_>>();
    write_documents(
        analysis,
        &documents,
        &Pictures::default(),
        &SourceStyles::default(),
        &[],
        None,
    )
}

pub(crate) fn write_documents(
    analysis: &kanpo_parser::Analysis,
    documents: &[Document],
    pictures: &Pictures,
    source_styles: &SourceStyles,
    painted: &[(Field, usize, String)],
    // Weight of the printed 「改正後」「改正前」 captions; unknown keeps them bold.
    label_bold: Option<bool>,
) -> Result<Vec<u8>> {
    ensure!(
        analysis.articles.len() == documents.len(),
        "native and rich article inventories differ"
    );
    let fields = [Field::Paragraph, Field::After, Field::Before];
    let original = fields.map(|field| kanpo_parser::source_underlines::field_text(analysis, field));
    for (field, expected) in fields.into_iter().zip(&original) {
        ensure!(
            documents
                .iter()
                .map(|d| d.field_text(field))
                .collect::<String>()
                == *expected,
            "rich document changed native {:?} text",
            field
        );
    }
    let layout = Layout::new(analysis);
    layout.set_rules(source_styles.rules());
    layout.set_em(source_styles.default_font() as f32 / 2.);
    let mut docx = Docx::new()
        .default_fonts(RunFonts::new().ascii(FONT).east_asia(FONT).hi_ansi(FONT))
        .default_size(source_styles.default_font());
    // Preserve the predominant source orientation. The default A4 margins are 1701
    // twips on each side; nested widths use the containing cell, not the page.
    let landscape = analysis.pages.iter().filter(|p| p.width > p.height).count() * 2
        > analysis.pages.len()
        || comparative_tables_need_landscape(analysis, &layout);
    let page_width = if landscape { 16838 } else { 11906 };
    if landscape {
        docx = docx
            .page_size(16838, 11906)
            .page_orient(PageOrientationType::Landscape);
    }
    let width = page_width - 2 * 1701;
    let mut documents = documents.to_vec();
    crate::continuations::apply(&mut documents, &layout);
    crate::paragraph_gaps::apply(analysis, &mut documents);
    crate::comparison_geometry::apply(analysis, &mut documents);
    crate::paragraph_gaps::apply_headings(analysis, &mut documents);
    crate::paragraph_gaps::apply_citation_joins(analysis, &mut documents);
    let signature_leading = crate::formalities::apply(analysis, &mut documents);
    // The page's paint is read through a binding of its own: the one the
    // writer uses binds the documents after their lines are split.
    let mut indents = crate::indents::Indents::new(
        analysis,
        &documents,
        source_styles.rules(),
        source_styles.bind(&documents).paint(),
    );
    indents.split(&mut documents, width);
    layout.set_centred(indents.centred());
    for (field, expected) in fields.into_iter().zip(&original) {
        let bag = |s: &str| {
            let mut b = std::collections::BTreeMap::new();
            for c in s.chars().filter(|c| !c.is_whitespace()) {
                *b.entry(c).or_insert(0usize) += 1;
            }
            b
        };
        let actual = documents
            .iter()
            .map(|d| d.field_text(field))
            .collect::<String>();
        ensure!(
            bag(&actual) == bag(expected),
            "source layout projection changed {:?} characters",
            field
        );
    }
    let styles = source_styles.bind(&documents);
    styles.set_insertions(painted);
    let (streams, gaps) = crate::spacing::line_gaps(analysis, styles.paint(), styles.pages(), styles.rule_glyphs(), &documents);
    styles.set_gaps(&streams, gaps);
    styles.set_indents(indents);
    let unruled = crate::comparison_rules::Unruled::new(analysis, &documents, styles.paint(), styles.pages());
    let notes = crate::comparison_notes::find(analysis, &documents, styles.paint());
    // The writer parts articles with an empty paragraph, except where the
    // page sets the next article on the very next line.
    let next_line_starts = crate::comparison_geometry::next_line_starts(analysis, &documents);
    let mark_drops = crate::comparison_geometry::mark_drops(analysis, &documents);
    let mut article_start = 0usize;
    for (k, (article, document)) in analysis.articles.iter().zip(&documents).enumerate() {
        if k > 0 && !next_line_starts.contains(&article_start) {
            docx = docx.add_paragraph(Paragraph::new());
        }
        article_start += document.field_text(Field::Paragraph).chars().count();
        let mut first = true;
        let mut paragraph_cursor = 0usize;
        let source_heading = article
            .text
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(str::trim)
            .filter(|line| {
                kanpo_parser::segment::is_heading_mark(line)
                    && line.ends_with('号')
                    && line.contains('第')
            });
        // The paragraphs of one line of the article's prose.
        let line_paragraphs = |line: Vec<(String, bool)>, first: &mut bool, paragraph_cursor: &mut usize| {
            let mut out = vec![];
            for line in split_source_heading(line, if *first { source_heading } else { None }) {
                let line = source_label_spaces(line, &layout, true, Field::Paragraph);
                let centred = layout.centred(Field::Paragraph, styles.position(Field::Paragraph));
                let (line, stops) = styles.place_columns(Field::Paragraph, line, (!centred).then_some((width, 1.)));
                let mut p = tab_stops(Paragraph::new(), &stops);
                if let Some(&twips) = signature_leading[k].get(paragraph_cursor) {
                    p = p.line_spacing(docx_rs::LineSpacing::new().line_rule(docx_rs::LineSpacingType::Exact).line(twips as i32));
                }
                *paragraph_cursor += line.iter().map(|(s,_)| s.chars().filter(|c| !c.is_whitespace()).count()).sum::<usize>();
                let text=line.iter().map(|r|r.0.as_str()).collect::<String>();
                let size=styles.paragraph_font(Field::Paragraph,&text);
                if let Some(size)=size{p=p.size(size);}
                p=styles.indent_paragraph(p,Field::Paragraph,&text,size.unwrap_or_else(||styles.default_font()));
                if let Some(end) = styles.tab_stop(Field::Paragraph, size.unwrap_or_else(|| styles.default_font())) {
                    p = p.add_tab(docx_rs::Tab::new().val(docx_rs::TabValueType::Right).pos(width - end));
                }
                if centred { p = p.align(AlignmentType::Center); }
                for (text, underline) in line {
                    p = styles.add_word_runs(p, Field::Paragraph, &text, underline, *first, 1.);
                }
                out.push(p);
                *first = false;
            }
            out
        };
        for (bi, block) in document.blocks.iter().enumerate() {
            match block {
                Block::Paragraph { runs } => {
                    // Leading lines already written as the note row of the
                    // comparison table before.
                    let skip = bi.checked_sub(1).and_then(|b| notes.get(&(k, b))).copied().unwrap_or(0);
                    for item in paragraph_items(runs).into_iter().skip(skip) {
                        match item {
                            Item::Line(line) => {
                                for p in line_paragraphs(line, &mut first, &mut paragraph_cursor) {
                                    docx = docx.add_paragraph(p);
                                }
                            }
                            Item::Table(t) => {
                                paragraph_cursor += table_scalar_count(t);
                                let mut docx_table = if contains_images(t) {
                                    table(t, width, &layout, pictures, &styles, Field::Paragraph)
                                } else {
                                    inset_table(t, width, &layout, pictures, &styles, Field::Paragraph, 1.).0
                                };
                                if contains_images(t)
                                    && layout
                                        .physical_image_table(&plain_table(t), width, 596.)
                                        .is_some()
                                {
                                    // Word starts a table on a new page from its
                                    // first paragraph. A separate empty paragraph
                                    // is needed only to part it from a table
                                    // just before, which Word would otherwise join.
                                    let after_table = matches!(
                                        docx.document.children.last(),
                                        Some(docx_rs::DocumentChild::Table(_))
                                    );
                                    match first_paragraph(&mut docx_table) {
                                        Some(p) if !after_table => {
                                            p.property.page_break_before = Some(true)
                                        }
                                        _ => {
                                            docx = docx.add_paragraph(
                                                Paragraph::new().page_break_before(true),
                                            )
                                        }
                                    }
                                }
                                docx = docx.add_table(docx_table);
                                first = false;
                            }
                            Item::Image(asset) => {
                                if let Some(p) = pictures.paragraph(
                                    asset,
                                    width,
                                    if landscape { 411. } else { 632. },
                                ) {
                                    docx = docx.add_paragraph(p)
                                }
                            }
                        }
                    }
                }
                Block::Shinkyu { rows, labels } => {
                    let (after, before) = labels
                        .as_ref()
                        .map_or(("改正後", "改正前"), |l| (l.after, l.before));
                    let field_width = width / 2;
                    let labels = |bold: bool| {
                        (vec![
                            cell_text(after, bold).width(field_width, WidthType::Dxa),
                            cell_text(before, bold).width(width - field_width, WidthType::Dxa),
                        ], false)
                    };
                    // The page prints the captions above the table's first
                    // line: their blanks and centring. A caption row the
                    // writer repeats on its own keeps the plain form.
                    let printed = crate::captions::printed(
                        analysis,
                        [styles.column(Field::After), styles.column(Field::Before)],
                        styles.paint(),
                        [after, before],
                    );
                    let mut trs = vec![match &printed {
                        Some([a, b]) => {
                            let centred = |text: &str| {
                                let mut cell = cell_text(text, label_bold.unwrap_or(true));
                                if let Some(TableCellContent::Paragraph(p)) = cell.children.first_mut() {
                                    p.property = p.property.clone().align(AlignmentType::Center);
                                }
                                cell
                            };
                            (vec![
                                centred(a).width(field_width, WidthType::Dxa),
                                centred(b).width(width - field_width, WidthType::Dxa),
                            ], false)
                        }
                        None => labels(label_bold.unwrap_or(true)),
                    }];
                    for (ri, row) in rows.iter().enumerate() {
                        // Whether the original draws no rule above this row.
                        let mut open = unruled.row(k, bi, ri);
                        // A lone mark the page sets lines below the row's top.
                        let dropped = |mut cell: TableCell, fi: usize| {
                            if let (Some(&pt), Some(TableCellContent::Paragraph(p))) = (mark_drops.get(&(k, bi, ri, fi)), cell.children.first_mut()) {
                                let spacing = p.property.line_spacing.take().unwrap_or_default();
                                p.property.line_spacing = Some(spacing.before((pt * 20.).round() as u32));
                            }
                            cell
                        };
                        let side = |runs: &[Inline], t: Option<&MediaTable>, field: Field| {
                            let mut runs = runs.to_vec();
                            if let Some(t) = t {
                                runs.push(Inline::Table { table: t.clone() });
                            }
                            cell_runs(
                                &runs,
                                field_width.saturating_sub(SHINKYU_CELL_MARGINS),
                                false,
                                true,
                                &layout,
                                pictures,
                                &styles,
                                field,
                            )
                            .width(field_width, WidthType::Dxa)
                        };
                        let after = comparison_parts(&row.after, row.after_table.as_ref());
                        let before = comparison_parts(&row.before, row.before_table.as_ref());
                        let compound_headers = after.iter().zip(&before).any(|((_, a), (_, b))| {
                            a.is_some_and(|t| header_rows(&plain_table(t)) > 0)
                                && b.is_some_and(|t| header_rows(&plain_table(t)) > 0)
                        });
                        if after.len() == before.len() && after.len() > 1 && compound_headers {
                            // Separate prose from paired embedded tables. An
                            // application can then move the table's header as a
                            // unit, rather than split it while breaking a long
                            // outer cell that started with the preceding prose.
                            // Scalars of each field in the parts before this
                            // one, and whether a part of the row is written.
                            let (mut within, mut cut) = ([0; 2], false);
                            for ((a, at), (b, bt)) in after.into_iter().zip(before) {
                                if a.is_empty() && b.is_empty() && at.is_none() && bt.is_none() {
                                    continue;
                                }
                                // A later part gets a rule above it only
                                // where the page draws one there.
                                if cut {
                                    open = unruled.part(k, bi, ri, within);
                                }
                                cut = true;
                                within[0] += crate::comparison_rules::scalars(a, at);
                                within[1] += crate::comparison_rules::scalars(b, bt);
                                if trs.len() > 1
                                    && at.is_some_and(|t| header_rows(&plain_table(t)) > 0)
                                    && bt.is_some_and(|t| header_rows(&plain_table(t)) > 0)
                                {
                                    // Nested multi-row headers can be split by
                                    // Word-compatible renderers while breaking
                                    // the outer row. Start the paired table on
                                    // a fresh page, keeping each inner table
                                    // intact and editable (no raster fallback).
                                    docx = docx.add_table(comparison_table(
                                        std::mem::take(&mut trs),
                                        width,
                                    ));
                                    docx = docx
                                        .add_paragraph(Paragraph::new().page_break_before(true));
                                    // The page prints no captions here:
                                    // the writer supplies this row, and
                                    // no glyph gives its weight (bold, as
                                    // every supplied caption).
                                    trs.push(labels(true));
                                    // The rule under the labels stays.
                                    open = false;
                                }
                                trs.push((vec![
                                    side(a, at, Field::After),
                                    side(b, bt, Field::Before),
                                ], std::mem::take(&mut open)));
                            }
                        } else {
                            trs.push((vec![
                                dropped(side(&row.after, row.after_table.as_ref(), Field::After), 0),
                                dropped(side(&row.before, row.before_table.as_ref(), Field::Before), 1),
                            ], open));
                        }
                    }
                    // The original's last, full-width row inside the frame.
                    if let (Some(&n), Some(Block::Paragraph { runs })) = (notes.get(&(k, bi)), document.blocks.get(bi + 1)) {
                        let mut cell = TableCell::new().grid_span(2).width(width, WidthType::Dxa);
                        for item in paragraph_items(runs).into_iter().take(n) {
                            let Item::Line(line) = item else { unreachable!("a note row has lines only") };
                            for p in line_paragraphs(line, &mut first, &mut paragraph_cursor) {
                                cell = cell.add_paragraph(p);
                            }
                        }
                        trs.push((vec![cell], false));
                    }
                    docx = docx.add_table(comparison_table(trs, width));
                    first = false;
                }
            }
        }
    }
    for image in pictures.remaining() {
        docx = docx.add_paragraph(
            Paragraph::new()
                .keep_next(true)
                .add_run(DRun::new().add_text(format!("原本{}ページの画像", image.page + 1))),
        );
        if let Some(p) = pictures.paragraph(image.asset, width, if landscape { 411. } else { 632. })
        {
            docx = docx.add_paragraph(p)
        }
    }
    styles.finish()?;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut package = docx.build();
    // docx-rs 0.4 has no tblHeader API. Only source-certified header rows
    // receive cantSplit in this writer; mark those rows as a repeated header
    // before packing, so applications also keep the multi-row band together.
    package.document = styles
        .finish_xml(String::from_utf8(package.document)?)?
        .replace("<w:cantSplit />", "<w:cantSplit /><w:tblHeader />")
        .into_bytes();
    package.pack(&mut out).map_err(|e| anyhow!("docx: {e}"))?;
    Ok(out.into_inner())
}

/// 新旧対照表の欄（セル）に入れる段落・表の幅は、欄の幅から左右のセル余白（既定 108 twip ずつ）を引く。
/// 左の余白だけ引くと、欄に入れた表の右端が欄の右の罫線に重なり、表の右端の線（枠の破線など）が
/// 欄の実線に隠れる（原本では表と欄の罫線の間があいている）。
const SHINKYU_CELL_MARGINS: usize = 220;

fn comparative_tables_need_landscape(
    analysis: &kanpo_parser::Analysis,
    layout: &Layout<'_>,
) -> bool {
    // Keep the source width of a refined comparison grid whenever the portrait
    // field would squeeze its real columns into one-character strips.
    let portrait_field = (11906. - 2. * 1701.) / 40. - 110. / 20.;
    analysis
        .articles
        .iter()
        .flat_map(|a| &a.document.blocks)
        .any(|b| {
            let kanpo_parser::model::Block::Shinkyu { rows, .. } = b else {
                return false;
            };
            rows.iter()
                .flat_map(|r| {
                    r.after
                        .iter()
                        .chain(&r.before)
                        .filter_map(|r| r.table.as_ref())
                        .chain(r.after_table.iter())
                        .chain(r.before_table.iter())
                })
                .any(|t| {
                    t.rows.iter().map(Vec::len).max().unwrap_or(0) >= 4
                        && layout.source_columns(t).is_some_and(|(_, _, _, edges)| {
                            edges.last().is_some_and(|&w| w > portrait_field)
                        })
                })
        })
}

// Restore only an independently recorded source heading at the article's
// beginning. Do not search the body for a law-name pattern or invent a title.
fn split_source_heading(
    line: Vec<(String, bool)>,
    heading: Option<&str>,
) -> Vec<Vec<(String, bool)>> {
    let Some(heading) = heading else {
        return vec![line];
    };
    let text = line.iter().map(|(s, _)| s.as_str()).collect::<String>();
    if text.len() <= heading.len() || !text.starts_with(heading) {
        return vec![line];
    }
    let (mut before, mut after, mut remaining) = (Vec::new(), Vec::new(), heading.len());
    for (text, style) in line {
        let n = remaining.min(text.len());
        if n > 0 {
            before.push((text[..n].into(), style));
            remaining -= n;
        }
        if n < text.len() {
            after.push((text[n..].into(), style));
        }
    }
    vec![before, after]
}

fn source_label_spaces(
    line: Vec<(String, bool)>,
    layout: &Layout<'_>,
    prose: bool,
    field: Field,
) -> Vec<(String, bool)> {
    let text = line.iter().map(|(s, _)| s.as_str()).collect::<String>();
    let gaps = layout.label_gaps(&text, prose, field);
    if gaps.is_empty() {
        return line;
    }
    let mut gaps = gaps.into_iter().peekable();
    let mut at = 0;
    let mut whitespace = true;
    let mut out: Vec<(String, bool)> = Vec::new();
    for (text, style) in line {
        for c in text.chars() {
            if !c.is_whitespace() {
                if let Some(&(offset, count)) = gaps.peek() {
                    if offset == at {
                        if !whitespace {
                            out.push(("　".repeat(count), false));
                        }
                        gaps.next();
                    }
                }
                at += 1;
            }
            if let Some((text, _)) = out.last_mut().filter(|(_, old)| *old == style) {
                text.push(c);
            } else {
                out.push((c.to_string(), style));
            }
            whitespace = c.is_whitespace();
        }
    }
    out
}

/// The comparison table of `rows`, each with whether the original draws no
/// rule between it and the row above: both rows then give up that border.
fn comparison_table(rows: Vec<(Vec<TableCell>, bool)>, width: usize) -> Table {
    use docx_rs::{BorderType, TableCellBorder, TableCellBorderPosition as Side, TableCellBorders};
    let open = rows.iter().map(|(_, open)| *open).collect::<Vec<_>>();
    let rows = rows
        .into_iter()
        .enumerate()
        .map(|(i, (cells, _))| {
            let top = i > 0 && open[i];
            let bottom = open.get(i + 1).copied().unwrap_or(false);
            TableRow::new(
                cells
                    .into_iter()
                    .map(|cell| {
                        let mut borders = TableCellBorders::with_empty();
                        for (side, nil) in [(Side::Top, top), (Side::Bottom, bottom)] {
                            if nil {
                                borders = borders.set(TableCellBorder::new(side).border_type(BorderType::Nil));
                            }
                        }
                        if top || bottom { cell.set_borders(borders) } else { cell }
                    })
                    .collect(),
            )
        })
        .collect();
    Table::new(rows)
        .set_grid(vec![width / 2, width - width / 2])
        .width(width, WidthType::Dxa)
        .layout(TableLayoutType::Fixed)
}

fn comparison_parts<'a>(
    runs: &'a [Inline],
    extra: Option<&'a MediaTable>,
) -> Vec<(&'a [Inline], Option<&'a MediaTable>)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, r) in runs.iter().enumerate() {
        if let Inline::Table { table: t } = r {
            out.push((&runs[start..i], None));
            out.push((&[], Some(t)));
            start = i + 1;
        }
    }
    out.push((&runs[start..], None));
    if let Some(t) = extra {
        out.push((&[], Some(t)));
        out.push((&[], None));
    }
    out
}

pub(crate) enum Item<'a> {
    /// 1 行の字（`(字, 傍線)` の並び）。
    Line(Vec<(String, bool)>),
    Table(&'a MediaTable),
    Image(usize),
}

fn table_scalar_count(t: &MediaTable) -> usize {
    t.rows.iter().flatten().flatten().map(|r| match r {
        Inline::Text { text, .. } => text.chars().filter(|c|!c.is_whitespace()).count(),
        Inline::Table { table } => table_scalar_count(table),
        Inline::Image { .. } => 0,
    }).sum()
}

/// 段落の字を改行で行に分け、本文の中の表を間に挟む。
pub(crate) fn paragraph_items(runs: &[Inline]) -> Vec<Item<'_>> {
    let mut items = Vec::new();
    let mut line: Vec<(String, bool)> = Vec::new();
    let flush = |line: &mut Vec<(String, bool)>, items: &mut Vec<Item>| {
        if line.iter().any(|(t, _)| !t.trim().is_empty()) {
            items.push(Item::Line(std::mem::take(line)));
        }
        line.clear();
    };
    for r in runs {
        if let Inline::Table { table: t } = r {
            flush(&mut line, &mut items);
            items.push(Item::Table(t));
            continue;
        }
        if let Inline::Image { asset } = r {
            flush(&mut line, &mut items);
            items.push(Item::Image(*asset));
            continue;
        }
        let Inline::Text { text, underline } = r else {
            unreachable!()
        };
        let mut parts = text.split('\n');
        if let Some(head) = parts.next() {
            if !head.is_empty() {
                line.push((head.to_string(), *underline));
            }
        }
        for part in parts {
            flush(&mut line, &mut items);
            if !part.is_empty() {
                line.push((part.to_string(), *underline));
            }
        }
    }
    flush(&mut line, &mut items);
    items
}

fn cell_text(text: &str, bold: bool) -> TableCell {
    let mut r = DRun::new().add_text(text);
    if bold {
        r = r.bold();
    }
    TableCell::new().add_paragraph(Paragraph::new().keep_next(true).add_run(r))
}

/// Keep the end of an opening table row with the next row, without declaring
/// its text a semantic/repeating header or making a long row unbreakable.
/// Only the last direct paragraph is linked: preceding paragraphs can still
/// flow normally, including cells that contain nested tables or images.
fn keep_opening_cell_with_next(mut cell: TableCell) -> TableCell {
    if let Some(p) = cell.children.iter_mut().rev().find_map(|child| {
        if let TableCellContent::Paragraph(p) = child { Some(p) } else { None }
    }) {
        p.property.keep_next = Some(true);
    }
    cell
}

fn first_paragraph(table: &mut Table) -> Option<&mut Paragraph> {
    let docx_rs::TableChild::TableRow(row) = table.rows.first_mut()?;
    let docx_rs::TableRowChild::TableCell(cell) = row.cells.first_mut()?;
    match cell.children.first_mut()? {
        TableCellContent::Paragraph(p) => Some(p),
        _ => None,
    }
}

/// Align the paragraphs of `cell` as its original lines stand: all alike
/// (`alignment`), or each as its own line (`paragraphs`, one entry per
/// paragraph with text).
fn align_source_cell(mut cell: TableCell, alignment: Option<crate::layout::Alignment>, paragraphs: Option<&Vec<Option<crate::layout::Alignment>>>) -> TableCell {
    let own = cell
        .children
        .iter_mut()
        .filter_map(|child| if let TableCellContent::Paragraph(p) = child { Some(p) } else { None })
        .collect::<Vec<_>>();
    let each = match (alignment, paragraphs) {
        (Some(alignment), _) => vec![Some(alignment); own.len()],
        (None, Some(paragraphs)) if paragraphs.len() == own.len() => paragraphs.clone(),
        _ => return cell,
    };
    for (p, alignment) in own.into_iter().zip(each) {
        if let Some(alignment) = alignment {
            p.property.alignment = Some(docx_rs::Justification::new(alignment.value()));
        }
    }
    cell
}

/// Set `cell` where its original lines stand across their cell: in the
/// middle, or at the start in a caption row, which is written in the middle
/// otherwise.
fn set_across(cell: TableCell, across: Option<crate::layout::Across>, caption: bool) -> TableCell {
    match across {
        Some(crate::layout::Across::Middle) => cell.vertical_align(VAlignType::Center),
        Some(crate::layout::Across::Start) if caption => cell.vertical_align(VAlignType::Top),
        _ => cell,
    }
}

/// セルの字（行ごとの段落）。字が無くても段落を 1 つ持つ（Word はセルに段落を要する）。
fn cell_runs(
    runs: &[Inline],
    width: usize,
    header: bool,
    prose: bool,
    layout: &Layout<'_>,
    pictures: &Pictures,
    styles: &Styles,
    field: Field,
) -> TableCell {
    cell_runs_in_canvas(runs,width,header,prose,layout,pictures,styles,field,1.)
}
fn cell_runs_in_canvas(runs:&[Inline],width:usize,header:bool,prose:bool,layout:&Layout<'_>,pictures:&Pictures,styles:&Styles,field:Field,scale:f32)->TableCell{
    let items = paragraph_items(runs);
    let (frames, tails) = framed_items(&items, styles, field);
    let (mut cell, any) = cell_items(items, &frames, &tails, None, width, header, prose, layout, pictures, styles, field, scale);
    if !any {
        cell = cell.add_paragraph(Paragraph::new());
    }
    if header {
        cell = cell.vertical_align(VAlignType::Center);
    }
    cell
}

/// A cell holding `items`, the runs `frames` names boxed in their block
/// frames, and whether it holds anything. Inside a frame that stands as far
/// in as its tables (`framed`), tables fill the cell and lines start that
/// much less far in.
fn cell_items(items: Vec<Item<'_>>, frames: &[(std::ops::Range<usize>, u8)], tails: &[(std::ops::Range<usize>, u8)], framed: Option<Inset>, width: usize, header: bool, prose: bool, layout: &Layout<'_>, pictures: &Pictures, styles: &Styles, field: Field, scale: f32) -> (TableCell, bool) {
    let mut cell = TableCell::new();
    let mut any = false;
    // Word needs a paragraph between two tables and at the end of a cell, but
    // not between a nested table and the text that follows it.
    let mut after_table = false;
    // How far in the table before the current line stands.
    let mut inset = Inset::default();
    let mut items = items.into_iter().enumerate().peekable();
    while let Some((i, item)) = items.next() {
        let table = if let Some((span, size)) = frames.iter().find(|(span, _)| span.start == i) {
            let mut inner = vec![item];
            while items.peek().is_some_and(|(j, _)| span.contains(j)) {
                inner.push(items.next().unwrap().1);
            }
            styles.in_frame(|| block_frame(inner, width, *size, header, prose, layout, pictures, styles, field, scale))
        } else {
            match item {
                Item::Line(line) => {
                    after_table = false;
                    let mut p = cell_line(line, width, header, prose, layout, styles, field, scale);
                    if let (Some(frame), Some(indent)) = (framed, p.property.indent.as_mut()) {
                        let hanging = match indent.special_indent {
                            Some(docx_rs::SpecialIndentType::Hanging(v)) => v,
                            _ => 0,
                        };
                        indent.start = indent.start.map(|start| (start - frame.before as i32).max(hanging));
                    }
                    if let Some((span, size)) = tails.iter().find(|(span, _)| span.contains(&i)) {
                        p = frame_tail(p, *size, i + 1 == span.end, inset);
                    }
                    cell = cell.add_paragraph(p);
                    any = true;
                    continue;
                }
                Item::Table(t) if framed.is_some() => table_in_canvas(t, width, layout, pictures, styles, field, scale),
                Item::Table(t) => {
                    let (table, own) = inset_table(t, width, layout, pictures, styles, field, scale);
                    inset = own;
                    table
                }
                Item::Image(asset) => {
                    if let Some(p) = pictures.paragraph(asset, width, 500.) {
                        cell = cell.add_paragraph(p);
                        after_table = false;
                        any = true;
                    }
                    continue;
                }
            }
        };
        if after_table {
            cell = cell.add_paragraph(Paragraph::new());
        }
        cell = cell.add_table(table);
        after_table = true;
        any = true;
    }
    if after_table {
        cell = cell.add_paragraph(Paragraph::new());
    }
    (cell, any)
}

/// How far inside its column a table stands at its start and end, in twips.
#[derive(Clone, Copy, Default)]
struct Inset {
    before: usize,
    after: usize,
}

/// How far inside a column `width` wide the page sets table `t`
/// ([`Layout::insets`]): whole ems, together under half the column.
fn table_inset(t: &MediaTable, width: usize, layout: &Layout<'_>, styles: &Styles, field: Field, scale: f32) -> Option<Inset> {
    let em = (styles.default_font() as f32 * scale * 10.).round() as usize;
    let (before, after) = layout.insets(&plain_table(t), styles.column(field)).filter(|i| (i.0 + i.1) * em < width / 2)?;
    Some(Inset { before: before * em, after: after * em })
}

/// Table `t` in a column `width` wide, and how far in it stands: a table
/// the page sets inside its column starts and ends as many ems in.
fn inset_table(t: &MediaTable, width: usize, layout: &Layout<'_>, pictures: &Pictures, styles: &Styles, field: Field, scale: f32) -> (Table, Inset) {
    match table_inset(t, width, layout, styles, field, scale) {
        Some(inset) => (table_in_canvas(t, width - inset.before - inset.after, layout, pictures, styles, field, scale).indent(inset.before as i32), inset),
        None => (table_in_canvas(t, width, layout, pictures, styles, field, scale), Inset::default()),
    }
}

/// Paragraph `p` with tab stops at `stops` (twips from its text area's
/// start).
fn tab_stops(p: Paragraph, stops: &[(crate::tabs::Stop, usize)]) -> Paragraph {
    stops.iter().fold(p, |p, &(stop, at)| {
        let kind = match stop {
            crate::tabs::Stop::Left => docx_rs::TabValueType::Left,
            crate::tabs::Stop::Right => docx_rs::TabValueType::Right,
            crate::tabs::Stop::Decimal => docx_rs::TabValueType::Decimal,
        };
        p.add_tab(docx_rs::Tab::new().val(kind).pos(at))
    })
}

fn cell_line(line: Vec<(String, bool)>, width: usize, header: bool, prose: bool, layout: &Layout<'_>, styles: &Styles, field: Field, scale: f32) -> Paragraph {
    let line = source_label_spaces(line, layout, prose, field);
    let centred = header || layout.centred(field, styles.position(field));
    let (line, stops) = styles.place_columns(field, line, (!centred).then_some((width, scale)));
    let mut p = tab_stops(Paragraph::new(), &stops);
    let size=styles.paragraph_font(field,&line.iter().map(|r|r.0.as_str()).collect::<String>()).unwrap_or_else(||styles.default_font());p=p.size((size as f32*scale).round().max(1.) as usize);
    if !header {
        let text=line.iter().map(|r|r.0.as_str()).collect::<String>();
        let centred = layout.centred(field, styles.position(field));
        p=styles.indent_paragraph(p,field,&text,(size as f32*scale).round().max(1.) as usize);
        if centred { p = p.align(AlignmentType::Center); }
    }
    if header {
        p = p
            .align(AlignmentType::Center)
            .keep_lines(true)
            .keep_next(true);
    }
    for (text, underline) in line {
        p = styles.add_word_runs(p, field, &text, underline, false, scale);
    }
    p
}

/// The items of a cell that a source block frame encloses, as runs of item
/// indices with the frame's stroke size, and the items that end a frame
/// begun inside the table before them. A frame applies only when it begins
/// and ends at item boundaries, and when it holds more than tables alone: a
/// dashed frame around a table is drawn on the table's own edges. The end of
/// a frame is lines only, right after a table.
type Framed = Vec<(std::ops::Range<usize>, u8)>;
fn framed_items(items: &[Item<'_>], styles: &Styles, field: Field) -> (Framed, Framed) {
    let Some(mut at) = styles.position(field) else {
        return (vec![], vec![]);
    };
    let ranges = items
        .iter()
        .map(|item| {
            let n = match item {
                Item::Line(line) => line
                    .iter()
                    .flat_map(|(s, _)| s.chars())
                    .filter(|c| !c.is_whitespace())
                    .count(),
                Item::Table(t) => table_scalar_count(t),
                Item::Image(_) => 0,
            };
            at += n;
            at - n..at
        })
        .collect::<Vec<_>>();
    let span = |frame: &std::ops::Range<usize>| {
        let first = ranges.iter().position(|r| !r.is_empty() && r.start == frame.start)?;
        let last = ranges.iter().rposition(|r| !r.is_empty() && r.end == frame.end)?;
        (first <= last).then_some(first..last + 1)
    };
    let frames = styles
        .block_frames(field)
        .into_iter()
        .filter_map(|(frame, size)| {
            let span = span(&frame)?;
            items[span.clone()].iter().any(|i| !matches!(i, Item::Table(_))).then_some((span, size))
        })
        .collect();
    let tails = styles
        .frame_tails(field)
        .into_iter()
        .filter_map(|(frame, size)| {
            let span = span(&frame)?;
            (items[span.clone()].iter().all(|i| matches!(i, Item::Line(_)))
                && matches!(items.get(span.start.checked_sub(1)?), Some(Item::Table(_))))
            .then_some((span, size))
        })
        .collect();
    (frames, tails)
}

/// The dashed sides of a frame that runs on from the table before `p`, and
/// its closing side under the `last` paragraph. Word draws a paragraph's
/// borders around its text, so the left one is set as far out as the text
/// stands in from the table's edge (up to the 31 points Word allows), and
/// the right one as far in as the table ends: both on the edges the table's
/// rows are dashed at. `inset` tells how far in the table stands. The page
/// sets the text at least [`FRAME_GAP`] inside the frame, as it sets the
/// frame that far outside a table: text level with the table's edge, or
/// less than that inside it, moves in to it, at both sides.
fn frame_tail(p: Paragraph, size: u8, last: bool, inset: Inset) -> Paragraph {
    use docx_rs::{BorderType, ParagraphBorder, ParagraphBorderPosition as Side, ParagraphBorders, SpecialIndentType};
    let mut p = p;
    let indent = p.property.indent.get_or_insert_with(|| docx_rs::Indent::new(None, None, None, None));
    indent.end = Some(indent.end.unwrap_or(0) + (inset.after + FRAME_GAP) as i32);
    let hanging = match indent.special_indent {
        Some(SpecialIndentType::Hanging(v)) => v,
        _ => 0,
    };
    let lead = indent.start.unwrap_or(0) - hanging - inset.before as i32;
    if (0..FRAME_GAP as i32).contains(&lead) {
        indent.start = Some(indent.start.unwrap_or(0) + FRAME_GAP as i32 - lead);
    }
    let out = (if lead >= 0 { lead.max(FRAME_GAP as i32) } else { 0 } as usize / 20).min(31);
    let dashed = |side| ParagraphBorder::new(side).val(BorderType::Dashed).size(size as usize);
    let mut borders = ParagraphBorders::with_empty().set(dashed(Side::Left).space(out)).set(dashed(Side::Right).space(FRAME_GAP / 20));
    if last {
        borders = borders.set(dashed(Side::Bottom));
    }
    p.property = p.property.set_borders(borders);
    p
}

/// How far outside the table it holds the page draws a dashed frame, in
/// twips (two points).
const FRAME_GAP: usize = 40;

/// A one-cell table with dashed sides around `items`: Word splits it at a
/// page break as the source frame continues on the next page. A frame that
/// opens with a table the page sets inside its column stands that far in
/// itself, [`FRAME_GAP`] outside the table.
fn block_frame(items: Vec<Item<'_>>, width: usize, size: u8, header: bool, prose: bool, layout: &Layout<'_>, pictures: &Pictures, styles: &Styles, field: Field, scale: f32) -> Table {
    let inset = match items.first() {
        Some(Item::Table(t)) => table_inset(t, width, layout, styles, field, scale).filter(|i| i.before >= FRAME_GAP),
        _ => None,
    };
    let (outer, inner) = match inset {
        Some(i) => (width - i.before - i.after + 2 * FRAME_GAP, width - i.before - i.after),
        None => (width, width.saturating_sub(SHINKYU_CELL_MARGINS)),
    };
    let (cell, _) = cell_items(items, &[], &[], inset, inner, header, prose, layout, pictures, styles, field, scale);
    let dashed = |side| {
        docx_rs::TableCellBorder::new(side)
            .border_type(docx_rs::BorderType::Dashed)
            .size(size as usize)
    };
    use docx_rs::TableCellBorderPosition as Side;
    let cell = cell.width(outer, WidthType::Dxa).set_borders(
        docx_rs::TableCellBorders::with_empty()
            .set(dashed(Side::Top))
            .set(dashed(Side::Left))
            .set(dashed(Side::Bottom))
            .set(dashed(Side::Right)),
    );
    let table = Table::new(vec![TableRow::new(vec![cell])])
        .set_grid(vec![outer])
        .width(outer, WidthType::Dxa)
        .layout(TableLayoutType::Fixed);
    match inset {
        Some(i) => table.indent((i.before - FRAME_GAP) as i32).margins(TableCellMargins::new().margin(0, FRAME_GAP, 0, FRAME_GAP)),
        None => table,
    }
}

/// 罫線の表（結合セル付き）を DOCX の表にする。
pub(crate) fn plain_table(t: &MediaTable) -> NestedTable {
    NestedTable {
        merges: t.merges.clone(),
        seams: t.seams.clone(),
        rows: t
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        cell.iter()
                            .filter_map(|r| match r {
                                Inline::Text { text, underline } => Some(Run {
                                    text: text.clone(),
                                    underline: *underline,
                                    table: None,
                                }),
                                Inline::Table { table } => Some(Run {
                                    text: String::new(),
                                    underline: false,
                                    table: Some(plain_table(table)),
                                }),
                                Inline::Image { .. } => None,
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect(),
    }
}

fn contains_images(t: &MediaTable) -> bool {
    t.rows.iter().flatten().flatten().any(|r| match r {
        Inline::Image { .. } => true,
        Inline::Table { table } => contains_images(table),
        _ => false,
    })
}

fn physical_image_table(t: &MediaTable) -> (MediaTable, Vec<((usize, usize), (usize, usize))>) {
    let rows = t.rows.len();
    let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = MediaTable {
        rows: vec![vec![vec![]; rows]; cols],
        merges: Vec::new(),
        seams: Vec::new(),
    };
    let mut map = Vec::new();
    for (r, row) in t.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let merge = t.merges.iter().find(|m| {
                m.row <= r && r < m.row + m.rowspan && m.col <= c && c < m.col + m.colspan
            });
            if merge.is_some_and(|m| m.row != r || m.col != c) {
                continue;
            }
            let (rs, cs) = merge.map_or((1, 1), |m| (m.rowspan, m.colspan));
            let (nr, nc) = (c, rows - r - rs);
            out.rows[nr][nc] = cell.clone();
            map.push(((r, c), (nr, nc)));
            if rs > 1 || cs > 1 {
                out.merges.push(CellMerge {
                    row: nr,
                    col: nc,
                    rowspan: cs,
                    colspan: rs,
                });
            }
        }
    }
    (out, map)
}

fn table(
    t: &MediaTable,
    width: usize,
    layout: &Layout<'_>,
    pictures: &Pictures,
    styles: &Styles,
    field: Field,
) -> Table {
    table_in_canvas(t,width,layout,pictures,styles,field,1.)
}
fn table_in_canvas(t:&MediaTable,width:usize,layout:&Layout<'_>,pictures:&Pictures,styles:&Styles,field:Field,canvas_scale:f32)->Table{
    let plain = plain_table(t);
    let plan = contains_images(t)
        .then(|| layout.physical_image_table(&plain, width, 596.))
        .flatten();
    let borders = styles.table_borders(&plain, field, plan.is_some());
    let alignments=if !contains_images(t) {layout.alignments(&plain)} else {Default::default()};
    let paragraph_alignments = if !contains_images(t) { layout.paragraph_alignments(&plain) } else { Default::default() };
    let across = if !contains_images(t) { layout.across(&plain) } else { Default::default() };
    let font_scale=plan.as_ref().map_or(canvas_scale,|p|p.scale);
    let physical = plan.as_ref().map(|_| physical_image_table(t));
    if let Some((physical, map)) = &physical {
        styles.remap_table(field, t, physical, map);
    }
    let t = physical.as_ref().map_or(t, |(physical, _)| physical);
    let plain = plain_table(t);
    let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
    let borders = borders.clear_neighbours(&t.merges, t.rows.len(), cols);
    let grid = plan
        .as_ref()
        .map_or_else(|| layout.columns(&plain, width), |p| p.widths.clone());
    let heading_rows = header_rows(&plain);
    // 各マスが、どの結合の左上・横の続き・縦の続きか。
    let owner = |merges: &[CellMerge], r: usize, c: usize| -> Option<CellMerge> {
        merges
            .iter()
            .find(|m| r >= m.row && r < m.row + m.rowspan && c >= m.col && c < m.col + m.colspan)
            .copied()
    };
    let cell_width = |c: usize, span: usize| -> usize { grid[c..(c + span).min(cols)].iter().sum() };
    // Each cell's content, built in source order: the styles follow the
    // field's scalars in that order.
    let mut contents = std::collections::BTreeMap::new();
    for (r, row) in t.rows.iter().enumerate() {
        let mut c = 0;
        while c < cols {
            let span = match owner(&t.merges, r, c) {
                Some(m) if m.col == c && m.row != r => m.colspan.max(1),
                Some(m) if m.col != c => 1,
                m => {
                    let span = m.map_or(1, |m| m.colspan.max(1));
                    let runs: &[Inline] = row.get(c).map(Vec::as_slice).unwrap_or(&[]);
                    contents.insert(
                        (r, c),
                        cell_runs_in_canvas(
                            runs,
                            cell_width(c, span).saturating_sub(110),
                            r < heading_rows,
                            false,
                            layout,
                            pictures,
                            styles,
                            field,
                            font_scale,
                        ),
                    );
                    span
                }
            };
            c += span;
        }
    }
    // Rows continued over a page break with every column open take the
    // rest of their cells' text from the seam rows after them.
    let fold = crate::table_seams::Fold::new(t, heading_rows, &borders);
    let runs_at = |r: usize, c: usize| -> &[Inline] { t.rows[r].get(c).map(Vec::as_slice).unwrap_or(&[]) };
    let blank = |runs: &[Inline]| runs.iter().all(|i| matches!(i, Inline::Text { text, .. } if text.trim().is_empty()));
    let mut rows = Vec::with_capacity(fold.rows.len());
    for (fr, sources) in fold.rows.iter().enumerate() {
        let r = sources[0];
        let last = *sources.last().unwrap_or(&r);
        let mut content = |c: usize| -> TableCell {
            let mut cell = contents.remove(&(r, c)).unwrap_or_default();
            let mut at = r;
            for &s in &sources[1..] {
                let Some(next) = contents.remove(&(s, c)) else { continue };
                if blank(runs_at(s, c)) {
                    continue;
                }
                if blank(runs_at(at, c)) {
                    cell = next;
                } else {
                    crate::table_seams::append(&mut cell, runs_at(at, c), next, runs_at(s, c));
                }
                at = s;
            }
            cell
        };
        let mut cells = Vec::new();
        let mut c = 0;
        while c < cols {
            let runs: &[Inline] = runs_at(r, c);
            // Borders and alignments name cells by their source rows.
            let first = owner(&t.merges, r, c).unwrap_or(CellMerge { row: r, col: c, rowspan: 1, colspan: 1 });
            let end = owner(&t.merges, last, c).unwrap_or(CellMerge { row: last, col: c, rowspan: 1, colspan: 1 });
            let (top, bottom) = (r == first.row, last + 1 == end.row + end.rowspan);
            match owner(&fold.merges, fr, c) {
                Some(m) if m.col == c => {
                    let mut cell = if m.row == fr {
                        content(c)
                    } else {
                        TableCell::new().add_paragraph(Paragraph::new().keep_next(r < heading_rows))
                    };
                    cell = cell.width(cell_width(c, m.colspan), WidthType::Dxa);
                    if m.colspan > 1 {
                        cell = cell.grid_span(m.colspan);
                    }
                    if m.rowspan > 1 {
                        cell = cell.vertical_merge(if m.row == fr {
                            VMergeType::Restart
                        } else {
                            VMergeType::Continue
                        });
                    }
                    if plan.is_some() {
                        cell = physical_cell(cell, runs);
                    }
                    cell = borders.apply(cell, first.row, first.col, top, bottom);
                    if m.row == fr {cell = align_source_cell(cell,alignments.get(&(first.row,first.col)).copied(),paragraph_alignments.get(&(first.row,first.col)).filter(|_| sources.len() == 1));}
                    if m.row == fr && sources.len() == 1 { cell = set_across(cell, across.get(&(first.row, first.col)).copied(), r < heading_rows); }
                    if r == 0 && t.rows.len() > 1 && plan.is_none() {
                        cell = keep_opening_cell_with_next(cell);
                    }
                    cells.push(cell);
                    c += m.colspan.max(1);
                }
                // 横の結合の続きのマス（左上のマスの gridSpan が覆う）。
                Some(_) => c += 1,
                None => {
                    let mut cell = content(c).width(grid[c], WidthType::Dxa);
                    if plan.is_some() {
                        cell = physical_cell(cell, runs);
                    }
                    cell = borders.apply(cell, first.row, first.col, top, bottom);
                    cell = align_source_cell(cell,alignments.get(&(first.row,first.col)).copied(),paragraph_alignments.get(&(first.row,first.col)).filter(|_| sources.len() == 1));
                    if sources.len() == 1 { cell = set_across(cell, across.get(&(first.row, first.col)).copied(), r < heading_rows); }
                    if r == 0 && t.rows.len() > 1 && plan.is_none() {
                        cell = keep_opening_cell_with_next(cell);
                    }
                    cells.push(cell);
                    c += 1;
                }
            }
        }
        let mut row = TableRow::new(cells);
        if let Some(p) = &plan {
            row = row
                .row_height(p.heights[r])
                .height_rule(HeightRule::AtLeast);
        }
        rows.push(if r < heading_rows {
            row.cant_split()
        } else {
            row
        });
    }
    let padding = if plan.is_none() { layout.margin(&plain, width, &grid) } else { layout.padding(&plain, width) };
    let out=Table::new(rows)
        .set_grid(grid)
        .width(
            plan.as_ref().map_or(width, |p| p.widths.iter().sum()),
            WidthType::Dxa,
        )
        .layout(TableLayoutType::Fixed);
    if let Some(padding)=padding {out.margins(TableCellMargins::new().margin(0,padding,0,padding))}else{out}
}

fn physical_cell(mut cell: TableCell, runs: &[Inline]) -> TableCell {
    if !runs
        .iter()
        .any(|r| matches!(r, Inline::Image { .. } | Inline::Table { .. }))
    {
        cell = cell
            .text_direction(TextDirectionType::TbRl)
            .vertical_align(VAlignType::Center);
        // Font/ruby scaling already occurred before annotation XML is bound.
    }
    cell
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanpo_parser::model::Run;

    #[test]
    fn closing_signers_after_an_embedded_table_have_independent_paragraphs() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraphs = doc.split("</w:p>").map(|p| {
            p.split("<w:t xml:space=\"preserve\">").skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s,_)|s)).collect::<String>()
        }).filter(|s|!s.is_empty()).collect::<Vec<_>>();
        let compact = |s:&str|s.chars().filter(|c|!c.is_whitespace()).collect::<String>();
        let n = paragraphs.len();
        assert_eq!(compact(&paragraphs[n-2]), "内閣総理大臣高市早苗");
        assert_eq!(compact(&paragraphs[n-1]), "総務大臣林芳正");
        assert_eq!(paragraphs[n-2], "内閣総理大臣　高市　早苗");
        // case-12 p1: 「林」 and 「芳正」 are printed two characters apart,
        // so the two names end level with 「高市　早苗」.
        assert_eq!(paragraphs[n-1], "総務大臣　林　　芳正");
        assert!(paragraphs[n-3].ends_with("から施行する。"));
    }

    #[test]
    fn short_native_comparison_items_remain_independent_word_paragraphs() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraphs = doc.split("</w:p>").map(|p| {
            p.split("<w:t xml:space=\"preserve\">").skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        }).collect::<Vec<_>>();
        for item in ["（略）", "アナキンラ製剤", "セトメラノチド酢酸塩製剤", "ベピロビルセンナトリウム製剤"] {
            assert!(paragraphs.iter().any(|p| p == item), "independent native item: {item}");
        }
        assert_eq!(paragraphs.iter().filter(|p| *p == "アナキンラ製剤").count(), 2);
        assert!(paragraphs.iter().any(|p| p.contains("及び注入器用注射針加算")), "a full original column still wraps within the title");
        for item in ["セトメラノチド酢酸塩製剤", "ベピロビルセンナトリウム製剤"] {
            let paragraph = doc.split("</w:p>").find(|p| p.contains(item)).unwrap();
            assert!(paragraph.contains("<w:u "), "native underline preserved");
        }
    }

    /// No.15 p.182: the 新旧 tables of 第一条 and 第二条 draw only their
    /// frame, the label column and the divider; no rule parts the 条 or the
    /// rows of one 条. Word keeps the rule under the labels and drops the
    /// rest: both rows at each boundary give up that border.
    #[test]
    fn comparison_rows_get_no_rule_where_the_page_draws_none() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let tables = doc
            .split("<w:tbl>")
            .skip(1)
            // The caption keeps the page's letter blanks (「改　正　後」).
            .filter(|t| t.replace('\u{3000}', "").contains(">改正後<"))
            .take(2)
            .collect::<Vec<_>>();
        let mut parted = 0;
        for t in tables {
            let rows = t.split("<w:tr>").skip(1).collect::<Vec<_>>();
            let nil = |row: &str, side: &str| {
                let cells = row.split("<w:tc>").skip(1).collect::<Vec<_>>();
                cells.len() == 2
                    && cells.iter().all(|c| {
                        c.split("</w:tcPr>").next().unwrap().contains(&format!("<w:{side} w:val=\"nil\""))
                    })
            };
            assert!(!nil(rows[0], "bottom") && !nil(rows[1], "top"), "the rule under the labels stays");
            for pair in rows[1..].windows(2) {
                assert!(nil(pair[0], "bottom") && nil(pair[1], "top"), "no rule between rows");
                parted += 1;
            }
            assert!(!nil(rows[rows.len() - 1], "bottom"), "the frame closes the table");
        }
        // 第一条 is one row; 第二条 runs on to p.183 in 13.
        assert_eq!(parted, 12);
    }

    /// A line whose Words do not make one exact flow still has a place
    /// across the table: No.3 p.2 spaces 「附　則」 letter by letter, No.2
    /// p.3 ends 「…以下この節及び次節において同じ。）が行う。」 with a half-width
    /// bracket overlapping the Word before it. The page draws no rule after
    /// either line, so Word draws none; the rule under the labels stays.
    #[test]
    fn comparison_rows_after_a_spaced_or_overlapping_line_get_no_rule_where_the_page_draws_none() {
        let rows = |pdf: &[u8]| {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let table = doc
                .split("<w:tbl>")
                .skip(1)
                .find(|t| t.replace('\u{3000}', "").contains(">改正後<"))
                .expect("a comparison table")
                .to_owned();
            table.split("<w:tr>").skip(1).map(str::to_owned).collect::<Vec<_>>()
        };
        let nil = |row: &str, side: &str| {
            let cells = row.split("<w:tc>").skip(1).collect::<Vec<_>>();
            cells.len() == 2
                && cells.iter().all(|c| c.split("</w:tcPr>").next().unwrap().contains(&format!("<w:{side} w:val=\"nil\"")))
        };
        let text = |row: &str| {
            row.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        };
        let rows3 = rows(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"));
        assert_eq!(text(&rows3[1]), "附\u{3000}則附\u{3000}則");
        assert!(!nil(&rows3[0], "bottom") && !nil(&rows3[1], "top"), "the rule under the labels stays");
        assert!(nil(&rows3[1], "bottom") && nil(&rows3[2], "top"), "no rule after 附　則");
        let rows2 = rows(include_bytes!("../../kanpo-parser/tests/data/workbook/case-02.pdf"));
        let i = rows2.iter().position(|r| text(r).contains("以下この節及び次節において同じ。）が行う。")).unwrap();
        assert!(text(&rows2[i + 1]).starts_with("２\u{3000}［略］"));
        assert!(nil(&rows2[i], "bottom") && nil(&rows2[i + 1], "top"), "no rule after 第二十条 第一項");
    }

    /// No.15 p.31→32: 第二条 of the new 省令 holds a table nested in the
    /// 改正後 column, and the 改正前 column sets only 「（新設）」 before the
    /// page ends. The nested table's rules lie inside the 改正後 column; the
    /// page draws no rule across both columns before 第三条, so Word draws
    /// none.
    #[test]
    fn a_table_nested_in_one_field_draws_no_rule_between_comparison_rows() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        // Pieces of the document between row starts: a row holding a nested
        // table is cut by the nested rows.
        let rows = doc.split("<w:tr>").collect::<Vec<_>>();
        let i = rows.iter().position(|r| r.contains(">（中期計画の認可の申請）</w:t>")).expect("the row of 第三条");
        for cell in rows[i].split("</w:tr>").next().unwrap().split("<w:tc>").skip(1) {
            assert!(cell.split("</w:tcPr>").next().unwrap().contains(r#"<w:top w:val="nil""#), "no rule above 第三条: {cell}");
        }
        // 第二条's row is cut by its nested table's rows: its 改正後 cell
        // opens before them, its 改正前 cell 「（新設）」 follows them.
        let tc_pr = |cell: &str| cell.split("</w:tcPr>").next().unwrap().to_owned();
        let open = rows[..i].iter().rev().find(|r| r.contains("（個人の権利利益を害するおそれが大きい事態）")).unwrap();
        let after = tc_pr(open.split("<w:tc>").nth(1).unwrap());
        let before = tc_pr(rows[i - 1].rsplit("</w:tbl>").next().unwrap().split("<w:tc>").nth(1).unwrap());
        for cell in [after, before] {
            assert!(cell.contains(r#"<w:bottom w:val="nil""#), "no rule under 第二条: {cell}");
        }
    }

    #[test]
    fn a_dashed_frame_drawn_in_pieces_across_pages_keeps_its_outer_side() {
        // No.4 第３: the frame around 固定電話番号 and its 構成 runs down five
        // pages. On one page it is two paths cut by rectangular clips, on
        // another two paths meeting at a row rule. Every fragment of the
        // merged cell still has the frame's left side.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let cells = doc
            .split("<w:tc>")
            .filter(|c| c.contains(">固定電話番号<") && !c.contains("<w:tbl>"))
            .collect::<Vec<_>>();
        assert_eq!(cells.len(), 2, "one framed cell per 変更後/変更前 side");
        for cell in cells {
            let borders = cell.split("</w:tcBorders>").next().unwrap();
            for side in ["left", "top"] {
                assert!(
                    borders.contains(&format!("<w:{side} w:val=\"dashed\"")),
                    "{side} side of the frame: {borders}"
                );
            }
        }
    }

    /// No.4 p.14 prints 「変　更　後」「変　更　前」 letter-spaced and centred
    /// over the two fields. The 変更前 field opens with short 「［同左］」
    /// items; its column still ends where its wrapped lines end, so both
    /// captions keep the page's blanks and centring.
    #[test]
    fn letter_spaced_change_captions_are_centred_with_their_blanks() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        for caption in ["変　　　　更　　　　後", "変　　　　更　　　　前"] {
            let cell = doc
                .split("<w:tc>")
                .find(|c| c.contains(&format!(">{caption}<")))
                .unwrap_or_else(|| panic!("caption cell {caption}"));
            assert!(cell.contains("<w:jc w:val=\"center\""), "centred {caption}: {cell}");
        }
    }

    /// No.4 第３ 変更後: the frame around 固定電話番号 widens at the foot of
    /// the ワイヤレス固定電話 row (p.18) to take in the last two columns. That
    /// row's third column has the frame's dashed left side and, with the
    /// fourth, its dashed step at the bottom. Below the step the frame is open
    /// and the column rule is solid again.
    #[test]
    fn a_frame_that_widens_at_a_row_dashes_that_row_s_edges() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let borders = |needle: &str| {
            doc.split("<w:tc>")
                .filter(|c| c.contains(needle) && !c.contains("<w:tbl>"))
                .map(|c| c.split("</w:tcBorders>").next().unwrap_or("").to_string())
                .collect::<Vec<_>>()
        };
        let has = |b: &str, side: &str, val: &str| b.contains(&format!("<w:{side} w:val=\"{val}\""));
        let wireless = borders("ワイヤレス固定電話及び当該役務");
        assert_eq!(wireless.len(), 2, "one cell per 変更後/変更前 side");
        assert!(has(&wireless[0], "left", "dashed") && has(&wireless[0], "bottom", "dashed"), "{}", wireless[0]);
        let mobile = borders("モバイル網固定電話及び当該役務");
        assert_eq!(mobile.len(), 1);
        assert!(has(&mobile[0], "top", "dashed") && has(&mobile[0], "left", "single"), "{}", mobile[0]);
    }

    /// No.9 p.9: the table continued from p.8 starts with a rule across all its
    /// columns; a dashed frame runs over all but the first. The merged ［略］
    /// cell above gives up its rule for the frame's side, so the first
    /// column's cell draws the rule itself.
    #[test]
    fn a_rule_beside_a_dashed_side_survives_the_neighbour_giving_it_up() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let cells = doc
            .split("<w:tc>")
            .filter(|c| c.contains("二十　シングルキャリア") && !c.contains("<w:tbl>"))
            .map(|c| c.split("</w:tcBorders>").next().unwrap_or(""))
            .collect::<Vec<_>>();
        assert_eq!(cells.len(), 2, "one cell per 改正後/改正前 side");
        for b in cells {
            assert!(b.contains("<w:top w:val=\"single\""), "{b}");
        }
    }

    /// No.17 p9: the 連結損益及び包括利益計算書 opens like the 連結包括利益計算書
    /// on p7, cut short there. Each page holds one such table, so the table
    /// is measured on its own page and set one character in at both ends,
    /// as the page sets it and every other table of the document.
    #[test]
    fn a_table_opening_like_one_on_another_page_is_measured_on_its_own() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let tables = doc.split("<w:tbl>").skip(1).collect::<Vec<_>>();
        assert_eq!(tables.len(), 15);
        for t in tables {
            assert!(t.contains("<w:tblW w:w=\"13116\"") && t.contains("<w:tblInd w:w=\"160\""), "{}", &t[..400.min(t.len())]);
        }
    }

    /// No.9 p1: the 送信設備 tables set their header 「上限（パーセント）」 on
    /// the coarser grid of p1 and their body on the finer grid of p2. The
    /// header's printed lines count too: 「上限（パー」 is five characters,
    /// so the column holds five characters to the line and the header takes
    /// two lines, as printed, where it took three.
    #[test]
    fn a_header_set_on_the_next_page_s_grid_keeps_its_printed_lines() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let headed = doc.split("<w:tbl>").skip(1).filter(|t| t.contains("上限（パーセント）")).collect::<Vec<_>>();
        assert_eq!(headed.len(), 2);
        for t in headed {
            let grid = t.split("<w:gridCol w:w=\"").skip(1).map(|g| g.split('"').next().unwrap().parse::<usize>().unwrap()).collect::<Vec<_>>();
            let margin = t.split("<w:tblCellMar>").nth(1).and_then(|m| m.split("<w:left w:w=\"").nth(1)).map(|m| m.split('"').next().unwrap().parse::<usize>().unwrap()).unwrap();
            // The two last columns hold 「上限（パー」 and 「下限（パー」.
            for w in &grid[grid.len() - 2..] {
                assert!(w - 2 * margin >= 5 * 160, "{grid:?} {margin}");
            }
        }
    }

    /// No.11 item 4: the 注 after the table, inside the frame that starts in
    /// the table, stands two points inside the frame (the page sets it level
    /// with the table, the frame two points outside), not on its dashes.
    #[test]
    fn text_after_a_framed_table_stands_inside_the_frame() {
        let p = Paragraph::new().indent(Some(480), Some(docx_rs::SpecialIndentType::Hanging(160)), None, None);
        let p = frame_tail(p, 2, false, Inset { before: 320, after: 160 });
        let indent = p.property.indent.clone().unwrap();
        assert_eq!((indent.start, indent.end), (Some(520), Some(200)));
        let mut out = std::io::Cursor::new(Vec::new());
        Docx::new().add_paragraph(p).build().pack(&mut out).unwrap();
        let doc = xml(&out.into_inner());
        assert!(doc.contains("<w:left w:val=\"dashed\" w:space=\"2\""), "{doc}");
        assert!(doc.contains("<w:right w:val=\"dashed\" w:space=\"2\""), "{doc}");
        // Text further in keeps its place and its distance to the frame.
        let p = frame_tail(Paragraph::new().indent(Some(800), None, None, None), 2, true, Inset { before: 320, after: 0 });
        assert_eq!(p.property.indent.clone().unwrap().start, Some(800));
    }

    /// No.11 table 4: a dashed frame starts in the middle of the table, at the
    /// row 三〇MHz以上…, in both 新旧 fields and runs over the page breaks to
    /// the table's end, then on around the note after it. The table stays one
    /// table; the framed rows get dashed outer sides, the first framed row a
    /// dashed top, and the rows before the frame none. The last row has no
    /// dashed bottom: the frame closes after the note, not on that row.
    #[test]
    fn a_dashed_frame_from_the_middle_of_a_table_dashes_the_framed_rows() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let text = |s: &str| {
            s.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        };
        // Rows of nested tables: (text of the first cell, dashed sides of
        // the first cell, dashed sides of the last cell).
        let rows = doc
            .split("<w:tr>")
            .skip(1)
            .filter_map(|r| r.split("</w:tr>").next())
            .filter(|r| !r.contains("<w:tbl>"))
            .map(|r| {
                let cells = r.split("<w:tc>").skip(1).collect::<Vec<_>>();
                let dashed = |c: &str| {
                    let borders = c.split("</w:tcBorders>").next().unwrap_or("");
                    ["top", "left", "bottom", "right"]
                        .into_iter()
                        .filter(|s| borders.contains(&format!("<w:{s} w:val=\"dashed\"")))
                        .collect::<Vec<_>>()
                };
                (text(cells[0]), dashed(cells[0]), dashed(cells[cells.len() - 1]))
            })
            .collect::<Vec<_>>();
        let find = |start: &str| rows.iter().filter(|r| r.0.starts_with(start)).collect::<Vec<_>>();
        for (start, first, last) in [
            ("九kHz以上一五〇kHz未満", vec![], vec![]),
            ("一五〇kHz以上三〇MHz未満", vec!["bottom"], vec!["bottom"]),
            ("三〇MHz以上一、〇〇〇MHz未満", vec!["top", "left"], vec!["top", "right"]),
            ("八六〇MHz以上八九〇MHz以下", vec!["left"], vec!["right"]),
        ] {
            let found = find(start);
            assert_eq!(found.len(), 2, "{start}: one row per 新旧 field");
            for r in found {
                assert_eq!((&r.1, &r.2), (&first, &last), "{start}");
            }
        }
        // The last framed rows of 改正後 (four pages on) and 改正前.
        for start in ["四、五〇〇MHz以上四、九〇〇MHz以下", "二、一一〇MHz以上二、一七〇MHz以下"] {
            let found = find(start);
            assert_eq!(found.len(), 1, "{start}");
            assert_eq!((&found[0].1, &found[0].2), (&vec!["left"], &vec!["right"]), "{start}");
        }
    }

    /// No.11, last page of the last 新旧 row: a dashed frame encloses the end
    /// of the frequency table and the note below it. The table's last row
    /// continues the table of the earlier pages, and the note is prose after
    /// it, not a cell of a table the frame's sides would rule.
    #[test]
    fn a_dashed_frame_around_a_table_and_its_note_rules_neither() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let last = doc.find("四、五〇〇").unwrap();
        let previous = doc[..last].rfind("四、一〇〇").unwrap();
        assert!(!doc[previous..last].contains("<w:tbl>"));
        let note = last + doc[last..].find("注　七一〇").unwrap();
        assert_eq!(doc[last..note].matches("</w:tbl>").count(), 1);
        assert!(!doc[last..note].contains("<w:tbl>"));
    }

    /// No.17 p.5, p.10 and p.12–13: row labels printed one character in
    /// (新株の発行, 準備金繰入, 国庫納付金, 当期純利益) or two (コールローン利息,
    /// 貸倒引当金戻入益 …) stand as far from both edges of their cell,
    /// because the column is two characters wider than they are. They
    /// continue their column's outline, so every occurrence keeps the
    /// indent of the labels beside it and none is centred.
    #[test]
    fn labels_as_far_from_both_cell_edges_keep_their_column_s_indent() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        // (label, cells with the label alone, how many of them are indented,
        // by how much): 当期純利益 is also a row of other statements, set
        // at the edge of its column there.
        for (label, cells, indented, left) in [
            ("新株の発行", 2, 2, 160),
            ("準備金繰入", 1, 1, 160),
            ("国庫納付金", 2, 2, 160),
            ("当期純利益", 5, 1, 160),
            ("コールローン利息", 4, 4, 320),
            ("その他の受入利息", 4, 4, 320),
            ("貸倒引当金戻入益", 4, 4, 320),
            ("その他の経常収益", 4, 4, 320),
            ("コールマネー利息", 4, 4, 320),
            ("その他の支払利息", 4, 4, 320),
            ("貸倒引当金繰入額", 4, 4, 320),
            ("その他の経常費用", 4, 4, 320),
        ] {
            let found = doc
                .match_indices(&format!(">{label}<"))
                .map(|(at, _)| &doc[doc[..at].rfind("<w:p ").unwrap()..at])
                .collect::<Vec<_>>();
            assert_eq!(found.len(), cells, "{label}");
            let at_indent = found
                .iter()
                .filter(|p| p.contains(&format!("<w:ind w:left=\"{left}\" w:right=\"0\" />")) && !p.contains("<w:jc "))
                .count();
            assert_eq!(at_indent, indented, "{label}: {found:?}");
        }
    }

    /// No.17 p.6 and p.12 balance sheets: 「負債の部合計」 and
    /// 「純資産の部合計」 are printed centred under accounts the parser packs
    /// into one cell with them, and 「（純資産の部）」 centred at the head of
    /// the part of the table continued in the next column. Each total is
    /// centred as its own paragraph; the accounts of its cell stay at the
    /// left.
    #[test]
    fn a_total_centred_under_the_accounts_of_its_cell_is_centred_alone() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let alignments = |label: &str| {
            doc.match_indices(&format!(">{label}<"))
                .map(|(at, _)| {
                    let p = &doc[doc[..at].rfind("<w:p ").unwrap()..at];
                    p.split_once("<w:jc w:val=\"").and_then(|(_, v)| v.split('"').next()).unwrap_or("")
                })
                .collect::<Vec<_>>()
        };
        // p.3, p.6 and p.12, in that order.
        assert_eq!(alignments("負債の部合計"), ["center"; 3]);
        assert_eq!(alignments("純資産の部合計"), ["center"; 3]);
        assert_eq!(alignments("（純資産の部）"), ["center"; 3]);
        // The accounts packed with the totals on p.12.
        for account in ["繰延税金負債", "支払承諾"] {
            assert!(alignments(account).iter().all(|a| *a == "left"), "{account}: {:?}", alignments(account));
        }
    }

    /// 20261002g002180015: the header of a table without rules, read as one
    /// line 「政党の名称　異動事項　新　旧　異動年月日」 above its rows, spans
    /// its cell as far from both edges. Its Words stand apart in columns, so
    /// the line is not a centred line and stays as it was.
    #[test]
    fn columns_read_as_one_line_of_a_cell_are_not_a_centred_line() {
        let pdf = include_bytes!("../../kanpo-parser/tests/archive/pages/20261002g00218/20261002g002180015.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let found = doc
            .match_indices(">政党の名称　異動事項　新　旧　異動年月日<")
            .map(|(at, _)| &doc[doc[..at].rfind("<w:p ").unwrap()..at])
            .collect::<Vec<_>>();
        assert_eq!(found.len(), 4);
        assert!(found.iter().all(|p| !p.contains("<w:jc ")), "{found:?}");
    }

    /// No.11 p.6 (改正前) and p.9 (改正後): the frame that starts at the row
    /// 三〇MHz以上… runs past the end of the table, around the note printed
    /// after it, and closes there. The note carries the rest of the frame:
    /// dashed sides and a dashed foot, and no rule between it and the table.
    /// The paragraph after the frame has none.
    #[test]
    fn a_dashed_frame_from_a_table_closes_under_the_note_after_it() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraph = |needle: &str| {
            let at = doc.find(needle).unwrap_or_else(|| panic!("{needle}"));
            &doc[doc[..at].rfind("<w:p ").unwrap()..at]
        };
        for note in [">注　七一〇<", ">注　九<"] {
            let p = paragraph(note);
            let sides = ["top", "left", "bottom", "right"]
                .into_iter()
                .filter(|s| p.contains(&format!("<w:{s} w:val=\"dashed\"")))
                .collect::<Vec<_>>();
            assert_eq!(sides, ["left", "bottom", "right"], "{note}: {p}");
            assert!(!p.contains("<w:top "), "{note}: {p}");
        }
        assert_eq!(doc.matches("<w:pBdr>").count(), 2);
    }

    /// No.11: dashed frames around a table and its notes inside 新旧 cells,
    /// the heading above them left out; one frame runs over two source pages
    /// and one over three. Each is a dashed box around exactly that content,
    /// and the frame's sides no longer dash the edges of the table inside.
    #[test]
    fn a_dashed_frame_around_a_block_of_a_cell_is_a_dashed_box() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let sides = ["top", "left", "bottom", "right"]
            .map(|side| format!("<w:{side} w:val=\"dashed\" w:sz=\"2\" w:space=\"0\" w:color=\"000000\" />"))
            .concat();
        let own = format!("<w:tcBorders>{sides}</w:tcBorders>");
        let boxes = doc
            .match_indices(&own)
            .map(|(at, _)| {
                // The content of the box's cell, to its own closing tag.
                let rest = &doc[at + own.len()..];
                let mut depth = 1;
                let mut end = 0;
                let tags = rest
                    .match_indices("<w:tc>")
                    .map(|(i, _)| (i, 1))
                    .chain(rest.match_indices("</w:tc>").map(|(i, _)| (i, -1)))
                    .collect::<std::collections::BTreeMap<_, _>>();
                for (i, d) in tags {
                    depth += d;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                &rest[..end]
            })
            .collect::<Vec<_>>();
        let text = |xml: &str| {
            xml.split("<w:t")
                .skip(1)
                .filter_map(|t| t.split_once('>'))
                .filter(|(attrs, _)| attrs.is_empty() || attrs.starts_with(' '))
                .filter_map(|(_, rest)| rest.split_once("</w:t>").map(|(t, _)| t))
                .collect::<String>()
        };
        let got = boxes
            .iter()
            .map(|b| {
                let t = text(b).replace('　', "");
                (t.chars().take(6).collect::<String>(), t.ends_with("差の周波数とする。"), b.matches("w:val=\"dashed\"").count())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            got,
            [
                ("一チャネル間隔".chars().take(6).collect(), true, 0),
                ("離調周波数（".into(), true, 0),
                ("一チャネル間隔".chars().take(6).collect(), true, 0),
                ("離調周波数（".into(), true, 0),
                ("チャネル間隔".into(), true, 0),
                ("離調周波数（".into(), true, 0),
            ]
        );
    }

    /// An empty paragraph beside a nested table is a blank line in Word. The
    /// cell needs one only between two tables or at its end.
    #[test]
    fn nested_tables_have_no_blank_line_before_or_after_their_prose() {
        for pdf in [
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf").as_slice(),
        ] {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let mut doc = doc.as_str().to_owned();
            while let Some(at) = doc.find(" w14:paraId=\"") {
                let end = doc[at + 13..].find('"').unwrap() + at + 14;
                doc.replace_range(at..end, "");
            }
            let empty = "<w:p><w:pPr><w:rPr /></w:pPr></w:p>";
            for (at, _) in doc.match_indices(&format!("</w:tbl>{empty}")) {
                let next = &doc[at + "</w:tbl>".len() + empty.len()..];
                assert!(
                    next.starts_with("</w:tc>") || next.starts_with("<w:tbl>"),
                    "blank line between a nested table and its prose: {}",
                    &next[..next.len().min(300)]
                );
            }
            assert!(
                !doc.contains(&format!("</w:tcPr>{empty}<w:tbl>")),
                "a side without prose starts with a blank line above its table"
            );
        }
    }

    /// Comparison rows as (改正後 paragraphs, 改正前 paragraphs), and the
    /// paragraphs outside tables.
    fn rows_and_paragraphs(doc: &str) -> (Vec<(Vec<String>, Vec<String>)>, Vec<String>) {
        let texts = |s: &str| {
            s.split("</w:p>")
                .map(|p| {
                    p.split("<w:t xml:space=\"preserve\">")
                        .skip(1)
                        .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                        .collect::<String>()
                })
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        };
        let mut rows = Vec::new();
        let mut outside = String::new();
        let mut rest = doc;
        while let Some(start) = rest.find("<w:tbl>") {
            outside.push_str(&rest[..start]);
            let end = rest[start..].find("</w:tbl>").unwrap() + start;
            for row in rest[start..end].split("<w:tr>").skip(1) {
                let cells = row.split("<w:tc>").skip(1).map(texts).collect::<Vec<_>>();
                if let [a, b] = &cells[..] {
                    rows.push((a.clone(), b.clone()));
                }
            }
            rest = &rest[end..];
        }
        outside.push_str(rest);
        (rows, texts(&outside))
    }

    #[test]
    fn evaluated_comparison_rows_follow_the_original_lines() {
        // 環境省令第二十五号（添付一覧 No.1）の評価で指摘された箇所。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (rows, paragraphs) = rows_and_paragraphs(&doc);
        let starts = |cell: &[String], s: &str| cell.first().is_some_and(|p| p.starts_with(s));
        // 改正前の第一条の七の六は、改正後の「（削る）」と同じ行に並ぶ。
        let deleted = rows.iter().find(|(_, b)| b.iter().any(|p| p.starts_with("第一条の七の六"))).unwrap();
        assert_eq!(deleted.0, vec!["（削る）".to_string()], "{deleted:?}");
        assert!(starts(&deleted.1, "（受託者が他人に委託して"), "{deleted:?}");
        // 前ページから続く第一条の二の三の号は、その条と同じ行に残る。
        let continued = rows.iter().find(|(a, _)| starts(a, "（都道府県による非常災害廃棄物")).unwrap();
        assert!(continued.0.iter().any(|p| p.starts_with("ニ　その他非常災害廃棄物")), "{continued:?}");
        assert_eq!(continued.1, vec!["（新設）".to_string()]);
        // 条の中の号も、原本で並ぶ相手と同じ行に置く。
        for branch in ["一の二　法第六条の二第三項前段", "一の三　法第六条の二第五項前段"] {
            let row = rows.iter().filter(|(a, _)| starts(a, branch)).collect::<Vec<_>>();
            assert_eq!(row.len(), 2, "{branch}");
            assert!(row.iter().all(|(a, b)| a.len() == 1 && b == &vec!["（新設）".to_string()]), "{row:?}");
        }
        // 列の折り返しで「第九条」「イ、」「（１）」から始まった行は、前の文に続ける。
        for (a, b) in &rows {
            for p in a.iter().chain(b) {
                for wrapped in ["第九条の三第一項に規定する", "イ、第四号イ", "イ及び第四号イ", "ニ、第四号ニ", "イ中「", "（１）」とあるのは", "以下同じ。）又は", "第三号中「、第三号ハ"] {
                    assert!(!p.starts_with(wrapped), "{p}");
                }
            }
        }
        // 号の細分・号の枝の後の空き、附則の見出し。
        assert!(rows.iter().any(|(a, _)| a.iter().any(|p| p == "イ　非常災害廃棄物の処理に係る費用負担")));
        let tail = &paragraphs[paragraphs.len() - 2..];
        assert_eq!(tail[0], "附　則", "{tail:?}");
        assert!(tail[1].starts_with("この省令は、"), "{tail:?}");
    }

    /// (left, hanging or -firstLine) in twips and the size in half-points of
    /// the first paragraph whose text starts with `start`.
    fn indent_of(doc: &str, start: &str) -> Option<(i32, i32, i32)> {
        for p in doc.split("<w:p ").skip(1) {
            let p = &p[..p.find("</w:p>").unwrap_or(p.len())];
            let text = p
                .split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .map(|t| &t[..t.find("</w:t>").unwrap()])
                .collect::<String>();
            if !text.starts_with(start) {
                continue;
            }
            let attr = |name: &str| {
                let k = format!("w:{name}=\"");
                p.find("<w:ind ").and_then(|i| {
                    let ind = &p[i..i + p[i..].find("/>").unwrap()];
                    ind.find(&k).map(|j| ind[j + k.len()..].split('"').next().unwrap().parse::<i32>().unwrap())
                })
            };
            let size = p.split("<w:sz w:val=\"").nth(1).map_or(21, |v| v.split('"').next().unwrap().parse().unwrap());
            return Some((attr("left").unwrap_or(0), attr("hanging").unwrap_or(0) - attr("firstLine").unwrap_or(0), size));
        }
        None
    }

    #[test]
    fn evaluated_indents_follow_the_original_lines() {
        // 一次確認の項目 4（字下げ）: 原本の行の始まりを、欄の上端からの字数で段落の字下げにする。
        // (first-line level, continuation level) in em, read from the original.
        let check = |doc: &str, start: &str, first: i32, rest: i32| {
            let (left, hanging, size) = indent_of(doc, start).unwrap_or_else(|| panic!("{start}"));
            let em = size * 10;
            assert_eq!((left - hanging, left), (first * em, rest * em), "{start}");
        };
        // 環境省令第二十五号（No.1）の新旧表の欄: 条・号・号の細分。
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"), &[]).unwrap());
        check(&doc, "第一条の二の三", 0, 1);
        check(&doc, "一　協定に参加する者の氏名又は名称", 1, 2);
        check(&doc, "二　非常災害廃棄物適正処理業者（法第五条", 1, 2);
        check(&doc, "イ　非常災害廃棄物の処理に係る費用負担", 2, 3);
        check(&doc, "２　法第五条の六の二第二項", 0, 1);
        check(&doc, "令和八年九月十五日", 3, 3);
        // 財務省令第十七号（No.6）の本文: 項・号・号の細分。
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-06.pdf"), &[]).unwrap());
        check(&doc, "２　令第二十条の二第三号に規定する財務省令で定める金額は", 0, 1);
        check(&doc, "一　当該駐車場等の料金が月を単位として", 1, 2);
        check(&doc, "イ　その者が通勤のためその利用の都度負担した", 2, 3);
    }

    #[test]
    fn painted_numbers_are_inserted_highlighted_with_an_unverified_comment() {
        // 財務省令第十七号（添付一覧 No.6）: 「（二十八）」「（三十一）」 are paint.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-06.pdf");
        let bytes = crate::convert(pdf, &[]).unwrap();
        let doc = xml(&bytes);
        let (_, paragraphs) = rows_and_paragraphs(&doc);
        let text = paragraphs.join("\n");
        assert_eq!(text.matches("別表第五（二十八）").count(), 4, "{text}");
        assert_eq!(text.matches("別表第五（三十一）").count(), 4, "{text}");
        assert!(!text.contains("別表第五　の"), "the painted seam is no longer a space");
        assert_eq!(doc.matches("<w:highlight w:val=\"yellow\" />").count(), 8);
        let comments = zip_reader(&bytes).remove("word/comments.xml").unwrap();
        assert_eq!(comments.matches("未確認").count(), 8);
    }

    #[test]
    fn a_sideways_quotation_continues_its_amendment_sentence() {
        // 国土交通省令第八十二号（添付一覧 No.16）第三条: 横倒しの引用の終わりが様式の後ろへ移っていた。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-16.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (_, paragraphs) = rows_and_paragraphs(&doc);
        let i = paragraphs.iter().position(|p| p.starts_with("別記様式第二十五号の四記載要領７")).unwrap();
        assert!(paragraphs[i].ends_with("を「その国籍等（住民基本台帳法（昭和42年法律第81号）第30条の45に規定する国籍等をいう。）」に改める。"), "{}", paragraphs[i]);
        assert!(!paragraphs.iter().any(|p| p == "その国籍等（住民基本台帳法（昭和42年法律第81号）"));
    }

    #[test]
    fn columns_of_an_unruled_list_are_set_with_tabs_at_their_printed_edges() {
        // D25, 掲載2 p1: in the 改正後 cell the price list sets 品名 flush left
        // and 規格単位, 薬価 against fixed ends (363.3, 419.3) after names of
        // different lengths; whole-character blanks zigzag. Each line and
        // the heading over it get right stops at those ends, kept from the
        // column end where Word's cell (6498 twips) is narrower than the
        // page's (75.1 to 419.3). The 傍線 stays under the words.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"), &[]).unwrap());
        let paragraphs = doc.split("</w:p>").collect::<Vec<_>>();
        let stops = "<w:tabs><w:tab w:val=\"right\" w:pos=\"5378\" /><w:tab w:val=\"right\" w:pos=\"6498\" /></w:tabs>";
        for line in ["ブメリティカプセル231㎎\t231㎎１カプセル\t2,066.00", "リンヴォック内用液0.1％（１㎎／mL）\t180㎎180mL１瓶\t343,101.60", "ラプシド錠25㎎\t25㎎１錠\t929.00", "品　　　　名\t規　　格　　単　　位\t薬　価"] {
            let p = paragraphs.iter().find(|p| xml_text(p) == line).unwrap_or_else(|| panic!("{line}"));
            assert!(p.contains(stops), "{p}");
            // A run holding a tab is not underlined.
            assert!(p.split("<w:r>").filter(|r| r.contains("<w:tab />")).all(|r| !r.contains("<w:u ")), "{p}");
        }
        assert_eq!(paragraphs.iter().filter(|p| p.contains(stops)).count(), 17);
        // A signer set against the end of its column keeps its blanks: the
        // paragraph's end alignment lines the names up already.
        let signed = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf"), &[]).unwrap());
        assert!(!signed.contains("<w:tabs>"));
    }

    #[test]
    fn wrapped_body_lines_continue_their_paragraph() {
        // 一次確認（添付一覧 No.7・No.13・No.14）: 段落の途中の行が「次項」「別警戒区域」「ただし」で始まると、
        // 別の段落になっていた。原本では前の行が列末まで組まれ、次の行は段落の続きの字下げにある。
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let paragraphs = |pdf: &[u8]| {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            rows_and_paragraphs(&doc)
                .1
                .iter()
                .map(|p| compact(p))
                .collect::<Vec<_>>()
        };
        let has = |ps: &[String], s: &str| ps.iter().any(|p| p.contains(s));
        let starts = |ps: &[String], s: &str| ps.iter().any(|p| p.starts_with(s));
        // 括弧の中の「。」で列が終わっても文は続く。
        let no7 = paragraphs(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-07.pdf"
        ));
        assert!(has(
            &no7,
            "確定した場合には一月とする。次項及び第三項において同じ。）を経過した日"
        ));
        assert!(!starts(&no7, "次項及び第三項において同じ。"));
        // 語の途中の折り返し（「土砂災害特」＋「別警戒区域」）。
        let no13 = paragraphs(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-13.pdf"
        ));
        assert!(has(
            &no13,
            "急傾斜地崩壊危険区域、土砂災害特別警戒区域又は浸水被害防止区域と重複していない区域"
        ));
        // 括弧の外の「。」で列が終わっても、続きの字下げにある後段が列末まで届き、
        // その次の行も同じ字下げで続くなら、段落は続く（D16。原本 p12）。
        assert!(has(
            &no13,
            "雑所得の金額の合計額とする。この場合において、これらの金額の計算上生じた損失"
        ));
        assert!(!starts(
            &no13,
            "この場合において、これらの金額の計算上生じた損失"
        ));
        // 加える項（「14」）は、改正文の続きの字下げに立っても別の段落。
        assert!(starts(&no13, "14第九項及び第十一項に規定する基準日とは"));
        // 後段が1行だけで、次の行が号の細分（イ）なら、一意に決まらないので別の段落のまま。
        let no14 = paragraphs(include_bytes!(
            "../../kanpo-parser/tests/data/workbook/case-14.pdf"
        ));
        assert!(starts(
            &no14,
            "ただし、次のいずれかに該当する社債の取得を除く。"
        ));
        assert!(starts(&no14, "イ銀行業を営む者"));
    }

    #[test]
    fn wrapped_lines_shaped_like_labels_continue_and_short_lines_end_paragraphs() {
        // 二次確認（添付一覧 No.1・2・3・5・11・13・15）: 前の行が列末まで組まれ、次の行が段落の
        // 続きの字下げにあるのに、次の行が条・号の名前やカナ・括弧で始まるために段落が分かれて
        // いた。原本は条・号の名前の後に空きを置くので、空きの無い行は折り返し。逆に、列末より
        // 手前で終わる行（「（略）」・題名・「（新設）」）の後は、新旧の欄でも段落を分ける。
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let paragraphs = |pdf: &[u8]| {
            xml(&crate::convert(pdf, &[]).unwrap())
                .split("</w:p>")
                .map(|p| {
                    compact(
                        &p.split("<w:t xml:space=\"preserve\">")
                            .skip(1)
                            .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                            .collect::<String>(),
                    )
                })
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        };
        let has = |ps: &[String], s: &str| ps.iter().any(|p| p.contains(s));
        let starts = |ps: &[String], s: &str| ps.iter().any(|p| p.starts_with(s));
        let no1 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"));
        // 開いた丸括弧の中で、見出しが同じ字下げに折り返す。
        assert!(has(&no1, "の設置についての特例の対象となる一般廃棄物）"));
        let no2 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-02.pdf"));
        // 新旧の欄の後段（欄の段落はどれも名前か印で始まる）。
        assert!(has(&no2, "述べることができる。この場合において、鑑定人は"));
        let no3 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"));
        assert!(has(&no3, "の三分の二（中小企業事業主にあつては、五分の四）の額"));
        assert!(has(&no3, "において、第百二条の三第一項第二号イに規定する"));
        let no5 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-05.pdf"));
        assert!(has(&no5, "第十八条の七、第二十三条、第三十九条第一項、"));
        assert!(has(&no5, "震災特例法第十七条の二第三項の規定とする。"));
        assert!(has(&no5, "（以下「旧法」という。）第十条の規定に基づく"));
        assert!(!starts(&no5, "二第三項の規定とする。"));
        // 末尾の連署は元の行ごとの段落（閉じ括弧だけの引用で数えが崩れた後でも）。
        let no13 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf"));
        assert!(no13.iter().any(|p| p == "財務大臣片山さつき"));
        assert!(no13.iter().any(|p| p == "内閣総理大臣高市早苗"));
        let no11 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"));
        // 語の途中（「隣接チャネ」＋「ル漏えい」）と、横組みの「MHz」で行間の広がった注の続き。
        assert!(has(&no11, "隣接チャネル漏えい電力の許容値は"));
        assert!(has(&no11, "人工衛星局のチャネル間隔と同じ"));
        let no15 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf"));
        assert!(no15.iter().any(|p| p == "第七条の三十九（略）"));
        assert!(starts(&no15, "②前項の場合において、"));
        assert!(no15.iter().any(|p| p == "第十二条（新設）"));
        assert!(starts(&no15, "基金は、毎月の事業状況につき"));
    }

    #[test]
    fn contents_and_unruled_price_lists_keep_their_printed_lines() {
        // 監査 H1–H3（2分冊の1・2）。目次の見出し（「官庁」「裁判所」…）は列末より手前で終わり、
        // 項目の頁番号は本文の列の外に置かれる。薬価の表は罫線の無い3列で、品名・規格単位・薬価の
        // 間に広い空きがあり、規格単位と薬価の列の終わりが行ごとにそろう。どの行も次の行へ続かない。
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let paragraphs = |pdf: &[u8]| {
            xml(&crate::convert(pdf, &[]).unwrap())
                .split("</w:p>")
                .map(|p| {
                    compact(
                        &p.split("<w:t xml:space=\"preserve\">")
                            .skip(1)
                            .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                            .collect::<String>(),
                    )
                })
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        };
        let contents = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf"));
        let at = |s: &str| contents.iter().position(|p| p == s).unwrap_or_else(|| panic!("{s}: {contents:?}"));
        // 横組みの題字欄、大きく縦に組んだ「目次」、その下の見出しは別々の行。
        assert!(at("（原稿作成国立印刷局）") < at("目次"));
        assert!(at("目次") < at("〔法規的告示〕"));
        assert!(at("〔公告〕") < at("諸事項"));
        let entry = |head: &str, next: &str| assert_eq!(at(head) + 2, at(next), "{contents:?}");
        entry("官庁", "裁判所");
        entry("裁判所", "特殊法人等");
        entry("特殊法人等", "地方公共団体");
        entry("地方公共団体", "会社その他");
        assert!(contents.iter().any(|p| p == "会社決算公告六六"));
        // 列末まで組んだ行の後は、行頭が「第…項」でも項目の続き。
        assert!(contents.iter().any(|p| p.contains("費用の額の算定方法第一項第五号の規定に基づき")));
        assert!(contents.iter().any(|p| p.ends_with("（同三七五）五")));

        let prices = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"));
        for line in [
            "第11部追補（７）",
            "内用薬",
            "注射薬",
            "外用薬",
            "円",
            "（は）",
            "イムルリオ錠200㎎200㎎１錠27,551.80",
            "オーゼイフル錠0.5㎎0.5㎎１錠22,773.30",
            "リンヴォック内用液0.1％（１㎎／mL）180㎎180mL１瓶343,101.60",
            "ステラーラ皮下注45㎎バイアル45㎎0.5mL１瓶211,919",
            "ビレーズトリ14.4エアロスフィア120吸入120吸入１キット10,505.00",
        ] {
            assert!(prices.iter().any(|p| p == line), "{line}: {prices:?}");
        }
        assert_eq!(prices.iter().filter(|p| p.starts_with("品名規格単位薬価")).count(), 3, "{prices:?}");
    }

    #[test]
    fn lines_set_apart_for_other_reasons_than_a_paragraph_end_run_on() {
        // 段落の区切りの見直しで誤りとされた箇所。原本の行は、段落の終わり以外の理由で列末より手前で
        // 止まる、または表の行に見える。
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let paragraphs = |pdf: &[u8]| {
            xml(&crate::convert(pdf, &[]).unwrap())
                .split("</w:p>")
                .map(|p| {
                    compact(
                        &p.split("<w:t xml:space=\"preserve\">")
                            .skip(1)
                            .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                            .collect::<String>(),
                    )
                })
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        };
        for (pdf, text) in [
            // 一段大きく、字下げした題名を語の切れ目で折り返している。
            (
                &include_bytes!("../../kanpo-parser/tests/data/horizontal-publications/20260722g001620053.pdf")[..],
                "令和７年度林野庁共済組合の決算に関する公告",
            ),
            // 字間を空けた見出し「振　替　単　位」の欄の続きは、見出しの後の字の位置で次の行へ続く。
            (
                &include_bytes!("../../kanpo-parser/tests/archive/pages/20260909g00201/20260909g002010008.pdf")[..],
                "最低額面金額の整数倍の金額によるものとする。",
            ),
            // 複数の行を一つに読んだ行は、縦組みの行ではない。
            (
                &include_bytes!("../../kanpo-parser/tests/data/native-court-categories/20260805h017620026.pdf")[..],
                "清算結了までに発生し",
            ),
            // 本文の列が並ぶ面で、列末は同じ列の行で測る。
            (
                &include_bytes!("../../kanpo-parser/tests/archive/pages/20260827g00191/20260827g001910013.pdf")[..],
                "同意を受け、その後、",
            ),
            // 二つの列を一つに読んだ行の右の列は、頁番号ではない。
            (
                &include_bytes!("../../kanpo-parser/tests/archive/pages/20260805t00036/20260805t000360004.pdf")[..],
                "アフガニスタン・カブール",
            ),
        ] {
            let paragraphs = paragraphs(pdf);
            assert!(paragraphs.iter().any(|p| p.contains(text)), "{text}: {paragraphs:?}");
        }
        // 新旧の欄では、価格を空けて置いた行も欄の中の行として測り、行の組み合わせを変えない。
        let comparison = paragraphs(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260831g00193/20260831g001930165.pdf"
        ));
        for line in ["③永久留置型（分岐部対応型）", "アカバーあり345,000円", "（２）植込型除細動器（Ⅴ型）"] {
            assert!(comparison.iter().any(|p| p == line), "{line}: {comparison:?}");
        }
        let listed = paragraphs(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260805t00036/20260805t000360003.pdf"
        ));
        assert!(listed.iter().any(|p| p.ends_with("国連参照番号：TAi.082")), "{listed:?}");
        assert!(listed.iter().any(|p| p.starts_with("称号：マウラヴィ")), "{listed:?}");
    }

    #[test]
    fn separate_paragraphs_at_the_continuation_indent_stay_apart() {
        // 前の段落の終わりと次の段落の始まり。原本では次の段落が前の段落の続きの
        // 字下げに組まれているが、括弧の外の「。」で終わる段落の後や、列末まで
        // 届かない見出し・名称の後なので、折り返しではない。
        let cases: [(&[u8], &str, &str); 12] = [
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20260818g00184/20260818g001840038.pdf"),
                "月以内にお申し出下さい。",
                "なお、右期間内にお申し出",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20260731h01759/20260731h017590006.pdf"),
                "は、なお従前の例による。",
                "令和八年七月三十一日",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20261002g00218/20261002g002180074.pdf"),
                "きは清算から除斥します。",
                "令和八年十月二日",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/native-unresolved-identity167/20260902h017810031.pdf"),
                "することにいたしました。",
                "この合併に対し異議のある",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20260930g00215/20260930g002150454.pdf"),
                "管理・運用等を行う。",
                "②医療費助成のオンライン",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20260803g00174/20260803g001740034.pdf"),
                "ティの活性化が実現する。",
                "・テレワーク及びオンライ",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20261002t00056/20261002t000560001.pdf"),
                "Джихад））",
                "別名⒜ジャナット・オシク",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/native-caption-scopes164/20260716h017490031.pdf"),
                "る有価証券報告書提出済。",
                "令和八年七月十六日",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/native-signed-announcements/20260729h017570006.pdf"),
                "下へ御祝電を発せられた。",
                "天皇陛下は、タイ国王陛下",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/source-frame-fences/20260925g002120075.pdf"),
                "終事業年度はありません。",
                "令和八年九月二十五日",
            ),
            // 目次の項目（末尾の「七」は頁）と次の項目。
            (
                include_bytes!("../../kanpo-parser/tests/data/ruled-cell-flow/20261019h018100001.pdf"),
                "験の施行（国土交通省）七",
                "第六十八回原子炉主任技術",
            ),
            // 英文の名称と次の行の別称。
            (
                include_bytes!("../../kanpo-parser/tests/archive/pages/20261002t00057/20261002t000570004.pdf"),
                "omeEquipment",
                "別称：株式会社航空機器・",
            ),
        ];
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        for (pdf, end, start) in cases {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let paragraphs = rows_and_paragraphs(&doc)
                .1
                .iter()
                .map(|p| compact(p))
                .collect::<Vec<_>>();
            assert!(
                !paragraphs
                    .iter()
                    .any(|p| p.contains(&format!("{end}{start}"))),
                "{end}|{start}"
            );
            assert!(paragraphs.iter().any(|p| p.ends_with(end)), "{end}");
            assert!(paragraphs.iter().any(|p| p.starts_with(start)), "{start}");
        }
    }

    #[test]
    fn closing_signers_in_adjacent_page_columns_are_separate_paragraphs_despite_open_quote_counts() {
        // 添付一覧 No.5 p5 / No.14: the body leaves the 「」 count open (2 and
        // 26), and the closing signers, each printed in its own column at the
        // foot of the page, were written as one paragraph.
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let cases: [(&[u8], &[&str]); 2] = [
            (
                include_bytes!("../../kanpo-parser/tests/data/workbook/case-05.pdf"),
                &["財務大臣片山さつき", "内閣総理大臣高市早苗"],
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/workbook/case-14.pdf"),
                &[
                    "内閣総理大臣高市早苗",
                    "総務大臣林芳正",
                    "財務大臣片山さつき",
                    "文部科学大臣松本洋平",
                    "厚生労働大臣上野賢一郎",
                    "農林水産大臣鈴木憲和",
                    "経済産業大臣赤澤亮正",
                    "国土交通大臣金子恭之",
                    "環境大臣石原宏高",
                ],
            ),
        ];
        for (pdf, signers) in cases {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let paragraphs = rows_and_paragraphs(&doc).1.iter().map(|p| compact(p)).collect::<Vec<_>>();
            let tail = paragraphs[paragraphs.len() - signers.len()..].iter().map(String::as_str).collect::<Vec<_>>();
            assert_eq!(tail, signers);
        }
    }

    #[test]
    fn a_parenthesized_subdivision_glyph_starts_a_paragraph() {
        // 添付一覧 No.8: 号の細分「⒤」が前の行「（２）…次に掲げる事項」に追い込まれていた。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (_, paragraphs) = rows_and_paragraphs(&doc);
        let items = paragraphs
            .iter()
            .filter(|p| p.starts_with("（２）") && p.contains("通信による教育を行う場合"))
            .collect::<Vec<_>>();
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(
            items.iter().all(|p| p.ends_with("次に掲げる事項")),
            "{items:?}"
        );
        assert_eq!(paragraphs.iter().filter(|p| p.starts_with('⒤')).count(), 2);
    }

    #[test]
    fn a_blank_set_at_a_line_end_stays_between_item_and_description() {
        // case-08 p2: 「三　…に規定する一般課程」 stops one em short of the
        // column end and 「次に掲げる事項」 goes on at the next line's head.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (_, paragraphs) = rows_and_paragraphs(&doc);
        let item = paragraphs
            .iter()
            .find(|p| p.starts_with("三　学校教育法第百二十四条"))
            .expect("item 三");
        assert!(item.ends_with("一般課程　次に掲げる事項"), "{item}");
        // A line wrapped at the column end gets no blank.
        let wrapped = paragraphs
            .iter()
            .find(|p| p.starts_with("（ii）　その修業期間を通ずる単位数"))
            .expect("（ii）");
        assert!(wrapped.contains("十三単位以上であり、かつ、その修業期間"), "{wrapped}");
        assert_eq!(wrapped.matches('\u{3000}').count(), 1, "{wrapped}");
    }

    #[test]
    fn a_blank_at_a_later_line_end_of_an_item_stays_before_the_next_line() {
        // case-13 p26: item 一's second line 「…六月に満たない場合」 stops one
        // em short of the column end, which most lines of the column reach
        // (the first line's closing 「）」 hangs past it), and 「次に掲げる日
        // のうちいずれか早い日」 goes on at the hanging indent.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (_, paragraphs) = rows_and_paragraphs(&doc);
        let item = paragraphs
            .iter()
            .find(|p| p.starts_with("一　適用年度開始の日の前日を含む事業年度"))
            .expect("item 一");
        assert!(item.contains("六月に満たない場合　次に掲げる日のうちいずれか早い日"), "{item}");
    }

    #[test]
    fn alignment_gaps_of_contents_and_unruled_lists_count_up_to_four_blanks() {
        // case-10-listed-2: the unruled price list sets 規格単位 15 to 24 em
        // after the drug name (four blanks at most, D3a) and the price three
        // em or more after it, a half-width 「6」 included.
        let rows = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"))
            .into_iter()
            .map(|p| p.1)
            .collect::<Vec<_>>();
        // Its columns line up at their ends on the page, which the blanks do
        // not reproduce: they are tabs (D25).
        for row in [
            "イムルリオ錠200㎎\t200㎎１錠\t27,551.80",
            "ヒアニュオ錠10㎎\t10㎎１錠\t6,941.00",
            "イムシブリー皮下注10㎎\t10㎎１mL１瓶\t349,863",
        ] {
            assert!(rows.iter().any(|r| r == row), "{row}: {rows:?}");
        }
        // case-10-listed-1: a page number set ten or more em after its entry
        // keeps four blanks; one set just past the entry's end keeps one.
        // The page numbers line up at the foot of the contents column, but
        // the entries between these lines run into that foot: no column
        // stands clear down the page (D25), so the blanks stay.
        let entries = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf"))
            .into_iter()
            .map(|p| p.1)
            .collect::<Vec<_>>();
        assert!(entries.iter().any(|e| e == "会社決算公告　　　　六六"), "{entries:?}");
        assert!(entries.iter().any(|e| e == "（同三七四）　　　　三"), "{entries:?}");
        assert!(entries.iter().any(|e| e.ends_with("（厚生労働三七三）　一")), "{entries:?}");
    }

    #[test]
    fn an_alignment_gap_is_written_only_where_the_page_is_empty_and_no_wider_than_it_measures() {
        let texts = |pdf: &[u8]| placed(pdf).into_iter().map(|p| p.1).collect::<Vec<_>>();
        // 20260722g001620066: a statement set in ruled cells and read as
        // text. 「(うち当期純利益)」 and 「(2)」 stand six em apart with the
        // column rule drawn between them: the text's one blank stays.
        let ruled = texts(include_bytes!("../../kanpo-parser/tests/archive/pages/20260722g00162/20260722g001620066.pdf"));
        assert!(ruled.iter().any(|t| t.contains("(うち当期純利益)　(2)")), "{ruled:?}");
        // honshi1791 p4: 「(119)」 and 「(533)」 stand upright in a vertical
        // line, one em above 「（略）」: one blank each, not the two the
        // line's pitch counts from a Word set across it.
        let upright = texts(include_bytes!("../../kanpo-parser/tests/corpus/2026-09-16-honshi1791-p4/page.pdf"));
        for want in ["（１）〜(119)　（略）", "(121)〜(533)　（略）"] {
            assert!(upright.iter().any(|t| t.contains(want)), "{want}: {upright:?}");
        }
        // 20260915h017900005: a line whose wide gap holds another Word keeps
        // the blanks measured elsewhere on it (「最小　　二二」).
        let held = texts(include_bytes!("../../kanpo-parser/tests/archive/pages/20260915h01790/20260915h017900005.pdf"));
        assert!(held.iter().any(|t| t.contains("一一二八番一まで　最小　　二二　三五九九")), "{held:?}");
    }

    #[test]
    fn an_alignment_gap_holding_a_rule_or_a_glyph_the_text_lost_keeps_its_blank() {
        let texts = |pdf: &[u8]| placed(pdf).into_iter().map(|p| p.1).collect::<Vec<_>>();
        let keeps = |pdf: &[u8], want: &[&str], not: &[&str]| {
            let all = texts(pdf);
            for w in want {
                assert!(all.iter().any(|t| t.contains(w)), "{w}: {all:?}");
            }
            for n in not {
                assert!(!all.iter().any(|t| t.contains(n)), "{n}: {all:?}");
            }
        };
        // A page turned 270 degrees: the centre rule of a comparison table
        // read as text stands between 「（略）」 and 「（略）」.
        keeps(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260904g00198/20260904g001980020.pdf"),
            &["（略）　（略）"],
            &["（略）　　（略）"],
        );
        // A small balance sheet: the cell rule is drawn against the end of
        // 「固定資産」.
        keeps(
            include_bytes!("../../kanpo-parser/tests/data/ruled-cell-flow/20260716g001590046.pdf"),
            &["固定資産　1固定負債"],
            &[],
        );
        // A 「—」 the text does not carry stands between two amounts (a
        // page-sized image lies over the page, so the dash is not certified);
        // the halves of a brace stand between 「第５条の15」 and 「の規定」.
        keeps(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260902g00196/20260902g001960134.pdf"),
            &["6,989　4,497"],
            &[],
        );
        keeps(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260731g00172/20260731g001720126.pdf"),
            &["法律第５条の15　の規定に基づき認定"],
            &[],
        );
        // A name's first letter is painted, not set: on a line whose blanks
        // are kept through an alignment gap, the space around it is none.
        keeps(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260806g00177/20260806g001770011.pdf"),
            &["力也　　　川竜次　　　　七、一一、"],
            &[],
        );
    }

    #[test]
    fn a_sign_set_alone_on_a_line_leaves_the_line_its_measured_blanks() {
        let has = |pdf: &[u8], want: &str| {
            let all = placed(pdf).into_iter().map(|p| p.1).collect::<Vec<_>>();
            assert!(all.iter().any(|t| t.contains(want)), "{want}: {all:?}");
        };
        // 「—」 beside the two-digit group 「95」, 「㎥」 beside 「28」, 「—」
        // beside 「（」: each pair is two one-cell Words. The spread label,
        // the gap after it and the gap before the sign keep their widths.
        has(
            include_bytes!("../../kanpo-parser/tests/data/native-amount-marks/20260731g001720301.pdf"),
            "支　　　出　　127,950,234　　　　－　95,721,359",
        );
        has(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260930g00215/20260930g002150471.pdf"),
            "山積容量　　　　0.28　㎥　　　平積容量　　　　0.218",
        );
        has(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260828g00192/20260828g001920015.pdf"),
            "郵便番号　　　（　－　）",
        );
        // The same line's dash between two amounts of three digits and more.
        has(
            include_bytes!("../../kanpo-parser/tests/data/native-amount-marks/20260731g001720301.pdf"),
            "7,894,751　　　　－　　9,533,850",
        );
    }

    #[test]
    fn a_contents_entry_keeps_its_letters_together_where_the_heading_is_spaced() {
        // case-02 p1: the contents in both comparison cells end with 「附則」
        // set together; the 府令's own heading on p10 is 「附　則」.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-02.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (rows, paragraphs) = rows_and_paragraphs(&doc);
        let cells = rows.iter().flat_map(|(a, b)| a.iter().chain(b)).collect::<Vec<_>>();
        assert_eq!(cells.iter().filter(|p| p.as_str() == "附則").count(), 2, "{cells:?}");
        assert!(!cells.iter().any(|p| p.as_str() == "附　則"));
        assert!(paragraphs.iter().any(|p| p == "附　則"), "{paragraphs:?}");
    }

    #[test]
    fn a_table_row_continued_over_a_page_break_joins_the_row_before() {
        // No.11 PDF pp.5→6 and pp.6→7: the last row of each table runs to the
        // page end, and the next page's first row continues it with no rule
        // across either column. 「…一、九一五・七MHz以下、二、〇一」 goes on
        // with 「〇MHz以上二、〇二五MHz以下、…」 in the same cell, and the
        // value beside it stays that row's.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraphs = doc.split("</w:p>").map(|p| {
            p.split("<w:t xml:space=\"preserve\">").skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s,_)|s)).collect::<String>()
        }).collect::<Vec<_>>();
        let joined = paragraphs
            .windows(2)
            .filter(|w| {
                w[0].starts_with("一、〇〇〇MHz以上一二・七五GHz未満")
                    && w[0].contains("一、九一五・七MHz以下、二、〇一〇MHz以上二、〇二五MHz以下、二、一一〇MHz以上二、一七〇MHz以下")
                    && w[1] == "任意の一、〇〇〇kHzの帯域幅における平均電力が（−）三〇デシベル以下の値"
            })
            .count();
        assert_eq!(joined, 2, "{paragraphs:#?}");
        assert!(!paragraphs.iter().any(|p| p.starts_with("〇MHz以上二、〇二五MHz以下")), "{paragraphs:#?}");
    }

    fn xml(bytes: &[u8]) -> String {
        let mut zip = zip_reader(bytes);
        zip.remove("word/document.xml").expect("document.xml")
    }

    /// DOCX（zip）の部品を名前と中身にする（テスト用の小さな読み手）。
    fn zip_reader(bytes: &[u8]) -> std::collections::HashMap<String, String> {
        zip_raw(bytes)
            .into_iter()
            .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
            .collect()
    }

    fn zip_raw(bytes: &[u8]) -> std::collections::HashMap<String, Vec<u8>> {
        let mut out = std::collections::HashMap::new();
        let mut i = 0;
        while i + 30 <= bytes.len() && bytes[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
            let u16_at = |p: usize| u16::from_le_bytes([bytes[p], bytes[p + 1]]) as usize;
            let u32_at = |p: usize| {
                u32::from_le_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]) as usize
            };
            let (method, size, name_len, extra_len) = (
                u16_at(i + 8),
                u32_at(i + 18),
                u16_at(i + 26),
                u16_at(i + 28),
            );
            let name = String::from_utf8_lossy(&bytes[i + 30..i + 30 + name_len]).into_owned();
            let start = i + 30 + name_len + extra_len;
            let data = &bytes[start..start + size];
            let content = if method == 8 {
                miniz_oxide::inflate::decompress_to_vec(data).unwrap()
            } else {
                data.to_vec()
            };
            out.insert(name, content);
            i = start + size;
        }
        out
    }

    /// (bold, text) of every run carrying text, in document order.
    fn weighted_runs(doc: &str) -> Vec<(bool, String)> {
        doc.split("<w:r>")
            .skip(1)
            .filter_map(|chunk| {
                let run = &chunk[..chunk.find("</w:r>")?];
                let text = run
                    .split("<w:t")
                    .skip(1)
                    .filter_map(|t| Some(&t[t.find('>')? + 1..t.find("</w:t>")?]))
                    .collect::<String>();
                (!text.is_empty()).then(|| (run.contains("<w:b />"), text))
            })
            .collect()
    }

    #[test]
    fn runs_are_bold_exactly_where_the_page_prints_the_heavier_face() {
        let weight = |runs: &[(bool, String)], text: &str| {
            let found = runs
                .iter()
                .filter(|(_, t)| t == text)
                .map(|(b, _)| *b)
                .collect::<Vec<_>>();
            assert!(!found.is_empty(), "no run {text}");
            assert!(found.iter().all(|b| *b == found[0]), "{text}: {found:?}");
            found[0]
        };
        // 環境省令第二十五号（No.1）: the number and the article names are
        // set in Gothic W5, the body and the 「改正後」「改正前」 captions in
        // Mincho W3.
        let runs = weighted_runs(&xml(&crate::convert(
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"),
            &[],
        )
        .unwrap()));
        assert!(weight(&runs, "〇環境省令第二十五号"));
        assert!(weight(&runs, "第一条の二の三"));
        // The captions keep the letter blanks the page prints (`captions`).
        assert!(!weight(&runs, "改　　　　正　　　　後"));
        assert!(!weight(&runs, "改　　　　正　　　　前"));
        assert!(!weight(&runs, "法第五条の六の二第一項の環境省令で定める事項は、次のとおりとする。"));
        // 政令第百二号（No.5）: the promulgation line opens the article in
        // Mincho W3; the cabinet order number is Gothic W5.
        let runs = weighted_runs(&xml(&crate::convert(
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-05.pdf"),
            &[],
        )
        .unwrap()));
        assert!(!weight(
            &runs,
            "東日本大震災の被災者等に係る国税関係法律の臨時特例に関する法律施行令の一部を改正する政令をここに公布する。"
        ));
        assert!(weight(&runs, "政令第百二号"));
    }

    #[test]
    fn articles_become_paragraphs_with_a_bold_first_line() {
        let text = "〇法務省告示第百七号\n左記の者の申請に係る日本国に帰化の件は、これを許可する。";
        let analysis = kanpo_parser::Analysis {
            pages: vec![],
            text: text.into(),
            format: "prose".into(),
            articles: vec![kanpo_parser::ArticleAnalysis {
                text: text.into(),
                document: kanpo_parser::model::Document::from_text(text),
                notices: vec![],
            }],
        };
        let doc = xml(&write(&analysis).unwrap());
        assert!(
            doc.contains("〇法務省告示第百七号") && doc.contains("これを許可する。"),
            "{doc}"
        );
        let head = &doc[doc
            .find("〇法務省告示第百七号")
            .unwrap()
            .saturating_sub(300)..];
        assert!(
            head.contains("<w:b />") || head.contains("<w:b/>"),
            "first line is bold"
        );
    }

    #[test]
    fn merged_cells_span_columns_and_rows() {
        let r = |s: &str| vec![Run::plain(s)];
        let t = NestedTable {
            rows: vec![
                vec![r("名称"), vec![], r("所在地")],
                vec![r("甲"), r("乙"), vec![]],
            ],
            merges: vec![
                CellMerge {
                    row: 0,
                    col: 0,
                    rowspan: 1,
                    colspan: 2,
                },
                CellMerge {
                    row: 0,
                    col: 2,
                    rowspan: 2,
                    colspan: 1,
                },
            ],
            seams: vec![],
        };
        let analysis = kanpo_parser::Analysis {
            pages: vec![],
            text: String::new(),
            format: "prose".into(),
            articles: vec![],
        };
        let mut docx = Docx::new().add_table(table(
            &MediaTable::from(&t),
            8000,
            &Layout::new(&analysis),
            &Pictures::default(),
            &SourceStyles::default().bind(&[]),
            Field::Paragraph,
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        docx = docx.default_size(SIZE);
        docx.build().pack(&mut out).unwrap();
        let doc = xml(&out.into_inner());
        assert!(doc.contains("w:gridSpan w:val=\"2\""), "{doc}");
        assert!(
            doc.contains("w:vMerge w:val=\"restart\"")
                && doc.contains("w:vMerge w:val=\"continue\""),
            "{doc}"
        );
    }

    #[test]
    fn original_comparison_header_keeps_four_columns_and_both_vertical_merges() {
        // Reviewed against the original ruling: the first two columns have a
        // shared top label, while each remaining label spans both header rows.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let analysis = crate::analyze(pdf, &[]).unwrap();
        let tables = analysis
            .articles
            .iter()
            .flat_map(|a| &a.document.blocks)
            .filter_map(|b| {
                if let kanpo_parser::model::Block::Shinkyu { rows, .. } = b {
                    Some(rows)
                } else {
                    None
                }
            })
            .flatten()
            .flat_map(|r| r.after.iter().chain(&r.before))
            .filter_map(|r| r.table.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(tables.len(), 2);
        let layout = Layout::new(&analysis);
        for t in tables {
            assert_eq!(header_rows(t), 2);
            assert!(t.merges.contains(&CellMerge {
                row: 0,
                col: 0,
                rowspan: 1,
                colspan: 2
            }));
            for col in [2, 3] {
                assert!(t.merges.contains(&CellMerge {
                    row: 0,
                    col,
                    rowspan: 2,
                    colspan: 1
                }));
            }
            assert_eq!(t.rows[0][2].iter().map(|r|r.text.as_str()).collect::<String>(),"電気通信番号により識別する電気通信設備又は提供すべき電気通信役務の種類若しくは内容");
            // The page's columns are 32, 64, 64 and 168pt and hold 3, 7, 7
            // and 20 characters of 8pt; 6498 twips in those shares would
            // leave the first 476 twips for its three characters.
            assert_eq!(layout.columns(t, 6718 - SHINKYU_CELL_MARGINS), vec![625, 1265, 1265, 3343]);
        }
        let doc = xml(&write(&analysis).unwrap());
        assert!(doc.contains("w:orient=\"landscape\""));
        // Written without the source's fonts the table stands one
        // character of the default size inside its column on both sides,
        // in the printed shares (main wrote 634 and 3328 for the whole
        // 6498): no fitted grid of 6078 leaves its cells a point and a half.
        assert!(doc.contains("<w:gridCol w:w=\"593\""));
        assert!(doc.contains("<w:gridCol w:w=\"3113\""));
        assert!(doc.contains("<w:vAlign w:val=\"center\""));
        let headers=doc.split("<w:tr>").skip(1).filter_map(|row|row.split_once("</w:tr>").map(|p|p.0)).filter(|row|row.contains("<w:tblHeader")).collect::<Vec<_>>();
        assert_eq!(headers.iter().map(|row|row.matches("w:vMerge w:val=\"restart\"").count()).sum::<usize>(),4);
        assert_eq!(headers.iter().map(|row|row.matches("w:vMerge w:val=\"continue\"").count()).sum::<usize>(),4);
        // The original sparse body now keeps its own cross-page rowspans too.
        assert_eq!(doc.matches("w:vMerge w:val=\"restart\"").count(), 8);
        assert_eq!(doc.matches("w:vMerge w:val=\"continue\"").count(), 10);
        assert_eq!(doc.matches("<w:tblHeader").count(), 4);
        assert!(
            doc.contains("<w:pageBreakBefore"),
            "the complete compound header starts on a fresh page"
        );
        assert_eq!(
            doc.matches("<w:tbl>").count(),
            4,
            "two comparison blocks and two complete editable inner tables"
        );
    }

    #[test]
    fn an_ordinary_opening_row_links_only_its_tail_without_becoming_a_header() {
        let r = |s: &str| vec![Run::plain(s)];
        let source = NestedTable {
            rows: vec![
                vec![r("arbitrary opening\ncontinued opening"), r("other opening")],
                vec![r("long body\nbody continuation"), r("other body")],
                vec![r("last body"), r("last value")],
            ],
            merges: vec![],
            seams: vec![],
        };
        let analysis = kanpo_parser::Analysis {
            pages: vec![], text: String::new(), format: "prose".into(), articles: vec![],
        };
        let rich = MediaTable::from(&source);
        let generated = table(&rich, 8000, &Layout::new(&analysis), &Pictures::default(),
            &SourceStyles::default().bind(&[]), Field::Paragraph);
        let mut out = std::io::Cursor::new(Vec::new());
        Docx::new().add_table(generated).build().pack(&mut out).unwrap();
        let doc = xml(&out.into_inner());
        let rows = doc.split("<w:tr>").skip(1).map(|s|s.split_once("</w:tr>").unwrap().0).collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].matches("<w:keepNext").count(), 2);
        assert!(rows[0].find("continued opening").unwrap() > rows[0].find("<w:keepNext").unwrap());
        assert!(rows[1..].iter().all(|r| !r.contains("<w:keepNext")));
        assert!(!doc.contains("<w:keepLines"));
        assert!(!doc.contains("<w:cantSplit"));
        assert!(!doc.contains("<w:tblHeader"));
        for text in ["arbitrary opening", "continued opening", "other opening", "long body", "body continuation", "other body", "last body", "last value"] {
            assert_eq!(doc.matches(text).count(), 1, "table text is neither lost nor repeated");
        }
    }

    #[test]
    fn original_numbered_heading_is_its_own_paragraph_and_article_gap_is_preserved() {
        for pdf in [
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-02.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-07.pdf").as_slice(),
        ] {
            let a = crate::analyze(pdf, &[]).unwrap();
            let heading = a.articles[0].text.lines().next().unwrap();
            let doc = xml(&write(&a).unwrap());
            let start = doc.find(heading).unwrap();
            let after = &doc[start + heading.len()..];
            assert!(
                after.starts_with("</w:t></w:r></w:p>"),
                "source heading must terminate its paragraph"
            );
            if a.articles[0]
                .text
                .contains("消費税法施行規則（昭和六十三年大蔵省令第五十三号）")
            {
                let paragraphs = doc
                    .split("</w:p>")
                    .map(|p| {
                        p.split("<w:t xml:space=\"preserve\">")
                            .skip(1)
                            .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>();
                assert!(paragraphs
                    .iter()
                    .any(|p| p.starts_with("第一条　消費税法施行規則")));
                let text = zip_reader(&write(&a).unwrap())
                    .remove("word/document.xml")
                    .unwrap();
                assert!(
                    text.contains("第一条第一項中"),
                    "an inline article reference must not acquire a space"
                );
            }
        }
    }

    #[test]
    fn source_heading_split_requires_a_separate_source_line_and_preserves_styles() {
        let line = vec![("〇任意機関告示第123号本文".into(), true)];
        assert_eq!(split_source_heading(line.clone(), None), vec![line.clone()]);
        assert_eq!(
            split_source_heading(line, Some("〇任意機関告示第123号")),
            vec![
                vec![("〇任意機関告示第123号".into(), true)],
                vec![("本文".into(), true)]
            ]
        );
    }

    #[test]
    fn promulgation_seal_date_and_signature_have_independent_word_paragraphs() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraphs = doc
            .split("</w:p>")
            .map(|p| {
                p.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        // The page sets the four letters one em, two em and one em apart.
        let index = paragraphs.iter().position(|s| s == "御　名　　御　璽").unwrap();
        assert_eq!(paragraphs[index + 1], "令和八年三月三十一日");
        assert_eq!(paragraphs[index + 2], "内閣総理大臣　高市　早苗");
        assert!(paragraphs[index - 1].ends_with("をここに公布する。"));
        assert_eq!(paragraphs[index + 3], "政令第九十三号");
        assert_eq!(paragraphs[index + 4], "所得税法施行令の一部を改正する政令");
        assert!(paragraphs[index + 5].starts_with("内閣は、"));
    }

    #[test]
    fn source_columns_restore_a_preamble_signature_displaced_by_tier_reading_order() {
        for (pdf, number) in [
            (
                include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf").as_slice(),
                "政令第九十八号",
            ),
            (
                include_bytes!("../../kanpo-parser/tests/data/workbook/case-18.pdf").as_slice(),
                "政令第二百八十五号",
            ),
        ] {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let ps = doc
                .split("</w:p>")
                .map(|p| {
                    p.split("<w:t xml:space=\"preserve\">")
                        .skip(1)
                        .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            let i = ps.iter().position(|s| s == "御　名　　御　璽").unwrap();
            assert!(ps[i + 1].starts_with("令和八年"));
            assert_eq!(ps[i + 2], "内閣総理大臣　高市　早苗");
            assert_eq!(ps[i + 3], number);
            assert!(!ps[i + 4].contains("内閣は、"));
            assert!(ps[i + 5].starts_with("内閣は、"));
        }
    }

    /// Every paragraph of the document as (pPr, text).
    /// The text of a paragraph's or a run's XML: its `w:t` texts, and a tab
    /// for each `w:tab` of a run.
    fn xml_text(x: &str) -> String {
        let mut out = String::new();
        for piece in x.split('<').skip(1) {
            if piece.starts_with("w:tab />") {
                out.push('\t');
            } else if let Some(t) = piece.strip_prefix("w:t xml:space=\"preserve\">") {
                out.push_str(t);
            }
        }
        out
    }

    fn placed(pdf: &[u8]) -> Vec<(String, String)> {
        xml(&crate::convert(pdf, &[]).unwrap())
            .split("</w:p>")
            .map(|p| {
                let ppr = p
                    .split_once("<w:pPr>")
                    .and_then(|(_, r)| r.split_once("</w:pPr>"))
                    .map_or(String::new(), |(ppr, _)| ppr.to_string());
                (ppr, xml_text(p))
            })
            .collect()
    }

    #[test]
    fn lines_the_page_sets_at_the_foot_of_their_column_end_their_word_paragraph() {
        let end = |ppr: &str, em: i32| {
            ppr.contains("<w:jc w:val=\"right\" />") && ppr.contains(&format!("w:right=\"{}\"", em * 160))
        };
        // Case 03: the date heads the column and the signer stands two em
        // above its foot in the same original line, written as one paragraph
        // with a tab (`a_date_and_signer_printed_on_one_line_are_one_word_paragraph`,
        // case 01 the same with three em); the note 「（傍線部分は改正部分）」
        // ends one em above it. The column end is shown by a single wrapped
        // line.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"));
        let i = ps.iter().position(|p| p.1 == "令和八年十月二十二日\t厚生労働大臣　上野賢一郎").unwrap();
        assert!(ps[i].0.contains("w:left=\"320\"") && !ps[i].0.contains("w:jc"));
        let note = ps.iter().find(|p| p.1 == "（傍線部分は改正部分）").unwrap();
        assert!(end(&note.0, 1), "{}", note.0);
        // Case 13: the signer, set between the short lines of the
        // promulgation and sharing a row with none, is no column of its own.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf"));
        let signer = ps.iter().find(|p| p.1 == "内閣総理大臣　高市　早苗").unwrap();
        assert!(end(&signer.0, 2), "{}", signer.0);
        // A line that shares its column with framed boxes is no line
        // pushed to the foot: it runs on into its frame, not end-aligned.
        let hosts = ps
            .iter()
            .filter(|p| p.1.ends_with("に改め、同表第二百六十一条第一号の項中「"))
            .collect::<Vec<_>>();
        assert!(!hosts.is_empty());
        assert!(hosts.iter().all(|p| !p.0.contains("w:jc")), "{hosts:?}");
    }

    #[test]
    fn a_date_and_signer_printed_on_one_line_are_one_word_paragraph() {
        // The page sets the date at the head of a column and the signer
        // toward its foot in the same line: one Word paragraph, the signer
        // after a tab, ending at a right tab stop as many em before the end
        // of the text area as the signer ends before the foot (8pt: 160
        // twips an em).
        let one_line = |pdf: &[u8], date: &str, signer: &str, em: usize| {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let page = doc.split_once("<w:pgSz w:w=\"").and_then(|(_, r)| r.split_once('"')).unwrap().0;
            let width = page.parse::<usize>().unwrap() - 2 * 1701;
            let p = doc.split("</w:p>").find(|p| p.contains(&format!(">{date}"))).unwrap_or_else(|| panic!("{date}"));
            let (ppr, body) = p.split_once("</w:pPr>").unwrap();
            let text = body
                .replace("<w:tab />", "<w:t xml:space=\"preserve\">\t</w:t>")
                .split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>();
            assert_eq!(text, format!("{date}\t{signer}"));
            let stop = format!("<w:tab w:val=\"right\" w:pos=\"{}\" />", width - em * 160);
            assert!(ppr.contains(&stop) && !ppr.contains("w:jc"), "{date}: {ppr}");
            doc
        };
        one_line(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"), "令和八年九月十五日", "環境大臣　石原　宏高", 3);
        one_line(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"), "令和八年十月二十二日", "厚生労働大臣　上野賢一郎", 2);
        // Case 10 reads the signer as a line of its own, case 10-listed-1 as
        // a region of its own: the page still sets it in the date's line.
        one_line(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10.pdf"), "令和八年五月二十一日", "厚生労働大臣　上野賢一郎", 3);
        one_line(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf"), "令和八年十月十三日", "厚生労働大臣　上野賢一郎", 2);
        // Case 17: the second signer stands in a line of its own.
        let doc = one_line(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"), "令和八年九月十六日", "内閣総理大臣　高市　早苗", 2);
        let ps = all_paragraphs(&doc);
        let i = ps.iter().position(|(_, t)| t.starts_with("令和八年九月十六日")).unwrap();
        assert_eq!(ps[i + 1].1.chars().filter(|c| !c.is_whitespace()).collect::<String>(), "財務大臣片山さつき");
        // A promulgation sets the date and the signer in lines of their own:
        // two paragraphs, as `promulgation_seal_date_and_signature_have_independent_word_paragraphs` pins.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf"), &[]).unwrap());
        assert!(!doc.contains("<w:tab w:val=\"right\""));
    }

    #[test]
    fn signers_set_toward_the_foot_end_where_the_page_ends_them() {
        let end = |ppr: &str, em: i32| {
            ppr.contains("<w:jc w:val=\"right\" />") && ppr.contains(&format!("w:right=\"{}\"", em * 160))
        };
        // Case 14 p13: nine signers end two em above the foot of the
        // column. Two of them share a start as well as an end (総務大臣 and
        // 財務大臣), yet the run of signers starts apart: no block, every
        // signer is set against the end.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-14.pdf"));
        let i = ps.iter().rposition(|p| p.1 == "内閣総理大臣　高市　早苗").unwrap();
        let signers = &ps[i..i + 9];
        assert_eq!(signers[8].1, "環境大臣　石原　宏高");
        for p in signers {
            assert!(end(&p.0, 2), "{p:?}");
        }
        // 20260930g00215 p11: seven signers, five of them sharing a start.
        let ps = placed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260930g00215/20260930g002150011.pdf"
        ));
        let i = ps.iter().position(|p| p.1 == "内閣総理大臣　高市　早苗").unwrap();
        assert_eq!(ps[i + 6].1, "防衛大臣　小泉進次郎");
        for p in &ps[i..i + 7] {
            assert!(end(&p.0, 2), "{p:?}");
        }
        // Case 18: no column of either page certifies its end by its own
        // lines. The page draws a rule across its foot, and 「四万枚」 ends
        // where the frame above that rule ends: the signers on both pages
        // end three em above it, 「四万枚」 at it.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-18.pdf"));
        let signers = ps
            .iter()
            .filter(|p| p.1 == "内閣総理大臣　高市　早苗" || p.1 == "財務大臣　片山さつき")
            .collect::<Vec<_>>();
        assert_eq!(signers.len(), 3);
        for p in signers {
            assert!(end(&p.0, 3), "{p:?}");
        }
        let count = ps.iter().find(|p| p.1 == "四万枚").unwrap();
        assert!(count.0.contains("<w:jc w:val=\"right\" />") && count.0.contains("w:right=\"0\""), "{count:?}");
    }

    #[test]
    fn signers_ending_together_are_set_against_the_end_however_long_their_titles() {
        // 20260924h01794 p32: six ministers end one em above the foot of the
        // column. 「総務大臣」 starts eleven em down, 「農林水産大臣」 nine and
        // 「国家公安委員会委員長」 five: all are set against the end.
        let ps = placed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260924h01794/20260924h017940032.pdf"
        ));
        for head in ["総務大臣", "法務大臣", "農林水産大臣", "国土交通大臣", "環境大臣", "国家公安委員会委員長"] {
            let p = ps.iter().find(|p| p.1.starts_with(head)).unwrap_or_else(|| panic!("{head}"));
            assert!(p.0.contains("<w:jc w:val=\"right\" />") && p.0.contains("w:right=\"160\""), "{p:?}");
        }
    }

    #[test]
    fn printed_comparison_captions_keep_their_letter_blanks_and_centring() {
        let caption = |pdf: &[u8]| {
            let ps = placed(pdf);
            let i = ps.iter().position(|p| p.1.starts_with('改') && p.1.ends_with('後')).unwrap();
            (ps[i].clone(), ps[i + 1].clone())
        };
        // Case 01 sets the letters seven em apart: four blanks at most (D3a).
        let (after, before) = caption(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"));
        assert_eq!(after.1, "改　　　　正　　　　後");
        assert_eq!(before.1, "改　　　　正　　　　前");
        assert!(after.0.contains("<w:jc w:val=\"center\" />") && before.0.contains("<w:jc w:val=\"center\" />"));
        // Case 16 sets them one em apart.
        let (after, before) = caption(include_bytes!("../../kanpo-parser/tests/data/workbook/case-16.pdf"));
        assert_eq!((after.1.as_str(), before.1.as_str()), ("改　正　後", "改　正　前"));
        assert!(after.0.contains("<w:jc w:val=\"center\" />"));
        // Case 10-listed-2: the 改正前 side holds only short lines and
        // certifies no column; its caption is centred in the cell the page
        // draws around it.
        let (after, before) = caption(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"));
        assert_eq!((after.1.as_str(), before.1.as_str()), ("改　　　　正　　　　後", "改　　　　正　　　　前"));
        assert!(after.0.contains("<w:jc w:val=\"center\" />") && before.0.contains("<w:jc w:val=\"center\" />"));
    }

    #[test]
    fn a_joint_ministry_header_keeps_each_signer_and_the_repeated_title_separate() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let ps = doc
            .split("</w:p>")
            .map(|p| {
                p.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        // The date heads the column and the first signer stands at its foot
        // in the same original line: one paragraph, the signer after a tab
        // (`a_date_and_signer_printed_on_one_line_are_one_word_paragraph`).
        // The second signer has a line of its own.
        let i = ps.iter().position(|s| s == "令和八年九月十六日内閣総理大臣　高市　早苗").unwrap();
        assert_eq!(
            ps[i + 1]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
            "財務大臣片山さつき"
        );
        assert_eq!(ps[i + 2], "株式会社国際協力銀行の会計に関する命令");
        assert_eq!(ps[i + 3], "（目的）");
        assert!(
            ps.iter().any(|p| p.starts_with("一　財務諸表　貸借対照表")),
            "the two original eight-point gaps separate the item, defined term, and definition"
        );
    }

    #[test]
    fn source_certified_underlined_characters_survive_word_conversion_without_changing_text() {
        use std::collections::BTreeMap;
        fn chars(text: &str, out: &mut BTreeMap<char, usize>) {
            for c in text.chars().filter(|c| !c.is_whitespace()) {
                *out.entry(c).or_default() += 1;
            }
        }
        fn marked(v: &serde_json::Value, out: &mut BTreeMap<char, usize>) {
            match v {
                serde_json::Value::Object(o) => {
                    if o.get("underline").and_then(|v| v.as_bool()) == Some(true) {
                        if let Some(text) = o.get("text").and_then(|v| v.as_str()) {
                            chars(text, out);
                        }
                    }
                    for v in o.values() {
                        marked(v, out);
                    }
                }
                serde_json::Value::Array(a) => {
                    for v in a {
                        marked(v, out)
                    }
                }
                _ => {}
            }
        }
        let text = |xml: &str| {
            xml.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&")
        };
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf");
        let source = kanpo_parser::source_underlines::analyze_pdf(pdf).unwrap();
        let mut expected = BTreeMap::new();
        marked(
            &serde_json::to_value(&source.styled.articles).unwrap(),
            &mut expected,
        );
        assert!(
            !expected.is_empty(),
            "the actual original contains certified CFF underline marks"
        );
        let plain = xml(&write(&crate::analyze(pdf, &[]).unwrap()).unwrap());
        let converted = xml(&crate::convert(pdf, &[]).unwrap());
        assert_eq!(
            text(&plain),
            text(&converted),
            "format recovery must not supply or remove text"
        );
        let mut actual = BTreeMap::new();
        for r in converted.split("</w:r>").filter(|r| r.contains("<w:u ")) {
            chars(&text(r), &mut actual);
        }
        assert_eq!(
            actual, expected,
            "only the original certified marked characters are underlined"
        );
    }

    #[test]
    fn a_physical_image_table_starts_its_page_without_an_empty_paragraph() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-18.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let (before, table) = doc.split_once("<w:tbl>").unwrap();
        let last = before.rsplit("<w:p ").next().unwrap();
        assert!(last.contains("<w:t "), "the paragraph before the table has text");
        let first_row = table.split("</w:tr>").next().unwrap();
        assert!(first_row.contains("<w:pageBreakBefore"), "the table still starts a page");
        assert_eq!(doc.matches("<w:pageBreakBefore").count(), 1);
    }

    #[test]
    fn original_double_underlines_keep_their_exact_source_characters_in_word() {
        use std::collections::BTreeMap;
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf");
        let source = kanpo_parser::source_underlines::analyze_pdf(pdf).unwrap();
        let mut expected = BTreeMap::new();
        for span in source
            .parallel_underlines
            .iter()
            .filter(|s| s.parallel_strokes == 2 && source.applied_fields.contains(&s.field))
        {
            let text = kanpo_parser::source_underlines::field_text(&source.native, span.field);
            for c in text.chars().skip(span.offset).take(span.length) {
                *expected.entry(c).or_insert(0usize) += 1;
            }
        }
        assert!(!expected.is_empty());
        let converted = xml(&crate::convert(pdf, &[]).unwrap());
        let mut actual = BTreeMap::new();
        for r in converted
            .split("</w:r>")
            .filter(|r| r.contains("<w:u w:val=\"double\""))
        {
            for text in r
                .split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
            {
                for c in text.chars().filter(|c| !c.is_whitespace()) {
                    *actual.entry(c).or_insert(0usize) += 1;
                }
            }
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn original_ruby_readings_remain_attached_to_their_own_parent_characters() {
        for pdf in [
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf")
                .as_slice(),
        ] {
            let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
            assert!(!source.ruby.bindings.is_empty());
            let converted = xml(&crate::convert(pdf, &[]).unwrap());
            let ruby = converted
                .split("<w:ruby>")
                .skip(1)
                .map(|s| s.split_once("</w:ruby>").unwrap().0)
                .collect::<Vec<_>>();
            assert_eq!(ruby.len(), source.ruby.bindings.len());
            let mut expected = source
                .ruby
                .bindings
                .iter()
                .map(|b| (b.text.clone(), b.reading.clone()))
                .collect::<Vec<_>>();
            let text = |s: &str| {
                s.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>()
            };
            let mut actual = ruby
                .iter()
                .map(|r| {
                    let rt = r
                        .split_once("<w:rt>")
                        .unwrap()
                        .1
                        .split_once("</w:rt>")
                        .unwrap()
                        .0;
                    let base = r
                        .split_once("<w:rubyBase>")
                        .unwrap()
                        .1
                        .split_once("</w:rubyBase>")
                        .unwrap()
                        .0;
                    (text(base), text(rt))
                })
                .collect::<Vec<_>>();
            expected.sort();
            actual.sort();
            assert_eq!(actual, expected);
            assert!(!converted.contains("KanpoSourceRuby"));
        }
    }

    /// The text of each two-lines-in-one run, in document order.
    fn combined_runs(doc: &str) -> Vec<String> {
        doc.split("<w:r>")
            .filter(|r| r.contains("w:combine=\"1\""))
            .map(|r| {
                r.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn unequal_two_lane_splits_keep_every_character_on_its_source_lane() {
        // Word lays combined text out in equal halves; the shorter lane ends
        // with ideographic spaces so each half is exactly one source lane.
        // The left lane of the first runs past the right lane to the column
        // bottom and ends at the head of the next column (「員」」).
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let pad = |n| "\u{3000}".repeat(n);
        assert_eq!(
            combined_runs(&doc),
            [
                format!("「カジノ管理委員会委員長及び委員{}サイバー通信情報監理委員会委員長及び委員」", pad(5)),
                format!("「カジノ管理委員会に置かれる事務局{}サイバー通信情報監理委員会に置かれる事務局」", pad(5)),
            ]
        );
        assert!(!doc.contains("委員・サイバー") && !doc.contains("事務局・サイバー"));
        // An enclosed citation's lanes, separated by the renderer with a
        // space and right lane spaced out in the source (運　輸　省　令).
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-16.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        assert_eq!(combined_runs(&doc), [format!("運輸省令{}経済安定本部令", pad(3))]);
        assert!(doc.contains("（昭和二十四年</w:t></w:r><w:r>"));
    }

    #[test]
    fn a_two_lane_heading_split_is_two_lines_in_one_without_a_joiner() {
        // 「内閣府」and「財務省」are set as two lanes inside one heading line.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let heading = doc.split("<w:p ").nth(1).unwrap().split_once("</w:p>").unwrap().0;
        let runs = heading
            .split("<w:r>")
            .skip(1)
            .map(|r| {
                let text = r
                    .split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>();
                (text, r.contains("<w:eastAsianLayout w:id=\"1\" w:combine=\"1\" />"))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            runs,
            [("〇".into(), false), ("内閣府財務省".into(), true), ("令第六号".into(), false)]
        );
        assert_eq!(doc.matches("w:combine").count(), 1);
        assert!(!doc.contains("KanpoSourceWarichu"));
    }

    #[test]
    fn a_tall_bracket_around_two_stacked_rows_of_a_title_is_written() {
        // 様式の題名「第　期（年　月　日から／年　月　日まで）損益計算書」: 縦に長い括弧の4つの半分は
        // 私用の字形で、2段の行を囲む。括弧を書き、見出しの割注など欄の書式は保つ。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let text = |s: &str| {
            s.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        };
        let titles = doc
            .split("<w:p ")
            .map(|p| text(p.split_once("</w:p>").map_or(p, |(p, _)| p)))
            .filter(|t| t.contains("日まで") && t.ends_with("計算書"))
            .collect::<Vec<_>>();
        assert_eq!(titles.len(), 7, "{titles:?}");
        // The blanks of each row are as wide as printed (four characters
        // after the bracket, two before 「月」 and 「日」), and the second row
        // follows the first after the blank its first Word stands under.
        // 「第」「期」 on the title's own row keep the parser's text (the
        // blank of 「第　期」 is on hold).
        assert_eq!(titles[0], "第期　（　　　　年　　月　　日から　　　　年　　月　　日まで）損益計算書");
        for title in &titles {
            assert!(title.contains("（　　　　年　　月　　日から　　　　年　　月　　日まで）"), "{title}");
        }
        assert_eq!(doc.matches("w:combine").count(), 1);
    }

    #[test]
    fn a_side_by_side_statement_form_keeps_its_two_account_columns_apart() {
        // 別表の貸借対照表の様式: 科目｜金額｜科目｜金額。資産と負債の科目が 1 行ずつ交互につながらず、同じ行の別のセルに入る。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let text = |s: &str| {
            s.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        };
        assert!(!text(&doc).contains("現金預け金　コールマネー"));
        let row = doc
            .split("<w:tr>")
            .map(|r| r.split_once("</w:tr>").map_or(r, |(r, _)| r))
            .find(|r| text(r).contains("現金預け金"))
            .expect("the asset account is in a table row");
        let cells: Vec<String> = row.split("<w:tc>").skip(1).map(text).collect();
        assert_eq!(cells, ["現金預け金", "", "コールマネー", ""]);
    }

    #[test]
    fn rows_cut_inside_one_ruled_row_draw_no_rule_between_them() {
        // 貸借対照表の様式の科目は罫線の 1 行に並ぶ（科目の間に線は無い）。科目ごとの行の間に Word が罫線を引かず、
        // 原本の線（科目の並びの下、合計の行の上）だけが残る。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let row = |name: &str| {
            doc.split("<w:tr>")
                .map(|r| r.split_once("</w:tr>").map_or(r, |(r, _)| r))
                .find(|r| r.contains(&format!(">{name}</w:t>")))
                .unwrap_or_else(|| panic!("{name} is in a table row"))
                .to_owned()
        };
        let cells = |r: &str| r.split("<w:tc>").skip(1).map(str::to_owned).collect::<Vec<_>>();
        for cell in cells(&row("現金")) {
            assert!(cell.contains(r#"<w:top w:val="nil""#) && cell.contains(r#"<w:bottom w:val="nil""#), "{cell}");
        }
        // 最後の科目の行と合計の行の間には原本の線がある。
        for cell in cells(&row("投資損失引当金")) {
            assert!(cell.contains(r#"<w:top w:val="nil""#) && !cell.contains(r#"<w:bottom w:val="nil""#), "{cell}");
        }
        for cell in cells(&row("資産の部合計")) {
            assert!(!cell.contains(r#"w:val="nil""#), "{cell}");
        }
    }

    #[test]
    fn a_statement_continued_past_a_column_or_page_break_stays_one_unruled_table() {
        // 損益計算書の様式は p3 の右の段の下で罫線を閉じずに切れ、p4 の左の段、右の段の上へ同じ欄で続く。
        // 続きは表の行になり（科目が段落につながらない）、切れ目に原本に無い線を引かず、右の段の下の線だけが残る。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let table = doc
            .split("<w:tbl>")
            .find(|t| t.contains(">政府交付金収入</w:t>"))
            .expect("the continuation is a table");
        for name in ["金額", "その他の業務収益", "（又は経常損失）", "特別利益", "（又は当期純損失）"] {
            assert!(table.contains(&format!(">{name}</w:t>")), "{name} is in the same table");
        }
        let rows: Vec<&str> = table.split("<w:tr>").skip(1).collect();
        let row = |name: &str| *rows.iter().find(|r| r.contains(&format!(">{name}</w:t>"))).unwrap();
        let cells = |r: &str| r.split("<w:tc>").skip(1).map(str::to_owned).collect::<Vec<_>>();
        // The p3 fragment's last row and the p4 fragments open at both page and column seams.
        for name in ["その他の業務収益", "（又は経常損失）"] {
            for cell in cells(row(name)) {
                assert!(cell.contains(r#"<w:bottom w:val="nil""#), "{name}: {cell}");
            }
        }
        for name in ["政府交付金収入", "特別利益"] {
            for cell in cells(row(name)) {
                assert!(cell.contains(r#"<w:top w:val="nil""#), "{name}: {cell}");
            }
        }
        // The page closes the form under its last account.
        for cell in cells(row("（又は当期純損失）")) {
            assert!(!cell.contains(r#"<w:bottom w:val="nil""#), "{cell}");
        }
    }

    #[test]
    fn a_continued_fragment_with_text_in_one_column_draws_no_rule_inside_it_or_at_the_break() {
        // 別表第四の連結貸借対照表（文書の最後の貸借対照表）は p12 の左の段の下で切れ、右の段の上の
        // 純資産の部へ続く。続きの欄の字は科目の列にしか無く、欄の位置は原本の縦の罫線だけが示す。
        // 原本は純資産の部の科目の間にも段の切れ目にも線を引かず、合計の行の上にだけ引く。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let table = doc
            .split("<w:tbl>")
            .filter(|t| t.contains(">非支配株主持分</w:t>") && t.contains(">コールマネー</w:t>"))
            .last()
            .expect("the consolidated balance sheet is a table");
        let row = |name: &str| {
            table
                .split("<w:tr>")
                .map(|r| r.split_once("</w:tr>").map_or(r, |(r, _)| r))
                .find(|r| r.split("<w:tc>").nth(1).is_some_and(|c| c.contains(&format!(">{name}</w:t>"))))
                .unwrap_or_else(|| panic!("{name} starts a row"))
        };
        let cells = |r: &str| r.split("<w:tc>").skip(1).map(str::to_owned).collect::<Vec<_>>();
        for name in ["（純資産の部）", "資本金", "資本剰余金", "利益剰余金", "株主資本合計", "その他有価証券評価差額金"] {
            let cells = cells(row(name));
            assert_eq!(cells.len(), 6, "{name}");
            for cell in cells {
                assert!(cell.contains(r#"<w:top w:val="nil""#) && cell.contains(r#"<w:bottom w:val="nil""#), "{name}: {cell}");
            }
        }
        for cell in cells(row("負債及び純資産の部合計")) {
            assert!(!cell.contains(r#"w:val="nil""#), "{cell}");
        }
    }

    #[test]
    fn a_label_one_character_in_is_not_centred_by_a_wide_column() {
        // 株主資本等変動計算書の様式（p5、p10）: 変動事由は「当期変動額」から1字下げて組まれ、欄は約7字の幅。
        // 5字の事由は欄の両端から同じだけ離れるが、同じ位置から6字の事由も始まる（中央揃えではない）。
        // 貸借対照表の様式の「（負債の部）」は欄の中央に組まれたまま。
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf");
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        let paragraphs = |name: &str| {
            doc.split("<w:p ")
                .filter(|p| p.contains(&format!(">{name}</w:t>")))
                .map(|p| p.split_once("</w:p>").map_or(p, |(p, _)| p).to_owned())
                .collect::<Vec<_>>()
        };
        let centre = r#"<w:jc w:val="center" />"#;
        for name in ["新株の発行", "準備金繰入", "国庫納付金", "当期純利益"] {
            let found = paragraphs(name);
            assert!(!found.is_empty(), "{name}");
            for p in found {
                assert!(!p.contains(centre), "{name}: {p}");
            }
        }
        assert!(paragraphs("（負債の部）").iter().all(|p| p.contains(centre)));
    }

    #[test]
    fn source_exponents_and_enclosed_text_remain_formatting_in_word() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let converted = xml(&crate::convert(pdf, &[]).unwrap());
        assert_eq!(source.baseline_shifts.bindings.len(), 3);
        let shifted = converted
            .split("</w:r>")
            .filter(|r| r.contains("w:val=\"superscript\""))
            .map(|r| {
                r.split("<w:t xml:space=\"preserve\">")
                    .nth(1)
                    .unwrap()
                    .split_once("</w:t>")
                    .unwrap()
                    .0
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(shifted, vec!["−６"; 3]);
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf");
        let source = kanpo_parser::media::analyze_pdf(pdf).unwrap();
        let converted = xml(&crate::convert(pdf, &[]).unwrap());
        assert_eq!(source.frames.bindings.len(), 2);
        assert_eq!(converted.matches("<w:bdr ").count(), 2);
        assert_eq!(
            converted.matches("□").count(),
            0,
            "a drawing is not an extra body character"
        );
        assert_eq!(
            converted
                .split("</w:r>")
                .filter(|r| r.contains("<w:bdr "))
                .count(),
            2
        );
    }

    #[test]
    fn original_dashed_table_enclosures_keep_their_line_style_in_both_fields() {
        for pdf in [
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf").as_slice(),
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf").as_slice(),
        ] {
            let converted = xml(&crate::convert(pdf, &[]).unwrap());
            assert!(
                converted.contains("w:val=\"dashed\""),
                "source dashed table edges must remain dashed in Word"
            );
            assert!(converted.contains("<w:tcBorders>"));
        }
    }

    #[test]
    fn recognized_form_still_embeds_the_full_original_image() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-10.pdf");
        let original = crate::page_images(pdf).unwrap().remove(0);
        let ocr = vec![Some(crate::OcrPage {
            width: original.page_width * original.scale,
            height: original.page_height * original.scale,
            regions: vec![crate::OcrRegion {
                text: "認識された帳票本文".into(),
                bbox: [
                    original.left * original.scale,
                    original.top * original.scale,
                    original.left * original.scale + 200.,
                    original.top * original.scale + 20.,
                ],
                vertical: false,
            }],
        })];
        let files = zip_raw(&crate::convert(pdf, &ocr).unwrap());
        let images = files
            .iter()
            .filter(|(name, _)| name.starts_with("word/media/") && name.ends_with(".png"))
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 1);
        let mut reader = png::Decoder::new(std::io::Cursor::new(images[0].1))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(
            (frame.width, frame.height),
            (original.image.width, original.image.height)
        );
        assert_eq!(&pixels[..frame.buffer_size()], &original.image.pixels);
        let xml = String::from_utf8(files["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("認識された帳票本文"));
        assert!(xml.contains("<w:drawing>"));
        assert!(xml.contains("ＭＳ ゴシック"),"adding OCR text must retain native heading typography");
    }

    #[test]
    fn image_only_form_is_embedded_at_full_original_pixel_resolution_without_ocr() {
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-10.pdf");
        let originals = crate::page_images(pdf).unwrap();
        assert_eq!(originals.len(), 1);
        let bytes = crate::convert(pdf, &[]).unwrap();
        let files = zip_raw(&bytes);
        let images = files
            .iter()
            .filter(|(name, _)| name.starts_with("word/media/") && name.ends_with(".png"))
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 1);
        let decoder = png::Decoder::new(std::io::Cursor::new(images[0].1));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(
            (frame.width, frame.height),
            (originals[0].image.width, originals[0].image.height)
        );
        assert_eq!(&pixels[..frame.buffer_size()], &originals[0].image.pixels);
        let doc = String::from_utf8(files["word/document.xml"].clone()).unwrap();
        assert!(doc.contains("<w:drawing>"));
        assert!(
            !doc.contains("原本1ページの画像"),
            "the source-bound form belongs in the document stream"
        );
    }

    #[test]
    fn masthead_opens_the_first_page_before_its_contents() {
        // The page draws the masthead 「官報」 at its top right, before the
        // first column 「（号外）発行　内閣府」 of the vertical reading order.
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf");
        let files = zip_raw(&crate::convert(pdf, &[]).unwrap());
        let doc = String::from_utf8(files["word/document.xml"].clone()).unwrap();
        assert_eq!(doc.matches("<w:drawing>").count(), 1);
        let image = doc.find("<w:drawing>").unwrap();
        let text = ["<w:t>", "<w:t "].iter().filter_map(|t| doc.find(t)).min().unwrap();
        assert!(image < text, "no text before the masthead");
        assert!(doc[image..].contains("内閣府"));
        assert!(!doc.contains("原本1ページの画像"), "the masthead is not an appendix image");
    }

    #[test]
    fn original_table_figure_keeps_its_physical_merged_cell_in_both_ocr_modes() {
        struct NeverOcr;
        impl crate::OcrEngine for NeverOcr {
            fn recognize(&mut self, _: &crate::PageImage) -> anyhow::Result<Vec<crate::OcrRegion>> {
                panic!("a source-bound table figure must stay an original figure")
            }
        }
        let pdf = include_bytes!("../../kanpo-parser/tests/data/workbook/case-18.pdf");
        let modes = [
            Vec::new(),
            crate::recognize_pages(pdf, &mut NeverOcr).unwrap(),
        ];
        for ocr in modes {
            let bytes = crate::convert(pdf, &ocr).unwrap();
            let files = zip_raw(&bytes);
            assert_eq!(
                files
                    .keys()
                    .filter(|name| name.starts_with("word/media/") && name.ends_with(".png"))
                    .count(),
                1
            );
            let doc = String::from_utf8(files["word/document.xml"].clone()).unwrap();
            let image = doc.find("<w:drawing>").unwrap();
            let start = doc[..image].rfind("<w:tc>").unwrap();
            assert!(doc[start..image].contains("w:gridSpan w:val=\"2\""));
            assert!(
                !doc[start..image].contains("w:vMerge"),
                "the physical figure is a horizontal spanning cell"
            );
            assert!(doc.contains("w:textDirection w:val=\"tbRl\""));
            assert!(!doc.contains("原本2ページの画像"));
        }
    }

    /// Every paragraph of the document, tables included: (properties, text).
    fn all_paragraphs(doc: &str) -> Vec<(String, String)> {
        doc.split("</w:p>")
            .filter_map(|p| {
                let p = &p[p.rfind("<w:p>").or_else(|| p.rfind("<w:p "))?..];
                let props = p
                    .split_once("<w:pPr>")
                    .and_then(|(_, r)| r.split_once("</w:pPr>"))
                    .map_or(String::new(), |(r, _)| r.to_string());
                let text = p
                    .split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>();
                Some((props, text))
            })
            .collect()
    }

    #[test]
    fn blanks_printed_inside_a_line_are_kept() {
        let text = |pdf: &[u8]| {
            all_paragraphs(&xml(&crate::convert(pdf, &[]).unwrap()))
                .into_iter()
                .map(|(_, t)| t)
                .collect::<Vec<_>>()
        };
        let has = |ps: &[String], s: &str| ps.iter().any(|p| p.contains(s));
        // case-03 p2: 「…十人未満の場合」 and 「十人」 one em apart in a 新旧 cell.
        let ps = text(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"));
        assert!(has(&ps, "十人未満の場合　十人"), "{ps:?}");
        assert!(has(&ps, "五百人以上の場合　五百人"));
        // case-01 p3: a range of items and its 「（略）」.
        let ps = text(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"));
        assert!(has(&ps, "二〜十四　（略）"));
        assert!(!has(&ps, "二〜十四（略）"));
        // case-11 p6: a one-letter note label and a one-letter word, then the
        // sideways 「kHz」: the label's blank is measured along the line.
        let ps = text(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"));
        assert!(has(&ps, "注　九kHz以上"));
        // case-17 p2: 「（資　産　の　部）」 and 「（負　債　の　部）」 spread
        // one letter per Word, one character apart inside tight brackets
        // (16pt from letter to letter in 8pt type; D21). 「（純資産の部）」
        // is spread half a character apart and keeps no blank.
        let ps = text(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"));
        assert!(has(&ps, "（資　産　の　部）"));
        assert!(has(&ps, "（負　債　の　部）"));
        assert!(has(&ps, "（純資産の部）"));
        // A blank is as wide as printed, in whole characters of the line's
        // pitch. case-06 p2 附則第一条五: the law number to be given later.
        let ps = text(include_bytes!("../../kanpo-parser/tests/data/workbook/case-06.pdf"));
        assert!(has(&ps, "（令和八年法律第　　　号）の施行の日の属する年の翌年"));
        assert!(!has(&ps, "法律第　号"));
    }

    #[test]
    fn a_line_set_toward_the_foot_is_aligned_to_the_end() {
        // case-12 p3: two ministers end two em above the foot of the column,
        // where the full lines of the same page end.
        let ps = all_paragraphs(&xml(&crate::convert(
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf"),
            &[],
        )
        .unwrap()));
        for name in ["総務大臣　林　　芳正", "内閣総理大臣　高市　早苗"] {
            let (props, _) = ps.iter().rev().find(|(_, t)| t == name).unwrap();
            assert!(props.contains("<w:jc w:val=\"right\" />"), "{name}: {props}");
            assert!(props.contains("w:right=\"320\""), "{name}: {props}");
        }
        // No provision is pushed to the end.
        assert!(ps
            .iter()
            .filter(|(p, _)| p.contains("<w:jc w:val=\"right\" />") && p.contains("<w:ind "))
            .all(|(_, t)| t.contains("大臣")));
    }

    #[test]
    fn a_one_glyph_wrap_line_gives_the_continuation_indent() {
        // case-08 p4: 「六　恩給法…公的年金」 wraps onto 「等」 alone, one em
        // below the label like the other items.
        let ps = all_paragraphs(&xml(&crate::convert(
            include_bytes!("../../kanpo-parser/tests/data/workbook/case-08.pdf"),
            &[],
        )
        .unwrap()));
        let (props, _) = ps.iter().find(|(_, t)| t.starts_with("六　恩給法")).unwrap();
        assert!(props.contains("w:left=\"320\"") && props.contains("w:hanging=\"160\""), "{props}");
    }

    /// The original prints a note as the last, full-width row inside the
    /// frame of a comparison table (case 02 p10, twice; case 04 p8, a rotated
    /// page). Word keeps it there: the table's last row is one cell across
    /// both fields, and no paragraph after the table repeats it.
    #[test]
    fn a_note_row_inside_the_frame_stays_the_comparison_tables_last_row() {
        let text = |s: &str| {
            s.split("<w:t xml:space=\"preserve\">")
                .skip(1)
                .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                .collect::<String>()
        };
        for (pdf, notes) in [
            (&include_bytes!("../../kanpo-parser/tests/data/workbook/case-02.pdf")[..], 2),
            (&include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf")[..], 1),
        ] {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let body = doc.split_once("<w:body>").unwrap().1;
            // Top-level tables: comparison tables whose last row spans both fields.
            let mut found = 0;
            let mut depth = 0;
            let mut start = 0;
            let mut i = 0;
            while i < body.len() {
                if body[i..].starts_with("<w:tbl>") {
                    if depth == 0 {
                        start = i;
                    }
                    depth += 1;
                } else if body[i..].starts_with("</w:tbl>") {
                    depth -= 1;
                    if depth == 0 {
                        let table = &body[start..i];
                        let last = table.rsplit("<w:tr>").next().unwrap();
                        if !last.contains("<w:tbl>") && last.contains("<w:gridSpan w:val=\"2\" />") {
                            let note = text(last);
                            assert!(note.starts_with("備考"), "{note}");
                            let after = &body[i..];
                            let next = after.split("</w:p>").find(|p| !text(p).is_empty()).map(text).unwrap_or_default();
                            assert!(!next.contains(&note), "the note is not repeated after the table: {next}");
                            found += 1;
                        }
                    }
                }
                i += body[i..].chars().next().unwrap().len_utf8();
            }
            assert_eq!(found, notes);
            assert!(!body.split("</w:tbl>").last().unwrap().contains("備考"));
        }
    }

    #[test]
    fn a_note_on_a_turned_page_ends_one_character_before_the_frame_the_foot_rule_fixes() {
        let right = |ppr: &str, twips: i32| {
            ppr.contains("<w:jc w:val=\"right\" />") && ppr.contains(&format!("w:right=\"{twips}\""))
        };
        // case-10-listed-2 p1 is shown turned a quarter: the paper's foot
        // rule runs down its right side at x 793, so the body frame ends at
        // 788.8. No body line reaches it; 「（傍線部分は改正部分）」 ends at
        // 780.8, one em before it, 79 em below the column top.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"));
        let notes = ps.iter().filter(|p| p.1 == "（傍線部分は改正部分）").collect::<Vec<_>>();
        assert_eq!(notes.len(), 1);
        assert!(right(&notes[0].0, 160), "{}", notes[0].0);
        // The lines above it stay provisions set from the column top.
        let article = ps.iter().find(|p| p.1.starts_with("第一条")).unwrap();
        assert!(article.0.contains("w:left=\"160\"") && !article.0.contains("w:jc"), "{}", article.0);
        // case-17 p2–13 are turned too, set in two columns: each
        // 「（単位：百万円）」 still ends one em before the end of its own
        // column, and a line of the left column is not measured from the
        // paper's frame. Three of them share the line of their 「第１号様式」
        // heading: they follow it after a tab, the right tab stop one em
        // before the end of the landscape text area (16838 − 2 × 1701).
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"));
        let units = ps.iter().filter(|p| p.1 == "（単位：百万円）").collect::<Vec<_>>();
        assert_eq!(units.len(), 12);
        assert!(units.iter().all(|p| right(&p.0, 160)), "{units:?}");
        let headed = ps.iter().filter(|p| p.1.starts_with('第') && p.1.ends_with("（単位：百万円）")).collect::<Vec<_>>();
        assert_eq!(headed.len(), 3, "{headed:?}");
        let stop = format!("<w:tab w:val=\"right\" w:pos=\"{}\" />", 16838 - 2 * 1701 - 160);
        assert!(headed.iter().all(|p| p.0.contains(&stop) && !p.0.contains("w:jc")), "{headed:?}");
    }

    #[test]
    fn headings_in_the_middle_of_a_list_without_rules_are_centred_and_its_unit_stands_under_its_heading() {
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        // case-10-listed-2 p1: 「第11部　追補　⑺」 (144 pt) and 「内　用　薬」
        // (120 pt) stand 100.2 pt and 112.2 pt from the top of the column and
        // 100.0 pt and 112.0 pt from its end: two lengths about one middle.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"));
        for head in ["第11部追補（７）", "内用薬", "注射薬", "外用薬"] {
            let found = ps.iter().filter(|p| compact(&p.1) == head).collect::<Vec<_>>();
            assert_eq!(found.len(), 1, "{head}");
            assert!(found[0].0.contains("<w:jc w:val=\"center\" />") && !found[0].0.contains("<w:ind "), "{head}: {}", found[0].0);
        }
        // 「円」 stands under the end of the heading row 「品　名　規　格　単
        // 位　薬　価」, which reaches the end of the column: 10 pt (1.22 em)
        // before it in the first and third list, at it in the second. The
        // heading's 「薬　価」 ends at the end of Word's column too, on the
        // price column's tab stop (D25), so the unit is set that far before
        // the end: across 「薬」 and the blank after it, and under 「価」.
        let mut units = vec![];
        for (i, p) in ps.iter().enumerate().filter(|(_, p)| p.1 == "円") {
            let heading = &ps[i - 1];
            assert_eq!(compact(&heading.1), "品名規格単位薬価");
            assert!(heading.0.contains("w:left=\"800\"") && !heading.0.contains("w:jc"), "{}", heading.0);
            assert!(heading.0.contains("<w:tab w:val=\"right\" w:pos=\"6498\" />"), "{}", heading.0);
            assert!(p.0.contains("<w:jc w:val=\"right\" />"), "{}", p.0);
            let right = p.0.split_once("w:right=\"").and_then(|(_, v)| v.split('"').next()).and_then(|v| v.parse::<i32>().ok());
            units.push(right);
        }
        assert_eq!(units, [Some(196), Some(0), Some(196)]);
        // The rows of the list keep their indents from the column top.
        let mark = ps.iter().find(|p| p.1 == "（あ）").unwrap();
        assert!(mark.0.contains("w:left=\"960\"") && !mark.0.contains("w:jc"), "{}", mark.0);
        // 20260929h01797 p5: the one-line items 「（ii）」 and 「（viii）」 end
        // as far from the end of their column as they start from its top,
        // where the other items of the list start too: they are items at an
        // indent, not centred.
        let ps = placed(include_bytes!(
            "../../kanpo-parser/tests/archive/pages/20260929h01797/20260929h017970005.pdf"
        ));
        let items = ps
            .iter()
            .filter(|p| p.1.starts_with("（ii）　歯科用アマルガムの使用を最小限") || p.1.starts_with("（viii）"))
            .collect::<Vec<_>>();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|p| !p.0.contains("w:jc")), "{items:?}");
    }

    #[test]
    fn heads_of_the_contents_keep_their_two_and_a_half_character_indent() {
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        // case-10-listed-1 p1: 「〔法規的告示〕」 (70 pt) and 「〔公　告〕」 (60 pt),
        // in 10 pt type among 9 pt entries, both start 25 pt below the top of
        // the tier.
        let ps = placed(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf"));
        for head in ["〔法規的告示〕", "〔公告〕"] {
            let found = ps.iter().filter(|p| compact(&p.1) == head).collect::<Vec<_>>();
            assert_eq!(found.len(), 1, "{head}");
            assert!(
                found[0].0.contains("<w:ind w:left=\"500\" w:right=\"0\" />") && !found[0].0.contains("w:jc"),
                "{head}: {}",
                found[0].0
            );
        }
        // The entries and the smaller heads keep the em grid of the tier.
        let head = ps.iter().find(|p| p.1 == "諸事項").unwrap();
        assert!(head.0.contains("<w:ind w:left=\"720\" w:right=\"0\" />"), "{}", head.0);
        let office = ps.iter().find(|p| p.1 == "官庁").unwrap();
        assert!(!office.0.contains("<w:ind ") && !office.0.contains("w:jc"), "{}", office.0);
    }

    /// The top-level paragraphs of a document in order, empty ones included.
    fn top_level_paragraphs(doc: &str) -> Vec<String> {
        let mut outside = String::new();
        let mut rest = doc.split_once("<w:body>").unwrap().1;
        while let Some(start) = rest.find("<w:tbl>") {
            outside.push_str(&rest[..start]);
            // Skip the table with the tables nested in it.
            let (mut depth, mut i) = (0, start);
            loop {
                if rest[i..].starts_with("<w:tbl>") {
                    depth += 1;
                } else if rest[i..].starts_with("</w:tbl>") {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                i += rest[i..].chars().next().unwrap().len_utf8();
            }
            rest = &rest[i + "</w:tbl>".len()..];
        }
        outside.push_str(rest);
        let mut paragraphs = outside
            .split("</w:p>")
            .map(|p| {
                p.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .filter_map(|s| s.split_once("</w:t>").map(|(s, _)| s))
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        // What follows the last paragraph is the section, not a paragraph.
        paragraphs.pop();
        paragraphs
    }

    #[test]
    fn notices_set_on_the_next_line_follow_without_an_empty_paragraph() {
        // Audit 3-b N3・N10: the writer put an empty paragraph before every
        // article. The page sets the contents entries of a listed page one
        // line pitch apart (13.6pt), and a notice on the line after the end
        // of the notice before it (10.9pt), with no blank line.
        let paragraphs = |pdf: &[u8]| top_level_paragraphs(&xml(&crate::convert(pdf, &[]).unwrap()));
        let at = |ps: &[String], prefix: &str| {
            ps.iter().position(|p| p.starts_with(prefix)).unwrap_or_else(|| panic!("{prefix}: {ps:?}"))
        };
        let listed1 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-1.pdf"));
        let first = at(&listed1, "〇使用薬剤の薬価");
        // The heading stands a blank line above the first entry on the page.
        assert_eq!(listed1[first - 1], "");
        assert!(listed1[first + 1].starts_with("〇療担規則及び薬担規則"), "{:?}", &listed1[first..first + 3]);
        let third = at(&listed1, "〇厚生労働大臣が定める傷病名");
        assert!(listed1[third - 1].starts_with("（同三七四）"), "{:?}", listed1[third - 1]);
        // The body of the page starts a new tier: the empty paragraph stays.
        let body = at(&listed1, "法規的告示");
        assert_eq!(listed1[body - 1], "");
        let listed3 = paragraphs(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf"));
        let notice = at(&listed3, "〇厚生労働省告示第三百七十四号");
        assert_eq!(listed3[notice - 1], "この告示は、令和八年十月十四日から適用する。");
    }

    #[test]
    fn a_new_article_mark_stands_level_with_the_article_not_with_its_caption() {
        // Audit 3-a row 2: the page sets 「（新設）」 on the printed line of the
        // facing article 「第一条の二の三」, one line (12.29pt) after the line of
        // its caption. Word starts both cells at the row's top, so the mark
        // takes the printed distance as space before it.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"), &[]).unwrap());
        let before = |p: &str| {
            p.split_once("<w:spacing w:before=\"").and_then(|(_, s)| s.split_once('"')).map(|(n, _)| n.parse::<u32>().unwrap())
        };
        let row = doc
            .split("<w:tr>")
            .find(|r| r.contains("（都道府県による非常災害廃棄物の処理に関する協定において定める事項）"))
            .unwrap();
        let cells = row.split("<w:tc>").skip(1).collect::<Vec<_>>();
        let [after, mark] = cells[..] else { panic!("{} cells", cells.len()) };
        // The caption starts its cell at the top of the row.
        assert_eq!(before(after.split("</w:p>").next().unwrap()), None);
        assert!(mark.contains("（新設）"));
        let space = before(mark.split("</w:p>").next().unwrap()).expect("space before the mark");
        assert!((236..=256).contains(&space), "{space} twips");
        // A mark printed level with the first line of the facing cell (the
        // new item 「一の二」) starts at the top like it.
        let row = doc.split("<w:tr>").find(|r| r.contains("法第六条の二第三項前段に")).unwrap();
        assert!(row.contains("（新設）"));
        assert!(row.split("<w:tc>").skip(1).all(|c| before(c.split("</w:p>").next().unwrap()).is_none()));
    }

    /// The paragraphs of `doc` as (properties, runs), a run being its text
    /// and whether it is underlined, with neighbours of one style joined.
    fn underlined_runs(doc: &str) -> Vec<(String, Vec<(String, bool)>)> {
        doc.split("</w:p>")
            .filter_map(|p| {
                let p = &p[p.rfind("<w:p>").or_else(|| p.rfind("<w:p "))?..];
                let props = p.split_once("<w:pPr>").and_then(|(_, r)| r.split_once("</w:pPr>")).map_or(String::new(), |(r, _)| r.to_string());
                let mut runs: Vec<(String, bool)> = vec![];
                for r in p.split("<w:r>").skip(1) {
                    let text = xml_text(r);
                    let underlined = r.contains("<w:u w:val=\"single\"");
                    match runs.last_mut().filter(|l| l.1 == underlined) {
                        Some(last) => last.0.push_str(&text),
                        None => runs.push((text, underlined)),
                    }
                }
                Some((props, runs))
            })
            .collect()
    }

    #[test]
    fn items_and_formulas_inside_a_cell_keep_their_printed_indents() {
        // Audit 4-b row 7 (case 11 pp.3-9): in the value cells of the nested
        // tables the items 「１　…」「２　…」 start at the cell's inset (207.1pt)
        // and wrap one character in (215.1pt); the formulas and their
        // 「Δfは、…」 lines start one character in (255.2 against 247.1pt).
        // Their lines hold 「MHz」「kHz」 set across one em, which the parser
        // lists after the other Words of the line.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        let paragraphs = all_paragraphs(&doc);
        let with = |head: &str| paragraphs.iter().filter(|(_, t)| t.starts_with(head)).map(|(p, _)| p.as_str()).collect::<Vec<_>>();
        let hanging = "<w:ind w:left=\"160\" w:right=\"0\" w:hanging=\"160\" />";
        for (head, cells) in [("１　七一五MHzを超え七一八MHz以下", 10), ("１　一、九二〇MHzを超え", 1), ("２　１に掲げる以外のもの", 11)] {
            let found = with(head);
            assert_eq!(found.len(), cells, "{head}");
            assert!(found.iter().all(|p| p.contains(hanging)), "{head}: {found:?}");
        }
        for head in ["27.5−（31／100）", "−3.5−（３／50）", "−6.5−（７／50）", "−27.5−（３／100）"] {
            let found = with(head);
            assert_eq!(found.len(), 1, "{head}");
            assert!(found[0].contains("<w:ind w:left=\"160\" w:right=\"0\" />"), "{head}: {found:?}");
        }
        let notes = with("Δfは、離調周波数");
        assert_eq!(notes.len(), 4);
        assert!(notes.iter().all(|p| p.contains("<w:ind w:left=\"0\" w:right=\"0\" w:firstLine=\"160\" />")), "{notes:?}");
    }

    #[test]
    fn a_label_filling_its_cell_and_a_heading_beside_a_table_keep_their_indents() {
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"), &[]).unwrap());
        let paragraphs = all_paragraphs(&doc);
        // Audit 4-c row 1 (p.10): 「剰余金の配当」 fills its cell from one
        // character in (79.0 to 127.0 in a cell ending at 128.5), level with
        // 「新株の発行」 (79.0 to 119.0) above it.
        let labels = paragraphs.iter().filter(|(_, t)| t == "剰余金の配当").collect::<Vec<_>>();
        assert_eq!(labels.len(), 1);
        assert!(labels.iter().all(|(p, _)| p.contains("<w:ind w:left=\"160\" w:right=\"0\" />") && !p.contains("<w:jc ")), "{labels:?}");
        // Audit 4-c row 2 (p.12): 「⑵　連結損益計算書」 heads the second 段
        // under the end of the first statement, one character in (437.0, the
        // 段 starting at 429.0) like 「⑴　連結貸借対照表」 in the first; the
        // tables of the two 段 show them side by side. The unit line under
        // it still ends one character before the end of its 段.
        for head in ["（１）　連結貸借対照表", "（２）　連結損益計算書"] {
            let found = paragraphs.iter().filter(|(_, t)| t == head).collect::<Vec<_>>();
            assert!(!found.is_empty(), "{head}");
            assert!(found.iter().all(|(p, _)| p.contains("<w:ind w:left=\"320\" w:right=\"0\" w:hanging=\"160\" />")), "{head}: {found:?}");
        }
        let at = paragraphs.iter().position(|(_, t)| t == "（２）　連結損益計算書").unwrap();
        let unit = paragraphs[at..].iter().find(|(_, t)| t == "（単位：百万円）").unwrap();
        assert!(unit.0.contains("<w:jc w:val=\"right\" />") && unit.0.contains("<w:ind w:left=\"0\" w:right=\"160\" />"), "{unit:?}");
    }

    #[test]
    fn captions_stand_where_the_page_sets_them_in_their_cells() {
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"), &[]).unwrap());
        // The caption cells holding exactly `label`: (cell properties,
        // paragraph properties).
        let captions = |label: &str| {
            doc.match_indices(&format!(">{label}<"))
                .map(|(at, _)| &doc[doc[..at].rfind("<w:tc>").unwrap()..at])
                .filter(|c| c.contains("<w:keepLines />") && c.matches("<w:p ").count() == 1)
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
        };
        // Audit 4-c row 5 (pp.5, 10, 11): the page sets these captions at
        // the top left of their cells. 「資本金」 wraps after two characters
        // in a cell of two (lead 2pt, 「金」 leaves 10pt), 「評価・換算差額
        // 等」 wraps onto 「等」, 「目的使用」 leaves 12pt after a lead of 4pt.
        for (label, cells) in [("評価・換算差額等", 2), ("資本金", 2), ("目的使用", 1), ("その他", 1), ("区分", 1)] {
            let found = captions(label);
            assert_eq!(found.len(), cells, "{label}");
            assert!(found.iter().all(|c| c.contains("<w:jc w:val=\"left\" />")), "{label}: {found:?}");
        }
        // 「資本金」 spans three caption rows and stands at their top.
        assert!(captions("資本金").iter().all(|c| c.contains("<w:vAlign w:val=\"top\" />")));
        // A caption printed in the middle of its cell stays there.
        let centred = captions("その他利益剰余金");
        assert_eq!(centred.len(), 1);
        assert!(centred[0].contains("<w:jc w:val=\"center\" />"), "{centred:?}");
        // Audit 4-c row 6 (p.12): both statements print 「科目」「調整額」
        // 「合計」 in the middle of a caption row three lines tall, across and
        // along. The second statement continues over the 段 and the page
        // from a fragment with ruled rows.
        for label in ["調整額", "合計"] {
            let cells = doc
                .match_indices(&format!(">{label}<"))
                .map(|(at, _)| &doc[doc[..at].rfind("<w:tc>").unwrap()..at])
                .filter(|c| c.matches("<w:p ").count() == 1 && c.contains("<w:keepNext />"))
                .collect::<Vec<_>>();
            assert_eq!(cells.len(), 2, "{label}");
            assert!(
                cells.iter().all(|c| c.contains("<w:jc w:val=\"center\" />") && c.contains("<w:vAlign w:val=\"center\" />")),
                "{label}: {cells:?}"
            );
        }
    }

    #[test]
    fn a_table_set_inside_its_column_keeps_its_indent_and_its_text_clear_of_the_rules() {
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        // Audit 4-b row 9 (pp.2-9): the tables of ⑴ and ⑵ start at 99.2pt
        // and tables 3 and 4 at 90.8pt in a column that starts at 75.1pt:
        // three and two characters in, on both sides of the comparison.
        // The dashed frames around the tables of ⑴, ⑵ and 3 stand two
        // points outside them (audit 5-b row 2) and carry the indent.
        let indents = |w: u32| doc.matches(&format!("<w:tblInd w:w=\"{w}\" w:type=\"dxa\" />")).count();
        assert_eq!((indents(440), indents(280), indents(320)), (4, 2, 2));
        assert_eq!(doc.matches("<w:tblInd ").count(), 8);
        // Audit 4-b row 8 (pp.5-9): the text of table 4 stands 4pt from its
        // rules like that of the other tables. One line of it opens with a
        // bracket set half a character back (「（四七〇MHz…」 at 91.1pt in a
        // cell starting at 90.8pt), which is not the cell's inset.
        let margins = doc
            .split("<w:tblCellMar>")
            .skip(1)
            .map(|m| m.split_once("<w:left w:w=\"").unwrap().1.split('"').next().unwrap().parse::<u32>().unwrap())
            .collect::<Vec<_>>();
        // The six frames keep two points; a table whose columns would lose
        // a character of their lines with four points keeps what they
        // leave; table 4 keeps the page's four points on both sides.
        assert_eq!(margins.len(), 14);
        assert_eq!(margins.iter().filter(|m| **m == 40).count(), 6, "{margins:?}");
        assert!(margins.iter().all(|m| (30..=80).contains(m)), "{margins:?}");
        assert_eq!(margins[12..], [72, 72], "{margins:?}");
    }

    #[test]
    fn blanks_between_one_cell_words_follow_the_line_and_take_its_underline() {
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-2.pdf"), &[]).unwrap());
        let paragraphs = underlined_runs(&doc);
        let runs = |head: &str| {
            paragraphs.iter().filter(|(_, r)| r.first().is_some_and(|r| r.0.starts_with(head))).map(|(_, r)| r.clone()).collect::<Vec<_>>()
        };
        // Audit 4-b row 5: 「第11部」「追」「補」「⑺」 stand four characters
        // apart (199.3 to 231.3, 239.3 to 271.3, 279.3 to 311.3) over one
        // rule from 175.3 to 319.3.
        assert_eq!(runs("第11部"), [vec![("第11部　　　　追　　　　補　　　　（７）".to_string(), true)]]);
        assert_eq!(runs("内"), [vec![("内　　　　用　　　　薬".to_string(), true)]]);
        // Audit 4-b row 6: the rule runs from 「品」 to 「名」 (115.3 to 235.3)
        // and from 「規」 to 「位」 (283.3 to 363.3), with none between 「名」 and
        // 「規」 or before 「薬」. The heading's groups end where the columns
        // under them do, so the blanks between them are the columns' tabs
        // (D25).
        let heads = runs("品");
        assert_eq!(heads.len(), 3);
        for head in heads {
            assert_eq!(
                head,
                [
                    ("品　　　　名".to_string(), true),
                    ("\t".to_string(), false),
                    ("規　　格　　単　　位".to_string(), true),
                    ("\t".to_string(), false),
                    ("薬　価".to_string(), true),
                ]
            );
        }
    }

    #[test]
    fn comparison_rows_get_a_rule_only_where_the_page_draws_one_across_the_field() {
        // Audit 4-b rows 3 and 4, audit 4-a row 3. The rows of the outermost
        // table as the `tcPr` of their cells and their text; nested tables
        // are skipped.
        let rows = |pdf: &[u8], mark: &str| {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            let table = doc.split("<w:body>").nth(1).unwrap();
            let mut rows: Vec<(Vec<String>, String)> = vec![];
            let (mut depth, mut tables, mut found) = (0, 0, 0);
            let mut rest = table;
            while let Some(i) = rest.find('<') {
                rest = &rest[i..];
                let tag = &rest[..rest.find('>').unwrap() + 1];
                match tag {
                    "<w:tbl>" => {
                        depth += 1;
                        tables += usize::from(depth == 1);
                    }
                    "</w:tbl>" => depth -= 1,
                    "<w:tr>" if depth == 1 => rows.push((vec![], format!("{tables}:"))),
                    "<w:tc>" if depth == 1 => {
                        let pr = rest.split("</w:tcPr>").next().unwrap().to_owned();
                        rows.last_mut().unwrap().0.push(pr);
                    }
                    _ => {}
                }
                rest = &rest[tag.len()..];
                if tag.starts_with("<w:t ") || tag == "<w:t>" {
                    let text = rest.split("</w:t>").next().unwrap();
                    if depth == 1 {
                        rows.last_mut().unwrap().1.push_str(text);
                    }
                    if text.contains(mark) {
                        found = tables;
                    }
                }
            }
            assert!(found > 0, "{mark}");
            let prefix = format!("{found}:");
            rows.into_iter()
                .filter_map(|(cells, text)| text.strip_prefix(&prefix).map(|t| (cells, t.to_owned())))
                .collect::<Vec<_>>()
        };
        let nil = |row: &(Vec<String>, String), side: &str| {
            row.0.len() == 2 && row.0.iter().all(|c| c.contains(&format!("<w:{side} w:val=\"nil\"")))
        };
        let open = |rows: &[(Vec<String>, String)], i: usize, what: &str| {
            assert!(nil(&rows[i - 1], "bottom") && nil(&rows[i], "top"), "no rule above {what}: {:?} / {:?}", rows[i - 1].0, rows[i].0);
        };
        let ruled = |rows: &[(Vec<String>, String)], i: usize, what: &str| {
            assert!(!nil(&rows[i - 1], "bottom") && !nil(&rows[i], "top"), "{what} stays");
        };
        let at = |rows: &[(Vec<String>, String)], start: &str| {
            rows.iter().position(|r| r.1.starts_with(start)).unwrap_or_else(|| panic!("{start}"))
        };

        // case-11 p2–p9: ⑴ and ⑵ and items 2, 3, 4 each stand in a dashed
        // frame inside their field (y 97..421; the divider runs at y 425),
        // the last 改正後 line of item 2 sets 「MHz」 sideways, and 改正前
        // of item 4 ends on p6 beside a 改正後 column that is all one table.
        // The page draws no solid line across a field there.
        let no11 = rows(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), "一ミリワットを〇デシベルとしたデシベル表");
        assert_eq!(no11.len(), 9, "{:?}", no11.iter().map(|r| &r.1).collect::<Vec<_>>());
        ruled(&no11, 1, "the rule under the labels");
        for (i, row) in no11.iter().enumerate().take(8).skip(2) {
            open(&no11, i, &row.1.chars().take(12).collect::<String>());
        }
        assert!(no11[7].1.starts_with("［二\u{3000}略］"), "{}", no11[7].1);
        assert!(no11[8].1.starts_with("備考") && !nil(&no11[7], "bottom"), "the rule above 備考 stays");

        // case-09 第二条 (p2–p5): the lines before 「［ロ〜ニ　略］」 and
        // 「［二　略］」 set 「MHz」 sideways, the line before 「［（２）　略］」
        // holds an exponent, and 「３　携帯移動地球局…」 opens a page of
        // vertical text after a page of horizontal text. The page rules none
        // of the four.
        let no09 = rows(include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf"), "［ロ〜ニ\u{3000}略］");
        ruled(&no09, 1, "the rule under the labels");
        for start in ["［ロ〜ニ\u{3000}略］", "［二\u{3000}略］", "［（２）\u{3000}略］", "３\u{3000}携帯移動地球局"] {
            open(&no09, at(&no09, start), start);
        }
        let note = at(&no09, "備考");
        assert!(!nil(&no09[note - 1], "bottom"), "the rule above 備考 stays");

        // Audit 4-a row 3, case-04 p8: the writer cuts one comparison row
        // around its nested tables. The page draws nothing between the
        // tables' own bottom edge (y 514.7) and 「［注１〜４　略］」; its next
        // rule across the cell (y 531.9) stands above 「備考」.
        let no04 = rows(include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf"), "［注１〜４\u{3000}略］");
        let notes = at(&no04, "［注１〜４\u{3000}略］");
        ruled(&no04, 1, "the rule under the labels");
        open(&no04, notes, "［注１〜４　略］");
        assert!(no04[notes + 1].1.starts_with("備考") && !nil(&no04[notes], "bottom"), "the rule above 備考 stays");

        // A solid line the page draws inside each field stays a rule: the
        // box around 「（実施体制図）」 and the line across it above
        // 「（取組に関する情報を…）」 (20260918g002090045).
        let boxed = rows(
            include_bytes!("../../kanpo-parser/tests/archive/pages/20260918g00209/20260918g002090045.pdf"),
            "（実施体制図）",
        );
        for start in ["（実施体制図）", "（取組に関する情報を適切に管理するための体制の整備状況）"] {
            ruled(&boxed, at(&boxed, start), start);
        }
    }

    /// The grid of every table of the converted document, in document order.
    fn grids(pdf: &[u8]) -> Vec<Vec<usize>> {
        let doc = xml(&crate::convert(pdf, &[]).unwrap());
        doc.split("<w:tblGrid>")
            .skip(1)
            .map(|t| {
                t.split("</w:tblGrid>").next().unwrap().split("w:w=\"").skip(1).map(|w| w.split('"').next().unwrap().parse().unwrap()).collect()
            })
            .collect()
    }

    #[test]
    fn tables_set_in_vertical_writing_take_their_columns_from_the_rules_the_page_draws() {
        let count = |grids: &[Vec<usize>], grid: &[usize]| grids.iter().filter(|g| g.as_slice() == grid).count();
        // Audit 4-c row 4, case 13 pp13-16: the three 読替 tables draw their
        // column rules 87pt, 128pt and 128pt apart (y 69.5, 156.5, 284.5,
        // 412.5 in the upper tier, the same widths in the lower one).
        let case13 = grids(include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf"));
        // Two of them stand one character inside the text on both sides
        // (audit 5-b rows 4 and 5): the same shares of a narrower table.
        assert_eq!(count(&case13, &[2157, 3173, 3174]) + count(&case13, &[2076, 3054, 3054]), 3, "{case13:?}");
        assert_eq!(count(&case13, &[2834, 2835, 2835]), 0, "{case13:?}");
        // The boxes quoted inside its amendment sentences (pp8, 20) draw
        // theirs 112pt and 143pt apart.
        // A box broken at the foot of its tier is as long as its two
        // pieces (audit 5-c row 5): on p8 115.5pt before the break and
        // 27.5pt after it, on p20 19.5pt and 92pt, on p12 two boxes of
        // 104pt and 143pt.
        assert_eq!(count(&case13, &[3735, 4769]) + count(&case13, &[3718, 4786]), 8, "{case13:?}");
        assert_eq!(count(&case13, &[3581, 4923]), 2, "{case13:?}");
        // The cells of two boxes of p8 give no one set of column bounds:
        // these keep the equal split.
        assert_eq!(count(&case13, &[4252, 4252]), 2, "{case13:?}");
        // Case 14 pp9, 10, 12: rules 71pt, 112pt and 152pt apart in four
        // tables, 79pt, 112pt and 144pt in the one of p10.
        let case14 = grids(include_bytes!("../../kanpo-parser/tests/data/workbook/case-14.pdf"));
        // They stand two characters inside the text at their start and
        // one at their end (8024 of 8504 twips), in the same shares.
        assert_eq!(
            case14,
            [[1701, 2682, 3641], [1701, 2682, 3641], [1892, 2683, 3449], [1701, 2682, 3641], [1701, 2682, 3641]]
        );
        // Audit 4-c row 3, case 15 pp31-34: the two tables inside the
        // comparison cell draw their rules 112pt and 216pt apart on every
        // page they run over.
        let case15 = grids(include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf"));
        // A table the page sets in from its cell is narrower by that inset;
        // its columns keep the printed shares.
        let shares = |g: &Vec<usize>| g.len() == 2 && g[0] + g[1] < 4252 * 2 && (g[0] * 1000 / (g[0] + g[1])).abs_diff(341) <= 2;
        assert_eq!(case15.iter().filter(|g| shares(g)).count(), 2, "{case15:?}");
        assert!(!case15.iter().any(|g| g.len() == 2 && g[0] + g[1] < 4252 * 2 && g[0] == g[1]), "{case15:?}");
    }

    #[test]
    fn printed_shares_that_would_lengthen_a_table_set_narrower_than_the_page_keep_the_equal_split() {
        // The two tables inside the comparison cells draw their rules 104pt
        // and 224pt apart. Word gives them 201pt against the printed 328pt,
        // so the first column would hold seven characters to the line where
        // the page sets twelve: the rows would take 14 lines against the
        // 10 of equal columns, which still hold every printed line.
        let grids = grids(include_bytes!(
            "../../kanpo-parser/tests/data/source-outline-partial-claims/20260729g001690092.pdf"
        ));
        // (A table set in from its cell is narrower by that inset.)
        assert_eq!(grids.len(), 3, "{grids:?}");
        assert_eq!(grids[0], [4252, 4252]);
        assert!(grids[1..].iter().all(|g| g.len() == 2 && g[0] == g[1] && g[0] <= 2016), "{grids:?}");
    }

    #[test]
    fn a_digit_set_small_and_low_after_a_letter_is_a_word_subscript() {
        // 掲載3 p1: the page prints 「プロスタグランジンI₂製剤」 and 「H₂遮断剤」 in
        // both columns of the comparison, the digit at half size 0.38pt below
        // the letter's baseline. The subscript run follows its letter and
        // carries the letter's size, which Word scales for vertAlign itself.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-10-listed-3.pdf"), &[]).unwrap());
        let text = |r: &str| r.split_once("<w:t xml:space=\"preserve\">").and_then(|(_, t)| t.split_once("</w:t>")).map(|(t, _)| t.to_string());
        let runs = doc.split("</w:r>").collect::<Vec<_>>();
        let mut found = runs
            .windows(3)
            .filter(|w| w[1].contains("<w:vertAlign w:val=\"subscript\" />"))
            .map(|w| {
                assert!(w[1].contains("<w:sz w:val=\"16\" />"), "{}", w[1]);
                let before = text(w[0]).unwrap();
                let after = text(w[2]).unwrap();
                format!("{}[{}]{}", before.chars().last().unwrap(), text(w[1]).unwrap(), after.chars().take(3).collect::<String>())
            })
            .collect::<Vec<_>>();
        found.sort();
        assert_eq!(found, ["H[２]遮断剤", "H[２]遮断剤", "I[２]製剤、", "I[２]製剤、"]);
        assert!(!doc.contains("superscript"));
    }

    /// The tables of the converted document in document order: (width,
    /// indent, cell margin, grid).
    fn table_geometry(doc: &str) -> Vec<(usize, Option<usize>, Option<usize>, Vec<usize>)> {
        let number = |s: &str, key: &str| s.split_once(key).map(|(_, v)| v.split('"').next().unwrap().parse::<usize>().unwrap());
        doc.split("<w:tblPr>")
            .skip(1)
            .map(|t| {
                let (properties, rest) = t.split_once("</w:tblPr>").unwrap();
                let grid = rest.split_once("<w:tblGrid>").unwrap().1.split("</w:tblGrid>").next().unwrap();
                (
                    number(properties, "<w:tblW w:w=\"").unwrap(),
                    number(properties, "<w:tblInd w:w=\""),
                    properties.split_once("<w:tblCellMar>").and_then(|(_, m)| number(m, "<w:left w:w=\"")),
                    grid.split("w:w=\"").skip(1).map(|w| w.split('"').next().unwrap().parse().unwrap()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn tables_continued_onto_a_next_page_take_their_columns_from_the_rules_too() {
        // Audit 5-b row 1, case 11 pp2-9: the tables of ⑴ and ⑵ draw their
        // column rules at y 99.25, 171.25, 235.25, 291.25, 411.25 (23.1,
        // 20.5, 17.9, 38.5%), table 3 改正後 at 91.25, 147.25, 243.25,
        // 411.25, table 4 at 91.25, 203.25, 411.25 (35, 65%) on both
        // sides. The parser bounds the fragments cut at a page between
        // those rules and the dashed frame two points outside them.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        let tables = table_geometry(&doc);
        let count = |grid: &[usize]| tables.iter().filter(|t| t.3 == grid).count();
        // ⑴ and ⑵ 改正後 are twins: the same width and the same grid, with
        // 8, 7, 6 and 14 characters to the line as on the page.
        assert_eq!(count(&[1345, 1185, 1025, 2303]), 2, "{tables:?}");
        assert_eq!(count(&[1044, 1690, 3284]), 1, "{tables:?}");
        assert_eq!(count(&[2106, 3912]), 2, "{tables:?}");
        for equal in [[1409, 1410, 1409, 1410].as_slice(), &[1449, 1450, 1449, 1450], &[1986, 1986, 1986], &[3009, 3009]] {
            assert_eq!(count(equal), 0, "{tables:?}");
        }
        // The tables on the two sides of a comparison row are as wide.
        let widths = tables.iter().filter(|t| t.3.len() > 1 && t.0 < 6718).map(|t| t.0).collect::<Vec<_>>();
        assert_eq!(widths, [5858, 5858, 5858, 5858, 6018, 6018, 6018, 6018], "{tables:?}");
        // 「（−）五〇デシベル」 has its 9 characters in a column of 14.
        assert!((2303 - 2 * 31) / 160 >= 9);
    }

    #[test]
    fn a_nested_table_holds_the_characters_the_page_sets_to_the_line_and_stands_inside_its_cell() {
        // Audit 5-a rows 1 and 2, case 04 pp1-8: the 第３ table runs from
        // x 83.25 to 411.25 in a column whose text runs from 75.25 to
        // 419.25, one character in on both sides, with column rules at
        // 115.25, 179.25 and 243.25 and lines of 3, 7, 7 and 20 characters.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf"), &[]).unwrap());
        let nested = table_geometry(&doc).into_iter().filter(|t| t.3.len() == 4).collect::<Vec<_>>();
        assert_eq!(nested.len(), 2);
        for (width, indent, margin, grid) in nested {
            assert_eq!((width, indent), (6178, Some(160)));
            assert_eq!(grid, [545, 1185, 1185, 3263]);
            let margin = margin.unwrap();
            for (column, characters) in grid.iter().zip([3, 7, 7, 20]) {
                assert!((column - 2 * margin) / 160 >= characters, "{column} {margin} {characters}");
            }
        }
    }

    #[test]
    fn a_dashed_frame_stands_as_far_in_as_the_table_it_opens_with() {
        // Audit 5-b row 2, case 11 pp2-3: column text from 75.1pt, frame at
        // 97.2pt, table at 99.2pt. The frame is indented three characters
        // less two points, the table fills it, and the notes under the
        // table start level with the table.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        let tables = table_geometry(&doc);
        let frames = tables.iter().filter(|t| t.3.len() == 1).collect::<Vec<_>>();
        assert_eq!(frames.iter().map(|t| (t.0, t.1, t.2)).collect::<Vec<_>>(), [
            (5938, Some(440), Some(40)), (5938, Some(440), Some(40)), (5938, Some(440), Some(40)), (5938, Some(440), Some(40)),
            (6098, Some(280), Some(40)), (6098, Some(280), Some(40)),
        ]);
        // The tables inside have no indent of their own and fill the frame.
        for (at, t) in tables.iter().enumerate().filter(|(_, t)| t.3.len() == 1) {
            let inner = &tables[at + 1];
            assert_eq!((inner.0, inner.1), (t.0 - 80, None), "{tables:?}");
        }
        let note = doc.find(">注１　チャネル間隔が").unwrap();
        let paragraph = &doc[doc[..note].rfind("<w:p ").unwrap()..note];
        assert!(paragraph.contains("<w:ind w:left=\"320\" w:right=\"0\" w:hanging=\"320\" />"), "{paragraph}");
    }

    #[test]
    fn the_frame_under_a_table_runs_on_at_the_table_s_edges() {
        // Audit 5-b row 3, case 11 pp5-9, table 4 on both sides: the page
        // draws one straight dashed line beside the framed rows and the 注
        // (frame 88.5pt, table 91pt). The table is indented two characters
        // and ends one before the column; the 注 starts two characters in,
        // level with the table, where the frame stands. Audit 6-b row 3:
        // the page sets the 注 2.6pt inside the frame, so it moves two
        // points in at both sides and its borders stay at the table's
        // edges, two points out from its text.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        for note in [">注　七一〇<", ">注　九<"] {
            let at = doc.find(note).unwrap();
            let p = &doc[doc[..at].rfind("<w:p ").unwrap()..at];
            assert!(p.contains("<w:ind w:left=\"520\" w:right=\"200\" w:hanging=\"160\" />"), "{p}");
            assert!(p.contains("<w:left w:val=\"dashed\" w:space=\"2\""), "{p}");
            assert!(p.contains("<w:right w:val=\"dashed\" w:space=\"2\""), "{p}");
        }
        let framed = table_geometry(&doc).into_iter().filter(|t| t.3 == [2106, 3912]).map(|t| (t.0, t.1)).collect::<Vec<_>>();
        assert_eq!(framed, [(6018, Some(320)), (6018, Some(320))]);
    }

    #[test]
    fn tables_set_inside_their_text_are_indented_wherever_they_open() {
        // Audit 5-b row 4, case 12 p1: the table in body text runs from
        // 445.5 to 780.5pt where the text runs from 428.8 to 788.8pt: two
        // characters in at the start and one at the end.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-12.pdf"), &[]).unwrap());
        let tables = table_geometry(&doc).into_iter().map(|t| (t.0, t.1)).collect::<Vec<_>>();
        assert_eq!(tables, [(8024, Some(320))]);
        // Audit 5-b row 5, case 09 pp1-2: the 許容偏差 tables run from 83 to
        // 411pt in a column from 75.1 to 419.1pt. Their header is set on
        // the grid of the next page.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf"), &[]).unwrap());
        let nested = table_geometry(&doc).into_iter().filter(|t| t.3.len() >= 4 && t.0 < 6718).map(|t| (t.0, t.1)).collect::<Vec<_>>();
        assert_eq!(nested, [(6178, Some(160)), (6178, Some(160))]);
        // Audit 5-c row 4, case 15 pp32-34: both nested tables stand one
        // character inside the cell rule; the second one's first row goes
        // on over the page.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-15.pdf"), &[]).unwrap());
        let nested = table_geometry(&doc).into_iter().filter(|t| t.0 < 4252).map(|t| (t.0, t.1)).collect::<Vec<_>>();
        assert_eq!(nested, [(3712, Some(160)), (3712, Some(160))]);
        // A box that follows other text on its line stands where that text
        // ends, not inside its column (case 13 p8: the second box starts
        // 21pt below the end of the first, broken over from the line before).
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-13.pdf"), &[]).unwrap());
        assert!(table_geometry(&doc).iter().filter(|t| t.3.len() == 2).all(|t| t.1.is_none()));
    }

    #[test]
    fn a_caption_set_in_the_middle_between_its_neighbours_lines_is_centred_in_a_cut_table_too() {
        // Audit 5-b row 6, case 11 p2: 「三　周波数幅」 stands mid-height
        // between the two lines of the captions beside it in ⑴ and in ⑵
        // alike. The table of ⑵ goes on over the page with a cell merged
        // over the break.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-11.pdf"), &[]).unwrap());
        let cells = doc
            .match_indices(">三　周波数幅<")
            .map(|(at, _)| &doc[doc[..at].rfind("<w:tc>").unwrap()..at])
            .collect::<Vec<_>>();
        assert_eq!(cells.len(), 2);
        assert!(cells.iter().all(|c| c.contains("<w:vAlign w:val=\"center\" />")), "{cells:?}");
    }

    #[test]
    fn a_caption_that_fills_its_cell_is_set_as_the_captions_of_its_row_that_show_it() {
        // Audit 5-c row 1, case 17 pp5, 10, 11: every caption of these
        // tables starts at the top left of its cell; these fill theirs
        // from edge to edge (2pt or 4pt on both sides, like the captions
        // beside them that leave room after their lines).
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"), &[]).unwrap());
        let captions = |label: &str| {
            doc.match_indices(&format!(">{label}<"))
                .map(|(at, _)| &doc[doc[..at].rfind("<w:tc>").unwrap()..at])
                .filter(|c| c.contains("<w:keepLines />") && c.matches("<w:p ").count() == 1)
                .collect::<Vec<_>>()
        };
        for (label, cells) in [
            ("株主資本合計", 2),
            ("その他有価証券評価差額金", 2),
            ("評価・換算差額等合計", 1),
            ("その他資本剰余金", 1),
            ("為替換算調整勘定", 1),
            ("退職給付に係る調整累計額", 1),
            ("当期首残高", 1),
            ("当期増加額", 1),
            ("当期末残高", 1),
            ("計上理由及び算定方法", 1),
        ] {
            let found = captions(label);
            assert_eq!(found.len(), cells, "{label}");
            assert!(found.iter().all(|c| c.contains("<w:jc w:val=\"left\" />")), "{label}: {found:?}");
        }
        // 「その他利益剰余金」 over two columns stands 4pt in where the
        // captions of its row stand 2pt in: nothing shows it set from the
        // start, and it stays in the middle.
        let centred = captions("その他利益剰余金");
        assert_eq!(centred.len(), 1);
        assert!(centred[0].contains("<w:jc w:val=\"center\" />"), "{centred:?}");
    }

    #[test]
    fn a_table_whose_header_is_set_on_the_grid_of_its_next_page_holds_its_printed_lines() {
        // Case 09 pp2-3: the 許容偏差 tables on both sides of the comparison
        // go on over the page, and their header takes the grid of the next
        // page. The page prints lines of 12, 7, 7, 3 and 3 characters of 8pt
        // in 改正後 (「第四十九条の二／十三の七におい」) and of 12, 15, 4
        // and 4 in 改正前 (「第四十九条の二十三の七において」). Set one
        // character inside the cell, the 改正前 table in the printed shares
        // with Word's own margin held 10 and 13 in its first two columns.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-09.pdf"), &[]).unwrap());
        let nested = table_geometry(&doc).into_iter().filter(|t| t.3.len() >= 4 && t.0 < 6718).collect::<Vec<_>>();
        assert_eq!(nested.len(), 2, "{nested:?}");
        for ((width, indent, margin, grid), printed) in nested.iter().zip([&[12, 7, 7, 3, 3][..], &[12, 15, 4, 4]]) {
            assert_eq!((*width, *indent), (6178, Some(160)));
            assert_eq!(grid.len(), printed.len());
            let margin = margin.unwrap_or(108);
            for (column, characters) in grid.iter().zip(printed) {
                assert!((column - 2 * margin) / 160 >= *characters, "{grid:?} {margin} {printed:?}");
            }
        }
        // Audit 7-a row 1: in 改正後 the cells across the second and third
        // columns print 15 characters to the line (「第四十九条の二十三の八において」).
        let (_, _, margin, grid) = &nested[0];
        assert!((grid[1] + grid[2] - 2 * margin.unwrap_or(108)) / 160 >= 15, "{grid:?} {margin:?}");
    }

    #[test]
    fn columns_the_page_prints_alike_stay_alike_when_the_grid_is_fitted_to_the_lines() {
        // 20260724g001660033: two statement tables print a caption column,
        // nine amount columns 45pt wide and three 46pt wide. Fitted to the
        // longest printed line of each column, the amount columns of a
        // width keep one width: each takes the longest line of any of them.
        // The cell margin is not cut below a point and a half.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/archive/pages/20260724g00166/20260724g001660033.pdf"), &[]).unwrap());
        let tables = table_geometry(&doc);
        assert_eq!(tables.len(), 2, "{tables:?}");
        for (_, _, margin, grid) in &tables {
            assert_eq!(grid.len(), 14, "{grid:?}");
            assert!(grid[2..11].iter().all(|w| *w == grid[2]), "{grid:?}");
            assert!(grid[11..].iter().all(|w| w.abs_diff(grid[11]) <= 3), "{grid:?}");
            assert!(margin.is_some_and(|m| m >= 30), "{margin:?}");
        }
    }

    #[test]
    fn a_blank_in_a_vertical_line_is_underlined_only_where_the_side_rule_runs_across_it() {
        let runs_of = |pdf: &[u8]| underlined_runs(&xml(&crate::convert(pdf, &[]).unwrap())).into_iter().map(|p| p.1).collect::<Vec<_>>();
        // The last three runs of the paragraph that ends with `end`, each
        // as its last four characters and whether it is underlined.
        let tail = |all: &[Vec<(String, bool)>], end: &str| {
            let runs = all.iter().find(|r| r.iter().map(|r| r.0.as_str()).collect::<String>().ends_with(end)).unwrap_or_else(|| panic!("no paragraph ends with {end}"));
            runs[runs.len().saturating_sub(3)..]
                .iter()
                .map(|(t, u)| (t.chars().skip(t.chars().count().saturating_sub(4)).collect::<String>(), *u))
                .collect::<Vec<_>>()
        };
        // Audit 5-a row 3 (case 03 pp.2-3, 第十五条の四の六 第5項, 改正後): the
        // side rule, set with rule glyphs at the right of the line, ends
        // with 「…十人未満の場合」 (at 571.3) and starts again at 「十人」
        // (at 579.2), in all three items.
        let all = runs_of(include_bytes!("../../kanpo-parser/tests/data/workbook/case-03.pdf"));
        for (end, before, after) in [
            ("十人未満の場合　十人", "満の場合", "十人"),
            ("五百人未満の場合　出向先事業所被保険者数", "満の場合", "保険者数"),
            ("五百人以上の場合　五百人", "上の場合", "五百人"),
        ] {
            assert_eq!(tail(&all, end), [(before.to_string(), true), ("　".to_string(), false), (after.to_string(), true)], "{end}");
        }
        // Case 01 p2, 改正後 第一条の七の六: one rule runs from the article
        // name across the blank into its text (430.6 to 774.7).
        let all = runs_of(include_bytes!("../../kanpo-parser/tests/data/workbook/case-01.pdf"));
        let article = all.iter().find(|r| r[0].0.starts_with("第一条の七の六　令第四条第三号")).expect("the article name and its text are one run");
        assert_eq!((article.len(), article[0].1), (1, true), "{article:?}");
    }

    #[test]
    fn a_title_nine_characters_into_a_horizontal_form_keeps_its_indent() {
        // Audit 5-c row 6 (case 17): the 貸借対照表 title starts 72pt (nine
        // 8pt characters) right of its column on p2 and the 連結 title 64pt
        // (eight) on p6 and p12. The glyph boxes are 8.18pt tall, so nine
        // characters measure 8.8 boxes.
        let doc = xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-17.pdf"), &[]).unwrap());
        assert_eq!(indent_of(&doc, "第　　　期末（　　　年　　　月　　　日現在）貸借対照表"), Some((1600, 160, 16)));
        assert_eq!(indent_of(&doc, "第　　　期末（　　　年　　　月　　　日現在）連結貸借対照表"), Some((1440, 160, 16)));
    }

    #[test]
    fn a_caption_row_the_writer_supplies_is_bold_whatever_the_printed_captions_weigh() {
        // Audit 5-a row 5 (case 04, D4a): the page prints 「変　更　後」
        // 「変　更　前」 once, in the light face. The row the writer repeats
        // above the paired nested tables has no glyphs of its own.
        let runs = weighted_runs(&xml(&crate::convert(include_bytes!("../../kanpo-parser/tests/data/workbook/case-04.pdf"), &[]).unwrap()));
        let weights = |text: &str| runs.iter().filter(|(_, t)| t == text).map(|(b, _)| *b).collect::<Vec<_>>();
        assert_eq!(weights("変　　　　更　　　　後"), [false]);
        assert_eq!(weights("変　　　　更　　　　前"), [false]);
        assert_eq!(weights("変更後"), [true]);
        assert_eq!(weights("変更前"), [true]);
    }

    #[test]
    fn a_first_line_counted_in_its_own_type_keeps_its_depth_and_a_start_off_the_grid_takes_none() {
        let indent = |pdf: &[u8], start: &str| {
            let doc = xml(&crate::convert(pdf, &[]).unwrap());
            indent_of(&doc, start).map(|(left, hanging, _)| (left, hanging))
        };
        // 20260803h017600009: the signer 「関東財務局長　彦谷　直克」 stands
        // nine 8pt characters (72pt) into its column and is joined to the
        // 9pt heading after it. Its first line is nine 8pt characters in,
        // not nine of the heading's 9pt (81pt).
        let pdf = include_bytes!("../../kanpo-parser/tests/archive/pages/20260803h01760/20260803h017600009.pdf");
        assert_eq!(indent(pdf, "関東財務局長　彦谷　直克前払式"), Some((0, -1440)));
        // 20260903g001970080: the framed notice's lines start 4pt right of
        // the column top the page's other regions share; its centred title
        // 「緑の募金結果の公告」 stands 9.5 characters in, on no grid.
        let pdf = include_bytes!("../../kanpo-parser/tests/archive/pages/20260903g00197/20260903g001970080.pdf");
        assert_eq!(indent(pdf, "緑の募金結果の公告"), Some((0, 0)));
    }
}
