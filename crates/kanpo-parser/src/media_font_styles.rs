//! Native font identity, independently of the source point-size scope.
//! A line may have one size and several families (e.g. an article label).
use super::Binding;
use crate::media::{Document, Field};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Mincho,
    Gothic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Style {
    pub family: Option<Family>,
    pub bold: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StyleBinding {
    pub page: usize,
    pub words: Vec<usize>,
    pub glyphs: Vec<usize>,
    pub document: usize,
    pub field: Field,
    pub offset: usize,
    pub length: usize,
    pub text: String,
    pub style: Style,
}

fn named_style(name: &str) -> Option<Style> {
    // Family names are typographic evidence, never the body spelling or case.
    // A family is not a weight: Gothic alone never asserts bold.
    let name = name.to_ascii_lowercase();
    let family = match (name.contains("mincho"), name.contains("gothic")) {
        (true, false) => Some(Family::Mincho),
        (false, true) => Some(Family::Gothic),
        _ => None,
    };
    let bold = if name.contains("bold") {
        Some(true)
    } else if name.contains("regular") || name.contains("light") || name.contains("medium") {
        Some(false)
    } else {
        None
    };
    (family.is_some() || bold.is_some()).then_some(Style { family, bold })
}

/// The foundry's design weight written as `-W<n>` in the font name
/// (`DFHSGothicRPro6N-W5-Identity-V` is 5).
fn weight_class(name: &str) -> Option<u8> {
    name.split('-').find_map(|part| {
        let digits = part.strip_prefix('W')?;
        (!digits.is_empty() && digits.len() <= 2 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    })
}

/// The design weight of the body face: the lightest W-class the PDF draws
/// visible glyphs in. A PDF set in one W-class prints no heavier face.
fn body_weight(sources: &[kanpo_pdf::XObjectPageSources]) -> Option<u8> {
    let classes = sources
        .iter()
        .map(|s| s.page())
        .flat_map(|p| {
            p.glyphs
                .iter()
                .filter(|g| !g.invisible)
                .filter_map(|g| weight_class(&p.fonts.get(g.font)?.name))
        })
        .collect::<BTreeSet<_>>();
    classes.first().copied()
}

/// A face whose name gives no weight word is bold exactly when its design
/// weight is heavier than the body face's (the printed emphasis face).
fn glyph_style(name: &str, body: Option<u8>) -> Option<Style> {
    let named = named_style(name);
    let bold = named.and_then(|s| s.bold).or_else(|| Some(weight_class(name)? > body?));
    match (named, bold) {
        (None, None) => None,
        (named, bold) => Some(Style {
            family: named.and_then(|s| s.family),
            bold,
        }),
    }
}

fn uniform(page: &kanpo_pdf::Page, body: Option<u8>, glyphs: &[usize]) -> Option<Style> {
    let first = *glyphs.first()?;
    let style = |id: usize| {
        let g = page.glyphs.get(id)?;
        if g.invisible {
            return None;
        }
        glyph_style(&page.fonts.get(g.font)?.name, body)
    };
    let value = style(first)?;
    glyphs
        .iter()
        .all(|&id| style(id) == Some(value))
        .then_some(value)
}

pub(super) fn bind(
    base: &crate::Analysis,
    documents: &[Document],
    sources: &[kanpo_pdf::XObjectPageSources],
    sizes: &[Binding],
) -> Vec<StyleBinding> {
    let body = body_weight(sources);
    let fields = [Field::Paragraph, Field::After, Field::Before];
    let (streams, offsets) = crate::media::ruby::offsets(base);
    let values = fields.map(|f| {
        documents
            .iter()
            .map(|d| d.field_text(f))
            .collect::<Vec<_>>()
    });
    let occurrences = base
        .pages
        .iter()
        .zip(sources)
        .map(|(p, s)| crate::media::ruby::occurrences(p, s.page()))
        .collect::<Vec<_>>();
    let target = |field: Field, start: usize, text: &str| {
        let fi = fields.iter().position(|f| *f == field)?;
        let final_field = values[fi].concat();
        // The supplied size bindings already certified native positions. Keep
        // the same exact native-prefix proof for mixed-family word scopes.
        if streams[fi].is_empty()
            || !final_field.starts_with(&streams[fi])
            || final_field != crate::source_underlines::field_text(base, field)
        {
            return None;
        }

        let mut cursor = 0;
        let len = text.chars().count();
        for (document, value) in values[fi].iter().enumerate() {
            let end = cursor + value.chars().count();
            if cursor <= start
                && start < end
                && start.checked_add(len)? <= end
                && value
                    .chars()
                    .skip(start - cursor)
                    .take(len)
                    .collect::<String>()
                    == text
            {
                return Some((document, start - cursor));
            }
            cursor = end;
        }
        None
    };
    let mut out = Vec::new();
    let mut claimed = BTreeSet::new();
    let mut put = |b: StyleBinding| {
        let fi = fields.iter().position(|f| *f == b.field).unwrap();
        if b.length == 0
            || (b.offset..b.offset + b.length).any(|i| claimed.contains(&(b.document, fi, i)))
        {
            return;
        }
        claimed.extend((b.offset..b.offset + b.length).map(|i| (b.document, fi, i)));
        out.push(b);
    };
    for b in sizes {
        let Some(source) = sources.get(b.page) else {
            continue;
        };
        if let Some(style) = uniform(source.page(), body, &b.glyphs) {
            put(StyleBinding {
                page: b.page,
                words: b.words.clone(),
                glyphs: b.glyphs.clone(),
                document: b.document,
                field: b.field,
                offset: b.offset,
                length: b.length,
                text: b.text.clone(),
                style,
            });
            continue;
        }
        // The size scope may be mixed-family. Recover each complete original
        // word by its own certified field offset, not by searching final text.
        for &id in &b.words {
            let Some(word) = base
                .pages
                .get(b.page)
                .and_then(|p| p.words.get(id))
                .filter(|w| w.id == id)
            else {
                continue;
            };
            let Some(glyphs) = occurrences[b.page].get(&id) else {
                continue;
            };
            let Some(&(field, start)) = offsets.get(&(b.page, id)) else {
                continue;
            };
            let text = word
                .text
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>();
            let Some((document, offset)) = target(field, start, &text) else {
                continue;
            };
            if let Some(style) = uniform(source.page(), body, glyphs) {
                put(StyleBinding {
                    page: b.page,
                    words: vec![id],
                    glyphs: glyphs.clone(),
                    document,
                    field,
                    offset,
                    length: text.chars().count(),
                    text,
                    style,
                });
            } else {
                // A bbox Word can itself cross a font boundary. Split only
                // when its complete raw string and normalized scalar sequence
                // are reconstructed exactly from the original glyph order.
                let p = source.page();
                let raw = glyphs
                    .iter()
                    .map(|&gid| p.glyphs[gid].text.as_str())
                    .collect::<String>();
                let parts = glyphs
                    .iter()
                    .map(|&gid| {
                        let g = &p.glyphs[gid];
                        (
                            gid,
                            crate::normalize::word_text(&g.text)
                                .chars()
                                .filter(|c| !c.is_whitespace())
                                .collect::<String>(),
                        )
                    })
                    .collect::<Vec<_>>();
                if raw != word.raw
                    || parts.iter().map(|(_, t)| t.as_str()).collect::<String>() != text
                {
                    continue;
                }
                let mut scalar = offset;
                for (gid, text) in parts {
                    let length = text.chars().count();
                    if let Some(style) = uniform(p, body, &[gid]) {
                        put(StyleBinding {
                            page: b.page,
                            words: vec![id],
                            glyphs: vec![gid],
                            document,
                            field,
                            offset: scalar,
                            length,
                            text,
                            style,
                        });
                    }
                    scalar += length;
                }
            }
        }
    }
    out
}

/// The weight the PDF prints its comparison role captions (the words the
/// parser marked [`crate::trace::WordStatus::HeaderLabel`]) in: known only
/// when every glyph of every caption word resolves to one weight.
pub(super) fn label_weight(
    base: &crate::Analysis,
    sources: &[kanpo_pdf::XObjectPageSources],
) -> Option<bool> {
    let body = body_weight(sources);
    let mut weights = BTreeSet::new();
    for (page, source) in base.pages.iter().zip(sources) {
        let labels = page
            .words
            .iter()
            .filter(|w| w.status == crate::trace::WordStatus::HeaderLabel)
            .map(|w| w.id)
            .collect::<Vec<_>>();
        if labels.is_empty() {
            continue;
        }
        let occurrences = crate::media::ruby::occurrences(page, source.page());
        for id in labels {
            let glyphs = occurrences.get(&id)?;
            weights.insert(uniform(source.page(), body, glyphs)?.bold?);
        }
    }
    match weights.len() {
        1 => weights.pop_first(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn family_is_not_a_bold_assertion_and_opaque_weights_remain_unknown() {
        assert_eq!(
            named_style("ABCDEF+ExampleGothic-W5-Identity-V"),
            Some(Style {
                family: Some(Family::Gothic),
                bold: None
            })
        );
        assert_eq!(
            named_style("ExampleMincho-Light"),
            Some(Style {
                family: Some(Family::Mincho),
                bold: Some(false)
            })
        );
        assert_eq!(
            named_style("Helvetica-Bold"),
            Some(Style {
                family: None,
                bold: Some(true)
            })
        );
        assert_eq!(named_style("Unknown-W9"), None);
        assert_eq!(named_style("AmbiguousMinchoGothic"), None);
    }

    #[test]
    fn a_face_heavier_than_the_body_face_is_bold_and_the_body_face_is_regular() {
        assert_eq!(weight_class("ABCDEF+DFHSGothicRPro6N-W5-Identity-V"), Some(5));
        assert_eq!(weight_class("DFHSMinchoRPro6N-W3-Identity-H"), Some(3));
        assert_eq!(weight_class("MFRoman-Identity-H"), None);
        let gothic = "ABCDEF+DFHSGothicRPro6N-W5-Identity-V";
        let mincho = "ABCDEF+DFHSMinchoRPro6N-W3-Identity-V";
        assert_eq!(
            glyph_style(gothic, Some(3)),
            Some(Style { family: Some(Family::Gothic), bold: Some(true) })
        );
        assert_eq!(
            glyph_style(mincho, Some(3)),
            Some(Style { family: Some(Family::Mincho), bold: Some(false) })
        );
        // Without a body face the weight stays unknown; a weight word wins.
        assert_eq!(
            glyph_style(gothic, None),
            Some(Style { family: Some(Family::Gothic), bold: None })
        );
        assert_eq!(
            glyph_style("ExampleGothic-W9-Regular", Some(3)),
            Some(Style { family: Some(Family::Gothic), bold: Some(false) })
        );
        assert_eq!(glyph_style("MFRoman-Identity-H", Some(3)), None);
    }
}
