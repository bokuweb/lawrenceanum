use kanpo_parser::{
    media::{analyze_pdf, Field},
    source_baseline_shifts::Shift,
};

#[test]
fn original_formula_scripts_keep_their_source_placement_and_own_underline() {
    let pdf = include_bytes!("data/workbook/case-09.pdf");
    let result = analyze_pdf(pdf).unwrap();
    assert!(result.baseline_shifts.unresolved.is_empty());
    assert_eq!(result.baseline_shifts.bindings.len(), 3);
    for (field, glyphs) in [
        (Field::Before, [1273, 1274]),
        (Field::After, [1290, 1291]),
        (Field::After, [1348, 1349]),
    ] {
        let b = result
            .baseline_shifts
            .bindings
            .iter()
            .find(|b| b.source.glyphs == glyphs)
            .unwrap();
        assert_eq!(b.page, 3);
        assert_eq!(b.field, field);
        assert_eq!(b.text, "−６");
        assert_eq!(b.source.shift, Shift::Raised);
        assert!(b.source.size < b.source.parent_size);
        assert_eq!(
            result.documents[b.document]
                .field_text(field)
                .chars()
                .skip(b.offset)
                .take(b.length)
                .collect::<String>(),
            b.text
        );
        for id in glyphs {
            assert_eq!(
                result
                    .underlines
                    .glyph_bindings
                    .iter()
                    .any(|g| g.page == 3 && g.glyph == id),
                field == Field::After
            );
        }
    }
    let native = kanpo_parser::analyze_item(&kanpo_parser::page_inputs(pdf).unwrap());
    assert_eq!(
        serde_json::to_value(&native).unwrap(),
        serde_json::to_value(&result.native).unwrap()
    );
    for field in [Field::Paragraph, Field::After, Field::Before] {
        assert_eq!(
            result
                .documents
                .iter()
                .map(|d| d.field_text(field))
                .collect::<String>(),
            kanpo_parser::source_underlines::field_text(&native, field)
        );
    }
}

#[test]
fn a_source_word_with_changed_raw_bounds_or_identity_cannot_supply_a_shifted_run() {
    let pdf = include_bytes!("data/workbook/case-09.pdf");
    let source = kanpo_pdf::extract_pages_with_aj1_sources(pdf).unwrap();
    let native = kanpo_parser::analyze_item(&kanpo_parser::page_inputs(pdf).unwrap());
    let runs = kanpo_parser::source_baseline_shifts::for_page(&native.pages[3], &source[3]);
    assert_eq!(runs.len(), 3);
    for run in &runs {
        for mutation in 0..4 {
            let mut page = native.pages[3].clone();
            let w = &mut page.words[run.word];
            match mutation {
                0 => w.raw.push('X'),
                1 => w.source_box[0] += 0.5,
                2 => w.text.push('X'),
                _ => w.id = usize::MAX,
            }
            assert!(
                kanpo_parser::source_baseline_shifts::for_page(&page, &source[3])
                    .iter()
                    .all(|r| r.glyphs != run.glyphs)
            );
        }
    }
}

/// 官報が欧字の直後に半分の大きさで少し下げて組んだ字（「I₂」「H₂」、記号の添字）は下付き。前後を大きい字で
/// 挟まれていなくても、字の枠が親の基線をまたいでいても、原本の位置で決まる。
#[test]
fn a_half_size_glyph_set_lower_directly_after_its_parent_is_a_subscript() {
    let lowered = |pdf: &[u8]| {
        let result = analyze_pdf(pdf).unwrap();
        assert!(result.baseline_shifts.unresolved.is_empty());
        let native = kanpo_pdf::extract_pages(pdf).unwrap();
        result
            .baseline_shifts
            .bindings
            .iter()
            .map(|b| {
                assert_eq!(b.source.shift, Shift::Lowered);
                assert!(b.source.size * 2. <= b.source.parent_size);
                assert_eq!(b.source.previous_glyph + 1, b.source.glyphs[0]);
                let field = result.documents[b.document].field_text(b.field);
                assert_eq!(
                    field.chars().skip(b.offset).take(b.length).collect::<String>(),
                    b.text
                );
                let parent = native[b.page].glyphs[b.source.previous_glyph].text.clone();
                // The character before the subscript in the document is its parent, when the parent has text.
                let before = field.chars().nth(b.offset.wrapping_sub(1)).map(String::from);
                (parent, b.text.clone(), before, b.field)
            })
            .collect::<Vec<_>>()
    };
    // 縦組みの行の升に横に組んだ「I₂」「H₂」。添字の後ろに横組みの字は無い。
    let listed = lowered(include_bytes!("data/workbook/case-10-listed-3.pdf"));
    let pair = |parent: &str, field| (parent.to_string(), "２".to_string(), Some(parent.to_string()), field);
    assert_eq!(
        listed,
        [pair("I", Field::After), pair("I", Field::Before), pair("H", Field::After), pair("H", Field::Before)]
    );
    // 横組みの式の記号の添字（「Wf」「Mmp」…）。後ろに同じ大きさの字が続く。
    let page = lowered(include_bytes!("archive/pages/20260930g00215/20260930g002150375.pdf"));
    assert_eq!(page.len(), 40);
    assert!(page.contains(&("W".into(), "fa".into(), Some("W".into()), Field::Paragraph)), "{page:?}");
    // The page's letter for density is a private-use glyph without text. It is still the parent of its subscript.
    assert_eq!(page.iter().filter(|p| p.0 == "\u{e254}").count(), 16);
    let page = lowered(include_bytes!("archive/pages/20260803g00174/20260803g001740028.pdf"));
    assert_eq!(page.len(), 1);
    assert_eq!((page[0].0.as_str(), page[0].1.as_str()), ("O", "２"));
}

/// 同じ基線で大きさだけが変わる字と、親より上に組んだ指数は下付きにしない。
#[test]
fn a_level_size_change_and_a_raised_exponent_are_not_subscripts() {
    let level = analyze_pdf(include_bytes!("data/native-cell-gaps/same-baseline-size-change.pdf")).unwrap();
    assert!(level.baseline_shifts.bindings.is_empty());
    assert!(level.baseline_shifts.unresolved.is_empty());
    for pdf in [
        include_bytes!("data/workbook/case-09.pdf").as_slice(),
        include_bytes!("archive/pages/20260730g00171/20260730g001710009.pdf"),
        include_bytes!("archive/pages/20260730g00171/20260730g001710024.pdf"),
        include_bytes!("archive/pages/20261001g00217/20261001g002170011.pdf"),
        include_bytes!("data/native-lineage160/20260818g001840007.pdf"),
    ] {
        let result = analyze_pdf(pdf).unwrap();
        let shifts = result.baseline_shifts.bindings.iter().map(|b| b.source.shift);
        assert!(shifts.chain(result.baseline_shifts.unresolved.iter().map(|u| u.source.shift)).all(|s| s == Shift::Raised));
    }
}
