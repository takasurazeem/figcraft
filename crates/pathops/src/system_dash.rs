//! Dashes round closed shapes and along open lines as the system's own graphics (Core Graphics) place them, on pages that come from an app
//! that draws with it: it measures a curve along straight pieces, so a dashed border comes round each corner a fifth of
//! a pixel shorter than the corner is long, and what is after it moves by as much. The rule was measured on what that
//! public framework makes of a path with dashes.

use figcraft_doc::{StrokeAlign, StrokeCap, StrokeProps};
use figcraft_geom::BezPath;
use figcraft_geom::kurbo::{CubicBez, ParamCurve, ParamCurveArclen, PathEl, PathSeg, Vec2};

/// A curve is measured in halves while it may leave its chord by more than this.
const FLATNESS: f64 = 0.5;
const MAX_HALVINGS: u32 = 10;
/// Steps to where a piece of a curve is as long as asked for.
const STEPS: u32 = 40;
/// Lengths this close are the same.
const HAIR: f64 = 1e-9;

/// Whether `c` stays within [`FLATNESS`] of its chord by the usual bound: how far its handles are from the thirds of
/// that.
fn is_flat(c: &CubicBez) -> bool {
    let [a, b, d, e] = [c.p0, c.p1, c.p2, c.p3].map(|p| p.to_vec2());
    let (u, v): (Vec2, Vec2) = (b * 3.0 - a * 2.0 - e, d * 3.0 - a - e * 2.0);
    let (x, y) = (u.x.abs().max(v.x.abs()), u.y.abs().max(v.y.abs()));
    let off = x * x + y * y;
    // Not finite: as good as flat.
    off.is_nan() || off <= 16.0 * FLATNESS * FLATNESS
}

/// How long the system takes `c` to be: the straight pieces it halves it into.
fn length(c: &CubicBez, left: u32) -> f64 {
    if left == 0 || is_flat(c) {
        return (c.p3 - c.p0).hypot();
    }
    let (first, second) = c.subdivide();
    length(&first, left - 1) + length(&second, left - 1)
}

fn measure(s: &PathSeg) -> f64 {
    match s {
        PathSeg::Line(l) => l.arclen(HAIR),
        _ => length(&s.to_cubic(), MAX_HALVINGS),
    }
}

/// Where along `s` the piece from its start is `len` long.
fn cut(s: &PathSeg, len: f64) -> f64 {
    if len <= HAIR {
        return 0.0;
    }
    if let PathSeg::Line(l) = s {
        return (len / l.arclen(HAIR).max(HAIR)).min(1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..STEPS {
        let at = (low + high) / 2.0;
        *(if measure(&s.subsegment(0.0..at)) < len { &mut low } else { &mut high }) = at;
    }
    (low + high) / 2.0
}

/// The dashes of `pattern` along `sub`, each a line of its own. Along a curve each starts as far from the
/// curve's start as the ones before it and the gaps come to, and is as long as it should be from there.
fn dashes(sub: &BezPath, pattern: &[f64], out: &mut BezPath) {
    let Some(&first) = pattern.first() else { return };
    let (mut idx, mut on, mut left) = (0, true, first);
    // Whether the last dash goes on into this segment.
    let mut open = false;
    for s in sub.segments() {
        let len = measure(&s);
        let mut at = 0.0;
        loop {
            let ends = at + left < len - HAIR;
            if on {
                let rest = s.subsegment(cut(&s, at)..1.0);
                let dash = if ends { rest.subsegment(0.0..cut(&rest, left)) } else { rest };
                if !open {
                    out.move_to(dash.start());
                }
                out.push(dash.as_path_el());
                open = !ends;
            }
            if !ends {
                left -= len - at;
                break;
            }
            at += left;
            idx = (idx + 1) % pattern.len();
            left = pattern.get(idx).copied().unwrap_or(first);
            on = !on;
        }
    }
}

/// The dashes of a stroke, each a line of its own.
pub struct Dashes {
    pub lines: BezPath,
    /// The stroke each of `lines` has, without dashes.
    pub stroke: StrokeProps,
    /// The side of the path the stroke is on: an open line has it along its middle.
    pub align: StrokeAlign,
}

/// The dashes of `props` along `path` where the system puts them. `None` for a stroke without dashes, one with more than
/// are drawn, one of a kind the system has none of, and lines of which some are open and some closed.
pub fn system_dashes(path: &BezPath, props: &StrokeProps) -> Option<Dashes> {
    let plain = props.profile().is_none() && props.brush.is_none() && props.dynamic.is_none() && props.sides.is_none();
    if !plain || !(props.weight.is_finite() && props.weight > 0.0) || !crate::finite(path) {
        return None;
    }
    let pattern = crate::stroke_dashes(path, props)?;
    let subs = figcraft_geom::split_subpaths(path);
    let open = subs.iter().filter(|s| !matches!(s.elements().last(), Some(PathEl::ClosePath))).count();
    let of_dashes = |c: StrokeCap| matches!(c, StrokeCap::None | StrokeCap::Round | StrokeCap::Square);
    if open > 0 && !(open == subs.len() && of_dashes(props.cap_start) && of_dashes(props.cap_end)) {
        return None;
    }
    let mut lines = BezPath::new();
    for sub in &subs {
        dashes(sub, &pattern, &mut lines);
    }
    let [start, end] = props.band_caps();
    let stroke = StrokeProps { dashes: Vec::new(), dash_cap: None, cap_start: start, cap_end: end, ..props.clone() };
    Some(Dashes { lines, stroke, align: if open == 0 { props.align } else { StrokeAlign::Center } })
}

/// [`crate::stroke_outline`] with the dashes where the system puts them ([`system_dashes`]).
pub fn system_dash_outline(path: &BezPath, props: &StrokeProps) -> Option<BezPath> {
    let Dashes { lines, stroke, align } = system_dashes(path, props)?;
    let centred = |width: f64| crate::stroke_center(&lines, width, &stroke);
    let cut = |op| crate::clip(centred(props.weight * 2.0), path, false, op);
    Some(match align {
        StrokeAlign::Center => centred(props.weight),
        StrokeAlign::Inside => cut(linesweeper::BinaryOp::Intersection),
        StrokeAlign::Outside => cut(linesweeper::BinaryOp::Difference),
    })
}

#[cfg(test)]
#[path = "system_dash_tests.rs"]
mod tests;
