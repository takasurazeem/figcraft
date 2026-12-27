//! Backdrop blurs as an app that draws with the system's graphics exports them, for pages it draws
//! ([`figcraft_doc::Document::system_drawing`]). Measured on such exports of flat greys, ramps and repeated patterns:
//!
//! - The blur is Core Image's public Gaussian in 16-bit numbers: [`soften`].
//! - From a deviation of [`HALVED_FROM`] pixels, a background blur works on what lies under the layer drawn again at half
//!   the size ([`beneath`]), from one of [`QUARTERED_FROM`] at a quarter, which goes back as large as it was ([`enlarged`]).
//!   Glass always blurs the pixels there are.

use std::cell::Cell;

use figcraft_doc::{Document, NodeId};
use figcraft_geom::{Affine, Rect};
use tiny_skia::Pixmap;

use crate::draw::Ctx;
use crate::{View, fx};

/// The deviation (pixels) from which a background blur works at half the size.
pub(crate) const HALVED_FROM: f64 = 9.0;

/// The one from which it works at a quarter of it.
pub(crate) const QUARTERED_FROM: f64 = 100.0;

/// How many pixels a larger one is wide where a background blur of deviation `sigma` works at a smaller size.
pub(crate) fn shrinks(sigma: f64) -> Option<u8> {
    (sigma >= HALVED_FROM).then_some(if sigma >= QUARTERED_FROM { 4 } else { 2 })
}

/// What an export draws, to draw a part of it again: its layers, or all of the page's where it lies over them, in the view
/// that the image under everything shows.
pub struct Export<'a> {
    pub ids: &'a [NodeId],
    pub view: &'a View,
}

/// A layer that ends a render: nothing from it on is drawn.
pub struct Until {
    layer: NodeId,
    /// What it takes in, on the page.
    within: Rect,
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

    /// Whether layer `n`, one without others in it, lies outside of what is taken in, if only right beside it: it isn't
    /// drawn then, though one of the larger pixels reaches over it. One with a blur or glass of its own is.
    pub(crate) fn leaves_out(&self, doc: &Document, n: &figcraft_doc::Node) -> bool {
        let apart = |b: Rect| {
            let shared = b.intersect(self.within);
            shared.width() < 0.01 || shared.height() < 0.01
        };
        n.children.is_empty() && !n.is_mask && !crate::backdrop::has_effects(n) && crate::draw::paint_bounds(doc, n.id).is_some_and(apart)
    }

    /// Goes on from before a layer that is drawn again, when it had `ended` or not.
    pub(crate) fn go_on(&self, ended: bool) {
        self.reached.set(ended);
    }

    pub(crate) fn reached(&self) -> bool {
        self.reached.get()
    }
}

/// What lies under a layer at a smaller size, and the pixel of the layer's pixmap its first one starts at.
pub struct Smaller {
    pub pix: Pixmap,
    /// How many pixels one of its own is wide.
    pub by: u8,
    pub at: (i64, i64),
}

/// Where a blurred box lies on the image, and what shows of it.
#[derive(Clone, Copy)]
pub(crate) struct Room {
    /// The box.
    pub whole: Rect,
    /// What its clips and the image leave.
    pub all: Rect,
    /// The same without those that have the same box: the frame made for it.
    pub far: Rect,
}

impl Room {
    pub fn moved(self, by: figcraft_geom::kurbo::Vec2) -> Self {
        Self { whole: self.whole + by, all: self.all + by, far: self.far + by }
    }
}

/// What lies under layer `id`, whose box is in `room`,
/// drawn with pixels `by` times as large, which count from the box's corner. `None` where the render can't draw it again.
pub(crate) fn beneath(ctx: &Ctx, id: NodeId, room: Room, by: u8) -> Option<Smaller> {
    let whole = room.whole;
    let (larger, seen, corner) = (f64::from(by), whole.intersect(room.all), whole.origin());
    // Whether something lies beside the box at the right and at the bottom, not a clip's end or the image's; and whether
    // the box itself ends there: at a quarter of the size, where no other end than that of the frame made for it does too.
    let past_box = |r: Rect| (r.x1 > whole.x1 + 0.01, r.y1 > whole.y1 + 0.01);
    let (beside, own) = (past_box(room.all), past_box(room.far));
    let ends = (own.0 || by < 4 && seen.x1 >= whole.x1 - 1e-6, own.1 || by < 4 && seen.y1 >= whole.y1 - 1e-6);
    let export = ctx.export.filter(|_| ctx.until.is_none() && ctx.system_edges)?;
    if !(corner.x.is_finite() && corner.y.is_finite() && seen.width() >= larger && seen.height() >= larger) {
        return None;
    }
    let from = |corner: f64, seen: f64| corner + larger * ((seen - corner) / larger + 0.005).floor();
    let start = (from(corner.x, seen.x0), from(corner.y, seen.y0));
    let side = |from: f64, to: f64| ((to - from) / larger - 0.005).ceil().clamp(1.0, 16_384.0) as u32;
    let s = export.view.scale;
    let (w, h) = (side(start.0, seen.x1), side(start.1, seen.y1));
    // The blurs under it take in what lies round it, as far as the image goes.
    let round = reach_beneath(ctx.doc, id, s / larger);
    let before = |start: f64| f64::from(round).min((start / larger).floor().max(0.0));
    let (left, top) = (before(start.0), before(start.1));
    let after = |start: f64, side: u32, image: u32| f64::from(round).min(((f64::from(image) - start) / larger - f64::from(side)).floor().max(0.0));
    // What the last larger pixel at each end takes of the one past it, which is drawn for that.
    let past = (past_the_end(seen.x1 - start.0, by, beside.0), past_the_end(seen.y1 - start.1, by, beside.1));
    let one = |share: f32| if share > 0.0 { 1.0 } else { 0.0 };
    let (right, bottom) = (after(start.0, w, export.view.width).max(one(past.0)), after(start.1, h, export.view.height).max(one(past.1)));
    let view = View {
        origin: (export.view.origin.0 + (start.0 - larger * left) / s, export.view.origin.1 + (start.1 - larger * top) / s),
        scale: s / larger,
        width: w + (left + right) as u32,
        height: h + (top + bottom) as u32,
    };
    let mut pix = Pixmap::new(view.width, view.height)?;
    let on_page = |x: f64, y: f64| (export.view.origin.0 + x / s, export.view.origin.1 + y / s);
    let within = Rect::from_points(on_page(seen.x0, seen.y0), on_page(seen.x1, seen.y1));
    let until = Until { layer: id, within, reached: Cell::new(false) };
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
    take_in(&mut pix, (left as usize + w as usize, top as usize + h as usize), past);
    if pix.width() != w || pix.height() != h {
        pix = pix.clone_rect(tiny_skia::IntRect::from_xywh(left as i32, top as i32, w, h)?)?;
    }
    // A larger pixel that a clip shows only a part of is as the last whole one; the box's last one counts as it is.
    let last = |v: f64, own: bool| if own { (v - 0.01).ceil() } else { (v + 0.01).floor() };
    let whole = |v: f64, start: f64| (v - start) / larger;
    let inside = Rect::new(
        (whole(seen.x0, start.0) - 0.01).ceil(),
        (whole(seen.y0, start.1) - 0.01).ceil(),
        last(whole(seen.x1, start.0), ends.0),
        last(whole(seen.y1, start.1), ends.1),
    );
    crate::backdrop::extend_from(&mut pix, inside);
    Some(Smaller { pix, by, at: (start.0.round() as i64, start.1.round() as i64) })
}

/// How much the last of the larger pixels (`by` across) that a box `long` pixels long takes in shows of what lies past it,
/// beside the part of it that does, where something is `beside` the box, not a clip's end or the image's. Measured at a quarter of the size: half of the next one for a
/// pixel or less that is left over, a quarter for two; nothing at half the size.
fn past_the_end(long: f64, by: u8, beside: bool) -> f32 {
    let over = long.rem_euclid(f64::from(by));
    if by < 4 || !beside || over < 0.01 || over > f64::from(by) - 0.01 { 0.0 } else { ((3.0 - over) / 4.0).clamp(0.0, 0.5) as f32 }
}

/// Mixes the column before `end.0` with the one after it, and the row before `end.1`, by the `shares`.
fn take_in(p: &mut Pixmap, end: (usize, usize), shares: (f32, f32)) {
    let (w, h) = (p.width() as usize, p.height() as usize);
    let px = p.data_mut().as_chunks_mut::<4>().0;
    let mut mix = |to: usize, from: usize, share: f32| {
        if let (Some(a), Some(b)) = (px.get(to).copied(), px.get(from).copied())
            && let Some(v) = px.get_mut(to)
        {
            *v = std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * share).round() as u8);
        }
    };
    if shares.0 > 0.0 && (1..w).contains(&end.0) {
        (0..h).for_each(|y| mix(y * w + end.0 - 1, y * w + end.0, shares.0));
    }
    if shares.1 > 0.0 && (1..h).contains(&end.1) {
        (0..w).for_each(|x| mix((end.1 - 1) * w + x, end.1 * w + x, shares.1));
    }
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

/// What the picture at a smaller size loses beside [`LOSS`].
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

/// [`soften`] for a picture at a smaller size.
pub(crate) fn soften_smaller(p: &mut Pixmap, sigma: f64, then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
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

/// `small`, blurred, on a `w` × `h` pixmap at the size it was: each pixel is a larger one with a share of the nearest
/// next to it, down the columns and then along the rows, in whole levels, as Core Graphics draws a picture that large.
pub(crate) fn enlarged(small: &Smaller, (w, h): (u32, u32)) -> Option<Pixmap> {
    let (sw, sh) = (small.pix.width() as usize, small.pix.height() as usize);
    let from = small.pix.data().as_chunks::<4>().0;
    let by = i64::from(small.by).max(1);
    // The larger pixel `v` lies in, the nearest beside it, and how many times the share of that is halved: an eighth of
    // it at twice the size; at four times a quarter next to it and a sixteenth past that.
    let pair = |v: i64, n: usize| {
        let last = n as i64 - 1;
        let (at, on) = (v.div_euclid(by), v.rem_euclid(by));
        let (next, off) = if on * 2 < by { (at - 1, on) } else { (at + 1, by - 1 - on) };
        let halved = if by < 4 { 3 } else { 2 + 2 * off as u32 };
        (at.clamp(0, last) as usize, next.clamp(0, last) as usize, halved)
    };
    let mix = |a: [u8; 4], b: [u8; 4], halved: u32| -> [u8; 4] { std::array::from_fn(|i| a[i] - (a[i] >> halved) + (b[i] >> halved)) };
    let columns: Vec<_> = (0..i64::from(w)).map(|x| pair(x - small.at.0, sw)).collect();
    let mut out = Pixmap::new(w, h)?;
    fx::rows_mut(out.data_mut(), w as usize, |y0, rows| {
        let mut line = vec![[0; 4]; sw];
        for (dy, row) in rows.chunks_mut(w as usize * 4).enumerate() {
            let (y, next, halved) = pair((y0 + dy) as i64 - small.at.1, sh);
            let rows = [y, next].map(|y| from.get(y * sw..(y + 1) * sw).unwrap_or_default());
            line.iter_mut().zip(rows[0]).zip(rows[1]).for_each(|((to, a), b)| *to = mix(*a, *b, halved));
            for (px, (x, next, halved)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                if let (Some(a), Some(b)) = (line.get(*x), line.get(*next)) {
                    *px = mix(*a, *b, *halved);
                }
            }
        }
    });
    Some(out)
}
