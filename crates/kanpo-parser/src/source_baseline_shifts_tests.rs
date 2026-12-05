use super::*;

/// The small run's baseline and the span of its box across the row. The body
/// glyphs sit on baseline 10 with a box from 4 to 12.
type Small = (f64, [f64; 2]);
const RAISED: Small = (6., [3., 7.]);
const LOWERED: Small = (13., [10.5, 14.5]);
/// Half size, 0.4 below the body baseline, the box straddling it.
const SUBSCRIPT: Small = (10.4, [7.4, 11.5]);

fn fixture(
    side: [i8; 2],
    flow: [i8; 2],
    scale: f64,
    shift: f64,
    (baseline, small): Small,
) -> (Vec<Part>, kanpo_pdf::Page) {
    let physical = |p: [f64; 2]| {
        [
            shift + scale * (side[0] as f64 * p[0] + flow[0] as f64 * p[1]),
            shift + scale * (side[1] as f64 * p[0] + flow[1] as f64 * p[1]),
        ]
    };
    let box_at = |b: Rect| {
        let a = physical([b[0], b[1]]);
        let z = physical([b[2], b[3]]);
        [
            a[0].min(z[0]),
            a[1].min(z[1]),
            a[0].max(z[0]),
            a[1].max(z[1]),
        ]
    };
    let specs = [
        (0, 10., 0., 8., 8., [4., 0., 12., 8.]),
        (1, baseline, 7.9, 11.9, 4., [small[0], 7.9, small[1], 11.9]),
        (
            1,
            baseline,
            11.9,
            15.9,
            4.,
            [small[0], 11.9, small[1], 15.9],
        ),
        (2, 10.01, 15.8, 23.8, 8., [4.01, 15.8, 12.01, 23.8]),
    ];
    let mut parts = Vec::new();
    let mut glyphs = Vec::new();
    for (id, &(word, normal, start, end, size, bounds)) in specs.iter().enumerate() {
        let a = physical([normal, start]);
        let b = physical([normal, end]);
        let g = kanpo_pdf::Glyph {
            text: "arbitrary".into(),
            code: 12345,
            cid: 54321,
            font: id,
            x: a[0],
            y: a[1],
            end_x: b[0],
            end_y: b[1],
            size: size * scale,
            vertical: false,
            bbox: box_at(bounds),
            invisible: false,
            spacing: 0.,
            kern: 0.,
            show: id as u32,
        };
        let basis = Basis::glyph(
            &g,
            kanpo_pdf::SourceTextAxes {
                x: flow,
                y: side.map(|n| -n),
            },
        )
        .unwrap();
        let a = basis.point(a);
        let b = basis.point(b);
        parts.push(Part {
            id,
            word,
            location: Some((0, 0, Some(0))),
            basis,
            bounds: basis.rect(g.bbox),
            start: a[1],
            end: b[1],
            baseline: a[0],
            size: g.size,
        });
        glyphs.push(g);
    }
    (
        parts,
        kanpo_pdf::Page {
            width: 600.,
            height: 800.,
            rotate: 0,
            glyphs,
            fonts: vec![],
            paths: vec![],
        },
    )
}
fn observe(parts: &[Part], native: &kanpo_pdf::Page) -> Option<SourceRun> {
    shifted(&[&parts[1], &parts[2]], parts, native, &BTreeMap::new())
}
#[test]
fn bracketed_runs_use_font_axes_in_all_cardinal_transforms_and_scales() {
    for side in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
        for flow in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
            if side[0] * flow[0] + side[1] * flow[1] != 0 {
                continue;
            }
            for scale in [0.125, 1., 64.] {
                for shift in [-256., 0., 128.] {
                    for lower in [false, true] {
                        let small = if lower { LOWERED } else { RAISED };
                        let (parts, native) = fixture(side, flow, scale, shift, small);
                        let run = observe(&parts, &native).unwrap();
                        assert_eq!(
                            run.shift,
                            if lower { Shift::Lowered } else { Shift::Raised }
                        );
                        assert_eq!(run.glyphs, vec![1, 2]);
                        assert_eq!((run.previous_glyph, run.following_glyph), (0, Some(3)));
                        assert_eq!(
                            run.bounds,
                            union(native.glyphs[1].bbox, native.glyphs[2].bbox)
                        );
                        assert_eq!(run.parent_baselines, [parts[0].baseline, parts[3].baseline]);
                    }
                }
            }
        }
    }
}
#[test]
fn separate_rows_occupied_ruby_slots_overprints_and_ambiguous_parents_are_refused() {
    for mutation in 0..9 {
        let (mut parts, mut native) = fixture([1, 0], [0, 1], 1., 0., RAISED);
        match mutation {
            0 => parts[3].location = Some((0, 1, Some(0))),
            1 => parts[3].size = parts[1].size,
            2 => {
                parts[1].bounds[2] = 10.;
                parts[2].bounds[2] = 10.;
            }
            3 => parts[2].baseline += 0.5,
            4 => {
                parts[3].start += 32.;
                parts[3].end += 32.;
            }
            5 => {
                let mut p = parts[0].clone();
                p.id = 4;
                p.word = 9;
                p.start = 8.;
                p.end = 16.;
                parts.push(p);
                native.glyphs.push(native.glyphs[0].clone());
            }
            6 => {
                let mut p = parts[0].clone();
                p.id = 4;
                p.word = 9;
                parts.push(p);
                native.glyphs.push(native.glyphs[0].clone());
            }
            7 => {
                let mut g = native.glyphs[1].clone();
                g.text = "unmapped overprint".into();
                native.glyphs.push(g);
            }
            _ => {
                parts[2].start = parts[1].start;
                parts[2].end = parts[1].end;
            }
        }
        assert!(observe(&parts, &native).is_none(), "mutation {mutation}");
    }
}

#[test]
fn a_proved_paint_envelope_can_exclude_an_overlapping_em_box() {
    let (parts, mut native) = fixture([1, 0], [0, 1], 1., 0., RAISED);
    let mut g = native.glyphs[1].clone();
    g.text = "another source glyph".into();
    native.glyphs.push(g);
    assert!(observe(&parts, &native).is_none());
    let mut paint = BTreeMap::from([(4, vec![[1., 7.9, 2., 15.9]])]);
    assert!(shifted(&[&parts[1], &parts[2]], &parts, &native, &paint).is_some());
    paint.get_mut(&4).unwrap().push(native.glyphs[1].bbox);
    assert!(shifted(&[&parts[1], &parts[2]], &parts, &native, &paint).is_none());
}

#[test]
fn duplicate_word_ids_cannot_overwrite_another_equal_text_occurrence() {
    let pdf = include_bytes!("../tests/data/workbook/case-09.pdf");
    let source = kanpo_pdf::extract_pages_with_aj1_sources(pdf).unwrap();
    let mut page = crate::analyze_item(&crate::page_inputs(pdf).unwrap())
        .pages
        .remove(3);
    assert_eq!(page.words[2].raw, page.words[39].raw);
    assert_ne!(page.words[2].source_box, page.words[39].source_box);
    assert_eq!(occurrences(&page, source[3].page())[&2], vec![1273, 1274]);
    page.words[39].id = 2;
    let mapping = occurrences(&page, source[3].page());
    assert!(!mapping.contains_key(&2));
    assert!(!mapping.contains_key(&39));
    assert_eq!(
        mapping[&40],
        occurrences(
            &crate::analyze_item(&crate::page_inputs(pdf).unwrap()).pages[3],
            source[3].page()
        )[&40]
    );
}

#[test]
fn a_half_size_run_set_lower_directly_after_its_parent_is_a_subscript() {
    for side in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
        for flow in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
            if side[0] * flow[0] + side[1] * flow[1] != 0 {
                continue;
            }
            for scale in [0.125, 1., 64.] {
                for shift in [-256., 0., 128.] {
                    let (mut parts, native) = fixture(side, flow, scale, shift, SUBSCRIPT);
                    let run = observe(&parts, &native).unwrap();
                    assert_eq!(run.shift, Shift::Lowered);
                    assert_eq!(run.glyphs, vec![1, 2]);
                    assert_eq!((run.previous_glyph, run.following_glyph), (0, Some(3)));
                    assert_eq!(run.parent_baselines, [parts[0].baseline, parts[3].baseline]);
                    // Nothing follows in the run's own direction: the glyph
                    // drawn next belongs to another Word and only touches.
                    parts.truncate(3);
                    let run = observe(&parts, &native).unwrap();
                    assert_eq!(run.shift, Shift::Lowered);
                    assert_eq!((run.previous_glyph, run.following_glyph), (0, None));
                    assert_eq!(run.parent_baselines, [parts[0].baseline]);
                    assert_eq!(run.parent_bounds, [parts[0].bounds]);
                }
            }
        }
    }
}

#[test]
fn a_level_raised_larger_detached_or_ambiguous_run_is_not_a_trailing_subscript() {
    for mutation in 0..11 {
        let (mut parts, mut native) = fixture([1, 0], [0, 1], 1., 0., SUBSCRIPT);
        parts.truncate(3);
        match mutation {
            // The same baseline: a size change, not a shift.
            0 => {
                parts[1].baseline = parts[0].baseline;
                parts[2].baseline = parts[0].baseline;
            }
            // Above the parent baseline with nothing after it to bracket it.
            1 => {
                parts[1].baseline = 9.6;
                parts[2].baseline = 9.6;
            }
            // More than half the parent's size.
            2 => {
                parts[1].size = 4.5;
                parts[2].size = 4.5;
            }
            // Another glyph was drawn between the parent and the run.
            3 => {
                parts[0].id = 7;
                native.glyphs.resize(8, native.glyphs[0].clone());
                for id in [0, 4, 5, 6] {
                    native.glyphs[id].invisible = true;
                }
            }
            // The run starts away from the parent's advance.
            4 => {
                parts[0].start -= 1.;
                parts[0].end -= 1.;
            }
            // The parent sits on another row or in another cell.
            5 => parts[0].location = Some((0, 1, Some(0))),
            6 => {
                parts[0].bounds[0] -= 8.;
                parts[0].bounds[2] -= 8.;
                parts[0].baseline -= 8.;
            }
            // Two glyphs end where the run starts.
            7 => {
                let mut p = parts[0].clone();
                p.id = 4;
                p.word = 9;
                parts.push(p);
                native.glyphs.push(native.glyphs[0].clone());
            }
            // A body advance occupies the run's slot: a reading beside it.
            8 => {
                let mut p = parts[0].clone();
                p.id = 4;
                p.word = 9;
                p.start = 8.;
                p.end = 16.;
                parts.push(p);
                native.glyphs.push(native.glyphs[0].clone());
            }
            // The glyph drawn next covers the run instead of following it.
            9 => native.glyphs[3].bbox = native.glyphs[2].bbox,
            // Any other glyph touching the run is an unexplained overprint.
            _ => {
                let mut g = native.glyphs[3].clone();
                g.text = "unmapped overprint".into();
                native.glyphs.push(g);
            }
        }
        assert!(observe(&parts, &native).is_none(), "mutation {mutation}");
    }
}

#[test]
fn a_glyph_without_text_can_parent_a_subscript_unless_it_is_a_proved_ruling() {
    let (mut parts, native) = fixture([1, 0], [0, 1], 1., 0., SUBSCRIPT);
    parts[0].location = None;
    let run = observe(&parts, &native).unwrap();
    assert_eq!((run.shift, run.previous_glyph), (Shift::Lowered, 0));
    let paint = BTreeMap::from([(0, vec![[9.9, 0., 10.1, 8.]])]);
    assert!(shifted(&[&parts[1], &parts[2]], &parts, &native, &paint).is_none());
    // Such a glyph never brackets a raised or fully lowered run.
    for small in [RAISED, LOWERED] {
        let (mut parts, native) = fixture([1, 0], [0, 1], 1., 0., small);
        parts[0].location = None;
        assert!(observe(&parts, &native).is_none());
    }
}
