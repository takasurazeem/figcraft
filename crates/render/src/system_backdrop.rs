//! Backdrop blurs as an app that draws with the system's graphics exports them, for pages it draws
//! ([`figcraft_doc::Document::system_drawing`]). Measured on such exports of flat greys, ramps and repeated patterns:
//!
//! - The blur is Core Image's public Gaussian in 16-bit numbers: [`soften`].
//! - From a deviation of [`HALVED_FROM`] pixels, a background blur works on what lies under the layer drawn again at half
//!   the size ([`beneath`]), which goes back twice as large ([`doubled`]). Glass always blurs the pixels there are.

use std::cell::Cell;

use figcraft_doc::{Document, NodeId};
use figcraft_geom::{Affine, Rect};
use tiny_skia::Pixmap;

use crate::draw::Ctx;
use crate::{View, fx};

/// The deviation (pixels) from which a background blur works at half the size.
pub(crate) const HALVED_FROM: f64 = 9.0;

/// What an export draws, to draw a part of it again: its layers, or all of the page's where it lies over them, in the view
/// that the image under everything shows.
pub struct Export<'a> {
    pub ids: &'a [NodeId],
    pub view: &'a View,
}

/// A layer that ends a render: nothing from it on is drawn.
pub struct Until {
    layer: NodeId,
    reached: Cell<bool>,
}

impl Until {
    /// Whether a render that comes to `layer` ends there, or has ended.
    pub(crate) fn ends(&self, layer: NodeId) -> bool {
        if layer == self.layer {
            self.reached.set(true);
        }
        self.reached.get()
    }

    /// Goes on from before a layer that is drawn again, when it had `ended` or not.
    pub(crate) fn go_on(&self, ended: bool) {
        self.reached.set(ended);
    }

    pub(crate) fn reached(&self) -> bool {
        self.reached.get()
    }
}

/// What lies under a layer at half the size, and the pixel of the layer's pixmap its first one starts at.
pub struct Half {
    pub pix: Pixmap,
    pub at: (i64, i64),
}

/// What lies under layer `id`, whose box starts at `corner` on the image, in the part `seen` of the image, drawn at
/// half the size: the larger pixels count from the corner. `ends`: whether the box itself ends at the right and at the bottom of
/// `seen`, not a clip. `None` where the render can't draw it again.
pub(crate) fn beneath(ctx: &Ctx, id: NodeId, corner: (f64, f64), seen: Rect, ends: (bool, bool)) -> Option<Half> {
    let export = ctx.export.filter(|_| ctx.until.is_none() && ctx.system_edges)?;
    if !(corner.0.is_finite() && corner.1.is_finite() && seen.width() >= 2.0 && seen.height() >= 2.0) {
        return None;
    }
    let from = |corner: f64, seen: f64| corner + 2.0 * ((seen - corner) / 2.0 + 0.005).floor();
    let start = (from(corner.0, seen.x0), from(corner.1, seen.y0));
    let side = |from: f64, to: f64| ((to - from) / 2.0 - 0.005).ceil().clamp(1.0, 16_384.0) as u32;
    let s = export.view.scale;
    let (w, h) = (side(start.0, seen.x1), side(start.1, seen.y1));
    // The blurs under it take in what lies round it, as far as the image goes.
    let round = reach_beneath(ctx.doc, id, s / 2.0);
    let before = |start: f64| f64::from(round).min((start / 2.0).floor().max(0.0));
    let (left, top) = (before(start.0), before(start.1));
    let after = |start: f64, side: u32, image: u32| f64::from(round).min(((f64::from(image) - start) / 2.0 - f64::from(side)).floor().max(0.0));
    let (right, bottom) = (after(start.0, w, export.view.width), after(start.1, h, export.view.height));
    let view = View {
        origin: (export.view.origin.0 + (start.0 - 2.0 * left) / s, export.view.origin.1 + (start.1 - 2.0 * top) / s),
        scale: s / 2.0,
        width: w + (left + right) as u32,
        height: h + (top + bottom) as u32,
    };
    let mut pix = Pixmap::new(view.width, view.height)?;
    let until = Until { layer: id, reached: Cell::new(false) };
    let bounds = crate::draw::Bounds::default();
    let half = Ctx { scale: view.scale, under: None, cut: None, fade: None, until: Some(&until), bounds: &bounds, ..*ctx };
    crate::draw::at_layer_depth(0, || {
        for root in export.ids {
            crate::draw::draw_node(&half.on_page_of(*root), &mut pix, *root, view.transform() * crate::parent_transform(ctx.doc, *root), 0);
        }
    });
    if !until.reached() {
        return None;
    }
    if round > 0 {
        pix = pix.clone_rect(tiny_skia::IntRect::from_xywh(left as i32, top as i32, w, h)?)?;
    }
    // A larger pixel that a clip shows only a part of is as the last whole one; the box's last one counts as it is.
    let last = |v: f64, own: bool| if own { (v - 0.01).ceil() } else { (v + 0.01).floor() };
    let whole = |v: f64, start: f64| (v - start) / 2.0;
    let inside = Rect::new(
        (whole(seen.x0, start.0) - 0.01).ceil(),
        (whole(seen.y0, start.1) - 0.01).ceil(),
        last(whole(seen.x1, start.0), ends.0),
        last(whole(seen.y1, start.1), ends.1),
    );
    crate::backdrop::extend_from(&mut pix, inside);
    Some(Half { pix, at: (start.0.round() as i64, start.1.round() as i64) })
}

/// How far (pixels) the backdrop blurs and glass in the outermost frame round layer `id` read at `scale`, the layer's own aside.
fn reach_beneath(doc: &Document, id: NodeId, scale: f64) -> u32 {
    let up = |i: NodeId| doc.node(i)?.parent.filter(|p| doc.node(*p).is_some_and(|p| !p.is_page()));
    let top = std::iter::successors(Some(id), |i| up(*i)).take(10_000).last().unwrap_or(id);
    let round = doc.subtree(top).into_iter().filter(|i| *i != id).filter_map(|i| doc.node(i)).filter(|n| n.visible);
    round.map(|n| crate::backdrop::pad(n, scale)).max().unwrap_or(0)
}

/// Whether layer `id` lies in glass. A blur there takes in the glass with its edges at full strength, which drawn again
/// at half the size are not.
pub(crate) fn in_glass(doc: &Document, id: NodeId) -> bool {
    let up = |i: &NodeId| doc.node(*i)?.parent;
    let glass = |i: NodeId| doc.node(i).is_some_and(|n| n.effects.iter().any(|e| e.visible && matches!(e.kind, figcraft_doc::EffectKind::Glass(_))));
    std::iter::successors(up(&id), up).take(10_000).any(glass)
}

/// Whether the box of layer `id` lies at `corner` in the export as `ctx` draws it: a copy (a repeat) doesn't.
pub(crate) fn drawn_there(doc: &Document, export: &Export, id: NodeId, shape: &crate::shadow::Outline, corner: (f64, f64)) -> bool {
    let xf: Affine = export.view.transform() * doc.world_transform(id);
    let at = crate::backdrop::corner(shape, xf);
    (at.0 - corner.0).abs() < 0.02 && (at.1 - corner.1).abs() < 0.02
}

/// How far (in deviations) the blur reaches.
const REACH: f64 = 3.5;

/// How much the 16-bit numbers lose on the way, by the blur's deviation: in steps of theirs at the level that comes out.
const LOSS: [(f64, f64); 10] =
    [(2.0, 1.1), (3.0, 1.95), (5.0, 1.75), (6.0, 1.8), (7.5, 1.5), (8.0, 2.25), (10.0, 1.2), (15.0, 2.55), (25.0, 3.0), (30.0, 3.0)];

/// What the picture at half the size loses beside [`LOSS`].
const HALF_LOSS: f32 = 0.8;

fn loss(sigma: f64) -> f32 {
    let on = |[(from, low), (to, high)]: [(f64, f64); 2]| low + (high - low) * ((sigma - from) / (to - from)).clamp(0.0, 1.0);
    let steps = LOSS.array_windows::<2>();
    steps.clone().find(|w| sigma < w[1].0).or(steps.last()).map_or(0.0, |w| on(*w)) as f32
}

/// A step of a 16-bit number at `level` (of 255).
fn step(level: f32) -> f32 {
    let v = (level / 255.0).clamp(0.0, 1.0 - f32::EPSILON);
    // The power of two below it.
    f32::from_bits(v.to_bits() & 0x7f80_0000) / 1024.0 * 255.0
}

/// Blurs `p` by a Gaussian of deviation `sigma` pixels, its edges going on past it, and makes of each colour what
/// `then` does before it is a whole level.
pub(crate) fn soften(p: &mut Pixmap, sigma: f64, then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    blurred(p, sigma, (true, false), then);
}

/// [`soften`] for a picture at half the size.
pub(crate) fn soften_half(p: &mut Pixmap, sigma: f64, then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    blurred(p, sigma, (true, true), then);
}

/// [`soften`] for a layer, past whose pixels lies nothing.
pub(crate) fn soften_alone(p: &mut Pixmap, sigma: f64) {
    blurred(p, sigma, (false, false), |px| px);
}

/// [`soften`] without its last step: the numbers between the levels.
pub(crate) fn softened(p: &Pixmap, sigma: f64) -> Vec<[f32; 4]> {
    let whole = || p.data().as_chunks::<4>().0.iter().map(|px| px.map(f32::from)).collect();
    if !(sigma.is_finite() && sigma > 0.1) {
        return whole();
    }
    let loss = loss(sigma);
    let mut soft = fx::gaussian_floats(p, sigma.min(fx::MAX_SIGMA), REACH, true);
    if soft.len() != p.pixels().len() {
        return whole();
    }
    soft.iter_mut().for_each(|v| *v = v.map(|c| c - loss * step(c)));
    soft
}

fn blurred(p: &mut Pixmap, sigma: f64, (goes_on, half): (bool, bool), then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    if !(sigma.is_finite() && sigma >= 0.0) {
        return;
    }
    let w = p.width() as usize;
    let loss = if sigma > 0.1 { loss(sigma) + if half { HALF_LOSS } else { 0.0 } } else { 0.0 };
    let soft = if sigma > 0.1 { fx::gaussian_floats(p, sigma.min(fx::MAX_SIGMA), REACH, goes_on) } else { Vec::new() };
    fx::rows_mut(p.data_mut(), w, |y0, rows| {
        for (i, px) in rows.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = soft.get(y0 * w + i).map_or(px.map(f32::from), |v| v.map(|c| c - loss * step(c)));
            *px = then(v).map(|c| (c + 0.5).clamp(0.0, 255.0) as u8);
        }
    });
}

/// `half`, blurred, on a `w` × `h` pixmap at twice the size: each pixel is a larger one with an eighth of the nearest
/// next to it, down the columns and then along the rows, in whole levels, as Core Graphics draws a picture that large.
pub(crate) fn doubled(half: &Half, (w, h): (u32, u32)) -> Option<Pixmap> {
    let (sw, sh) = (half.pix.width() as usize, half.pix.height() as usize);
    let from = half.pix.data().as_chunks::<4>().0;
    let mix = |a: [u8; 4], b: [u8; 4]| -> [u8; 4] { std::array::from_fn(|i| a[i] - (a[i] >> 3) + (b[i] >> 3)) };
    // The larger pixel `v` lies in, and the nearest beside it.
    let pair = |v: i64, n: usize| {
        let last = n as i64 - 1;
        let at = v.div_euclid(2);
        let next = if v.rem_euclid(2) == 0 { at - 1 } else { at + 1 };
        (at.clamp(0, last) as usize, next.clamp(0, last) as usize)
    };
    let columns: Vec<_> = (0..i64::from(w)).map(|x| pair(x - half.at.0, sw)).collect();
    let mut out = Pixmap::new(w, h)?;
    fx::rows_mut(out.data_mut(), w as usize, |y0, rows| {
        let mut line = vec![[0; 4]; sw];
        for (dy, row) in rows.chunks_mut(w as usize * 4).enumerate() {
            let (y, next) = pair((y0 + dy) as i64 - half.at.1, sh);
            let rows = [y, next].map(|y| from.get(y * sw..(y + 1) * sw).unwrap_or_default());
            line.iter_mut().zip(rows[0]).zip(rows[1]).for_each(|((to, a), b)| *to = mix(*a, *b));
            for (px, (x, next)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                if let (Some(a), Some(b)) = (line.get(*x), line.get(*next)) {
                    *px = mix(*a, *b);
                }
            }
        }
    });
    Some(out)
}
