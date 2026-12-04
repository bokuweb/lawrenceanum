//! Frames drawn with dashed lines around a block of the page.
//!
//! A frame is two parallel dashed lines of one span (the sides along the
//! reading lines) with the sides across them at either end drawn or open (the
//! frame runs on over a page break). Table rules and block frames are told
//! apart by what the frame encloses: a frame around prose is a block frame,
//! one around a ruled table only gives that table dashed edges.

/// One axis-aligned dashed line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashedLine {
    pub a: [f64; 2],
    pub b: [f64; 2],
    /// Stroke width in eighths of a point.
    pub size: u8,
}

/// Two parallel dashed lines of one span.
#[derive(Clone, Debug, PartialEq)]
pub struct DashedFrame {
    /// `[x0, y0, x1, y1]`.
    pub bounds: [f64; 4],
    /// The axis the two lines run along (0 = horizontal lines).
    pub axis: usize,
    /// Whether the side across them is drawn at the low and high end of the span.
    pub closed: [bool; 2],
    pub size: u8,
}

/// How far an end side or a span may be from where it should be, in points.
const TOLERANCE: f64 = 1.;

impl DashedLine {
    fn axis(&self) -> usize {
        usize::from((self.a[0] - self.b[0]).abs() <= 0.01)
    }
    fn span(&self) -> (f64, f64) {
        let k = self.axis();
        (self.a[k].min(self.b[k]), self.a[k].max(self.b[k]))
    }
    fn position(&self) -> f64 {
        self.a[1 - self.axis()]
    }
}

/// Each line paired with the nearest line of the same span past it, when that
/// line has it as its own nearest line back.
pub fn frames(lines: &[DashedLine]) -> Vec<DashedFrame> {
    let same_span = |s: &DashedLine, t: &DashedLine| {
        let (a, b) = (s.span(), t.span());
        s.axis() == t.axis()
            && s.size == t.size
            && (a.0 - b.0).abs() <= TOLERANCE
            && (a.1 - b.1).abs() <= TOLERANCE
    };
    // The nearest line of the same span past `s` (`dir` 1) or before it (-1).
    let nearest = |s: &DashedLine, dir: f64| {
        lines
            .iter()
            .filter(|t| same_span(s, t) && (t.position() - s.position()) * dir > TOLERANCE)
            .min_by(|t, u| {
                ((t.position() - s.position()).abs()).total_cmp(&(u.position() - s.position()).abs())
            })
    };
    let mut out = Vec::new();
    for s in lines {
        let Some(t) = nearest(s, 1.) else { continue };
        if nearest(t, -1.).is_none_or(|back| (back.position() - s.position()).abs() > 0.01) {
            continue;
        }
        let k = s.axis();
        let (lo, hi) = s.span();
        let (p0, p1) = (s.position(), t.position());
        let closed = [lo, hi].map(|end| {
            lines.iter().any(|u| {
                u.axis() == 1 - k
                    && u.size == s.size
                    && (u.position() - end).abs() <= TOLERANCE
                    && u.span().0 <= p0 + TOLERANCE
                    && u.span().1 >= p1 - TOLERANCE
            })
        });
        let bounds = if k == 0 { [lo, p0, hi, p1] } else { [p0, lo, p1, hi] };
        out.push(DashedFrame {
            bounds,
            axis: k,
            closed,
            size: s.size,
        });
    }
    out
}

impl DashedFrame {
    /// Whether `line` is one of the frame's drawn sides.
    pub fn has_side(&self, line: &DashedLine) -> bool {
        let k = line.axis();
        let (lo, hi) = line.span();
        let r = self.bounds;
        [r[1 - k], r[3 - k]].iter().any(|p| (p - line.position()).abs() <= TOLERANCE)
            && lo >= r[k] - TOLERANCE
            && hi <= r[k + 2] + TOLERANCE
    }

    /// Whether the frame encloses text that no ruled table inside it holds:
    /// some of the `glyphs` boxes inside the frame lie outside the box of the
    /// `solid` rules (`[x0, y0, x1, y1]`, lines of zero width or height) that
    /// lie inside the frame, and no solid rule runs through a side.
    pub fn encloses_prose(&self, solid: &[[f64; 4]], glyphs: &[[f64; 4]]) -> bool {
        let r = self.bounds;
        let within = |b: &[f64; 4], slack: f64| {
            b[0] >= r[0] - slack && b[1] >= r[1] - slack && b[2] <= r[2] + slack && b[3] <= r[3] + slack
        };
        // A solid rule running through a side (a column rule of a table the
        // dashed lines lie in) makes the lines part of that table, not a box.
        let crosses = |b: &[f64; 4]| {
            b[0] < r[2] - TOLERANCE && b[2] > r[0] + TOLERANCE && b[1] < r[3] - TOLERANCE && b[3] > r[1] + TOLERANCE
        };
        if solid.iter().any(|b| crosses(b) && !within(b, TOLERANCE)) {
            return false;
        }
        let ruled = solid
            .iter()
            .filter(|b| within(b, TOLERANCE))
            .fold(None::<[f64; 4]>, |u, b| {
                Some(u.map_or(*b, |u| [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])]))
            });
        glyphs.iter().filter(|g| within(g, 0.5)).any(|g| {
            let c = [(g[0] + g[2]) / 2., (g[1] + g[3]) / 2.];
            ruled.is_none_or(|u| c[0] < u[0] || c[0] > u[2] || c[1] < u[1] || c[1] > u[3])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(a: [f64; 2], b: [f64; 2]) -> DashedLine {
        DashedLine { a, b, size: 2 }
    }

    /// A frame closed at its low end and open at the other, around a ruled
    /// table and a note beside it.
    fn frame() -> DashedFrame {
        let got = frames(&[
            line([300., 90.], [549., 90.]),
            line([300., 420.], [549., 420.]),
            line([300., 90.], [300., 420.]),
        ]);
        assert_eq!(got.len(), 1);
        got[0].clone()
    }

    #[test]
    fn parallel_lines_of_one_span_make_a_frame_with_its_drawn_ends() {
        let f = frame();
        assert_eq!(f.bounds, [300., 90., 549., 420.]);
        assert_eq!((f.axis, f.closed), (0, [true, false]));
        assert!(f.has_side(&line([300., 420.], [300., 90.])));
        assert!(!f.has_side(&line([446., 92.], [446., 410.])));
    }

    #[test]
    fn text_outside_the_ruled_table_makes_a_block_frame() {
        let f = frame();
        let table = [[446., 92., 446., 410.], [446., 92., 549., 92.], [446., 410., 549., 410.]];
        let cell = [500., 100., 510., 200.];
        let note = [400., 100., 410., 200.];
        assert!(!f.encloses_prose(&table, &[cell]));
        assert!(f.encloses_prose(&table, &[cell, note]));
        // Text outside the frame does not count.
        assert!(!f.encloses_prose(&table, &[cell, [280., 100., 290., 200.]]));
        assert!(f.encloses_prose(&[], &[note]));
    }

    #[test]
    fn dashed_lines_crossed_by_a_table_rule_belong_to_that_table() {
        let f = frame();
        let column = [[400., 60., 400., 500.]];
        assert!(!f.encloses_prose(&column, &[[350., 100., 360., 200.]]));
    }
}
