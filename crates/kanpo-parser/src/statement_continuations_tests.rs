use super::*;
use crate::lines::{HRule, VRule};

/// Column rules at 70/349/413 from `y0` to `y1`, plus the given rules.
fn page(y0: f32, y1: f32, horizontal: Vec<HRule>, extra: Vec<VRule>) -> PageRules {
    let mut vertical: Vec<VRule> = [70., 349., 413.].iter().map(|&x| VRule { x, y0, y1 }).collect();
    vertical.extend(extra);
    PageRules { vertical, horizontal, ..Default::default() }
}

/// The open table's columns: 科目 279pt, 金額 64pt, elsewhere on the page.
const OPEN: [f32; 3] = [438., 717., 781.];

#[test]
fn a_frame_with_the_same_column_widths_and_no_top_rule_continues() {
    let open = frames(&page(46., 549., vec![], vec![]), &OPEN);
    let [f] = &open[..] else { panic!("one frame") };
    assert_eq!((f.xs.clone(), f.top, f.bottom, f.open), (vec![70., 349., 413.], 46., 549., true));
    let closed = frames(&page(46., 160., vec![HRule { y: 160., x0: 70., x1: 413. }], vec![]), &OPEN);
    assert!(matches!(&closed[..], [f] if !f.open));
}

#[test]
fn a_frame_with_a_top_rule_other_widths_or_rules_inside_is_no_continuation() {
    // The top is ruled: a table of its own.
    assert!(frames(&page(46., 549., vec![HRule { y: 46., x0: 70., x1: 413. }], vec![]), &OPEN).is_empty());
    // A row rule inside the frame.
    assert!(frames(&page(46., 549., vec![HRule { y: 200., x0: 70., x1: 413. }], vec![]), &OPEN).is_empty());
    // A further column rule inside the frame.
    assert!(frames(&page(46., 549., vec![], vec![VRule { x: 200., y0: 46., y1: 549. }]), &OPEN).is_empty());
    // A rule along part of the bottom: neither open nor closed.
    assert!(frames(&page(46., 549., vec![HRule { y: 549., x0: 70., x1: 200. }], vec![]), &OPEN).is_empty());
    // Other column widths.
    assert!(frames(&page(46., 549., vec![], vec![]), &[438., 700., 781.]).is_empty());
}
