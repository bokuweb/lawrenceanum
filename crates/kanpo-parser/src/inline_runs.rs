//! 縦組みの行の 1 字分の升に横に並べて組んだ字（「I₂」「H₂」）が、書体や字の大きさの切り替わりで 2 語以上に
//! 分かれているとき、その語を行の升に置き直す。
//!
//! 縦組み用の書体の語の枠は半字右にずれて出る（`kanpo-pdf` の `bbox`）が、横組み用の書体の語はずれない。升の幅を
//! 1 語で埋める縦中横（「13」）は中心が列の中心から半字のずれに収まり、同じ列に入る。2 語に分かれた組は、左の語
//! （幅の狭い欧字）の中心がさらに左へ寄り、その語だけが左隣の列として読まれ、行の終わりの後ろに出ていた
//! （「プロスタグランジン２製剤、…、注射I用水」）。
//!
//! 語の字や書体の名前は見ない。原本の描画の順（字の通し番号）と字の箱だけで決める。
use crate::native_column_flow::AxisFlow;
use crate::native_word_axes::NativeAxis;
use crate::trace::NativeBounds;
use crate::vertical::Col;

#[derive(Clone, Copy)]
struct Part {
    col: usize,
    first: usize,
    after: usize,
    b: [f32; 4],
}

fn part(col: usize, c: &Col, axis: NativeAxis, axes: &[NativeAxis], bounds: &[NativeBounds], flows: &[Option<AxisFlow>]) -> Option<Part> {
    if axes.get(c.id) != Some(&axis) {
        return None;
    }
    let NativeBounds::Glyphs(b) = bounds.get(c.id)? else { return None };
    let (first, after) = flows.get(c.id)?.as_ref()?.source_range();
    Some(Part { col, first, after, b: *b })
}

/// 横に並ぶ 2 語が 1 つの組か。描画の順で続き、同じ横の行で、前の語の終わりに次の語が接する。
fn joined(p: &Part, n: &Part) -> bool {
    let height = (p.b[3] - p.b[1]).min(n.b[3] - n.b[1]);
    let (small, large) = if n.b[3] - n.b[1] <= p.b[3] - p.b[1] { (n, p) } else { (p, n) };
    let middle = (small.b[1] + small.b[3]) / 2.0;
    p.after == n.first && (n.b[0] - p.b[2]).abs() <= height * 0.1 && large.b[1] <= middle && middle <= large.b[3]
}

/// `cols` のうち、縦の行の升に横に並べて組まれた 2 語以上の組を、その行の語と同じ列に、組の中の順に置く。
///
/// 組は、横に字を送る語（`axes` が右向き）が描画の順で続き、互いに接するもの。升は、組のすぐ前かすぐ後に描かれた
/// 縦に字を送る語で決める: 組がその語の列の中心に組まれ（組の中心が列の幅の中に、列の中心が組の幅の中にある）、
/// 行の向きには組の中心がその語の終わりから（始まりまで）1 字分の間にあること。前後の語が別の列（半字以上ずれた列）を指すとき、どちらも当てはまらないときは動かさない。
pub(crate) fn seat(cols: &mut [Col], axes: &[NativeAxis], bounds: &[NativeBounds], flows: &[Option<AxisFlow>]) {
    let mut across: Vec<Part> = cols.iter().enumerate().filter_map(|(i, c)| part(i, c, NativeAxis::Right, axes, bounds, flows)).collect();
    let down: Vec<Part> = cols.iter().enumerate().filter_map(|(i, c)| part(i, c, NativeAxis::Down, axes, bounds, flows)).collect();
    across.sort_by_key(|p| p.first);
    let mut runs: Vec<Vec<Part>> = Vec::new();
    for p in across {
        match runs.last_mut() {
            Some(run) if joined(run.last().unwrap(), &p) => run.push(p),
            _ => runs.push(vec![p]),
        }
    }
    for run in runs.iter().filter(|run| run.len() >= 2) {
        let u = run.iter().map(|p| p.b).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).unwrap();
        let middle = (u[1] + u[3]) / 2.0;
        let (first, after) = (run[0].first, run[run.len() - 1].after);
        // 欧字と添字の組（「H₂」）は升より広く、列の両側へはみ出す。組の中心が列の幅の中に、列の中心が組の幅の中にあること。
        let across = (u[0] + u[2]) / 2.0;
        let in_column = |v: &Part| v.b[0] <= across && across <= v.b[2] && u[0] <= (v.b[0] + v.b[2]) / 2.0 && (v.b[0] + v.b[2]) / 2.0 <= u[2];
        let em = |v: &Part| v.b[2] - v.b[0];
        let seats: Vec<&Part> = down
            .iter()
            .filter(|v| {
                in_column(v)
                    && ((v.after == first && v.b[3] <= middle && middle <= v.b[3] + em(v))
                        || (v.first == after && v.b[1] - em(v) <= middle && middle <= v.b[1]))
            })
            .collect();
        let Some(seat) = seats.first() else { continue };
        // The words before and after the group are set separately and may differ by a hair; they must be one column.
        if seats.iter().any(|v| (v.b[0] - seat.b[0]).abs() >= em(seat) * 0.5) {
            continue;
        }
        let (x, x1) = (cols[seat.col].x, cols[seat.col].x1);
        let step = (u[3] - u[1]) / run.len() as f32;
        for (k, p) in run.iter().enumerate() {
            let c = &mut cols[p.col];
            (c.x, c.x1, c.y, c.y1) = (x, x1, u[1] + step * k as f32, u[1] + step * (k + 1) as f32);
        }
    }
}

#[cfg(test)]
#[path = "inline_runs_tests.rs"]
mod tests;
