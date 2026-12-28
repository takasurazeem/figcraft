//! Backdrop blurs as an app that draws with the system's graphics exports them, for pages it draws
//! ([`figcraft_doc::Document::system_drawing`]). Measured on such exports of flat greys, ramps and repeated patterns:
//!
//! - The blur is Core Image's public Gaussian in 16-bit numbers: [`soften`], which has the system do it where that is there.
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
    /// Where the first layer exported starts on that image.
    pub corner: (i64, i64),
}

/// A layer that ends a render: nothing from it on is drawn.
pub struct Until {
    layer: NodeId,
    /// What it takes in, on the page.
    within: Rect,
    /// The group that casts a shadow which the layer is in.
    shadowed: Option<NodeId>,
    reached: Cell<bool>,
    /// It is drawn at the size of the export, not a smaller one.
    full: bool,
    /// The frames round the layer that don't cut what lies in them.
    open: Vec<NodeId>,
}

impl Until {
    /// Whether what is drawn is smaller than the export.
    pub(crate) fn is_smaller(&self) -> bool {
        !self.full
    }

    /// Whether frame `id` cuts what lies in it. (One that holds a glass doesn't for what that takes in.)
    pub(crate) fn cuts(&self, id: NodeId) -> bool {
        !self.open.contains(&id)
    }

    /// Whether a render that comes to `layer` ends there, or has ended.
    pub(crate) fn ends(&self, layer: NodeId) -> bool {
        if layer == self.layer {
            self.reached.set(true);
        }
        self.reached.get()
    }

    /// Whether layer `n`, one without others in it, lies outside of what is taken in, if only right beside it: it isn't
    /// drawn then, though one of the larger pixels reaches over it, but for one in the same group that casts a shadow.
    pub(crate) fn leaves_out(&self, doc: &Document, n: &figcraft_doc::Node) -> bool {
        let apart = |b: Rect| !crate::system_overlap::meets(b, self.within);
        let up = |i: &NodeId| doc.node(*i)?.parent;
        let together = || self.shadowed.is_some_and(|g| std::iter::successors(Some(n.id), up).take(10_000).any(|i| i == g));
        n.children.is_empty() && !n.is_mask && crate::draw::paint_bounds(doc, n.id).is_some_and(apart) && !together()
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
    /// Whether the layer is turned over, sideways and up and down.
    pub turned: (bool, bool),
}

impl Room {
    pub fn moved(self, by: figcraft_geom::kurbo::Vec2) -> Self {
        Self { whole: self.whole + by, all: self.all + by, far: self.far + by, ..self }
    }
}

/// The larger pixels of a box along one way.
struct Along {
    /// Where the first one starts on the image.
    start: f64,
    side: u32,
    /// The ones that count as they are, from the first to past the last: the others are as the nearest of them.
    whole: (f64, f64),
    /// What the first and the last take in of the one past them.
    past: (f32, f32),
}

impl Along {
    /// Of the box that goes on from `whole.0` to `whole.1`, of which its clips and the image leave `all`, and `far` without those
    /// that have the same box, `by` pixels wide each. They count from its start, for a layer that is `turned` over from its end.
    fn new(whole: (f64, f64), all: (f64, f64), far: (f64, f64), by: u8, turned: bool) -> Self {
        if turned {
            let back = |(a, b): (f64, f64)| (-b, -a);
            let there = Self::new(back(whole), back(all), back(far), by, false);
            let n = f64::from(there.side);
            return Self {
                start: -(there.start + n * f64::from(by)),
                side: there.side,
                whole: (n - there.whole.1, n - there.whole.0),
                past: (there.past.1, there.past.0),
            };
        }
        let larger = f64::from(by);
        let seen = (whole.0.max(all.0), whole.1.min(all.1));
        // Whether something lies beside the box at its end, not a clip's end or the image's; and whether the box itself
        // ends there: at a quarter of the size, where no other end than that of the frame made for it does too.
        let beside = all.1 > whole.1 + 0.01;
        let ends = far.1 > whole.1 + 0.01 || by < 4 && seen.1 >= whole.1 - 1e-6;
        let start = whole.0 + larger * ((seen.0 - whole.0) / larger + 0.005).floor();
        let side = ((seen.1 - start) / larger - 0.005).ceil().clamp(1.0, 16_384.0) as u32;
        // A larger pixel that a clip shows only a part of is as the last whole one; the box's last one counts as it is.
        let end = (seen.1 - start) / larger;
        let last = if ends { (end - 0.01).ceil() } else { (end + 0.01).floor() };
        Self { start, side, whole: (((seen.0 - start) / larger - 0.01).ceil(), last), past: (0.0, past_the_end(seen.1 - start, by, beside)) }
    }
}

/// What lies under layer `id`, whose box is in `room`, drawn with pixels `by` times as large, which count from the box's
/// corner. `None` where the render can't draw it again.
pub(crate) fn beneath(ctx: &Ctx, id: NodeId, room: Room, by: u8) -> Option<Smaller> {
    let Room { whole, all, far, turned } = room;
    let (larger, seen) = (f64::from(by), whole.intersect(all));
    let export = ctx.export.filter(|_| ctx.until.is_none() && ctx.system_edges)?;
    if !(whole.x0.is_finite() && whole.y0.is_finite() && seen.width() >= larger && seen.height() >= larger) {
        return None;
    }
    let x = Along::new((whole.x0, whole.x1), (all.x0, all.x1), (far.x0, far.x1), by, turned.0);
    let y = Along::new((whole.y0, whole.y1), (all.y0, all.y1), (far.y0, far.y1), by, turned.1);
    let (w, h) = (x.side, y.side);
    let s = export.view.scale;
    // The blurs under it take in what lies round it, as far as the image goes. What the pixels at its ends take in of the
    // ones past them is drawn for that.
    let round = f64::from(reach_beneath(ctx.doc, id, s / larger));
    let one = |share: f32| if share > 0.0 { 1.0 } else { 0.0 };
    let before = |a: &Along| round.min((a.start / larger).floor().max(0.0)).max(one(a.past.0));
    let after = |a: &Along, image: u32| round.min(((f64::from(image) - a.start) / larger - f64::from(a.side)).floor().max(0.0)).max(one(a.past.1));
    let ((left, top), (right, bottom)) = ((before(&x), before(&y)), (after(&x, export.view.width), after(&y, export.view.height)));
    let view = View {
        origin: (export.view.origin.0 + (x.start - larger * left) / s, export.view.origin.1 + (y.start - larger * top) / s),
        scale: s / larger,
        width: w + (left + right) as u32,
        height: h + (top + bottom) as u32,
    };
    let mut pix = Pixmap::new(view.width, view.height)?;
    let on_page = |x: f64, y: f64| (export.view.origin.0 + x / s, export.view.origin.1 + y / s);
    let within = Rect::from_points(on_page(seen.x0, seen.y0), on_page(seen.x1, seen.y1));
    let until = Until { layer: id, within, shadowed: shadowed_group(ctx.doc, id), reached: Cell::new(false), full: false, open: Vec::new() };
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
    let (first, end) = ((left as usize, top as usize), (left as usize + w as usize, top as usize + h as usize));
    take_in(&mut pix, (first.0, end.0.wrapping_sub(1)), x.past, true);
    take_in(&mut pix, (first.1, end.1.wrapping_sub(1)), y.past, false);
    if pix.width() != w || pix.height() != h {
        pix = pix.clone_rect(tiny_skia::IntRect::from_xywh(left as i32, top as i32, w, h)?)?;
    }
    crate::backdrop::extend_from(&mut pix, Rect::new(x.whole.0, y.whole.0, x.whole.1, y.whole.1));
    Some(Smaller { pix, by, at: (x.start.round() as i64, y.start.round() as i64) })
}

/// What lies under layer `id`, whose box on the page is `own`, drawn again on an image like the whole export, without the
/// layers that lie right beside it, and not cut by the frames in `open`. `None` where the render can't draw it again.
pub(crate) fn beneath_alone(ctx: &Ctx, id: NodeId, own: Rect, open: Vec<NodeId>) -> Option<Pixmap> {
    let export = ctx.export.filter(|_| ctx.until.is_none() && ctx.system_edges)?;
    let view = export.view;
    let _held = crate::layer_budget::Held::take(view.width, view.height, 1)?;
    let mut pix = Pixmap::new(view.width, view.height)?;
    let until = Until { layer: id, within: own, shadowed: shadowed_group(ctx.doc, id), reached: Cell::new(false), full: true, open };
    let bounds = crate::draw::Bounds::default();
    let again = Ctx { scale: view.scale, under: None, cut: None, fade: None, until: Some(&until), bounds: &bounds, ..*ctx };
    crate::draw::at_layer_depth(0, || {
        for root in export.ids {
            crate::draw::draw_node(&again.on_page_of(*root), &mut pix, *root, view.transform() * crate::parent_transform(ctx.doc, *root), 0);
        }
    });
    until.reached().then_some(pix)
}

/// The frames that clip layer `n` round it where one of them, by its corners or its sides, cuts into the layer's box; else none.
pub(crate) fn cut_into(doc: &Document, n: &figcraft_doc::Node) -> Vec<NodeId> {
    use figcraft_geom::kurbo::Shape;
    let up = |n: &figcraft_doc::Node| doc.node(n.parent?);
    let clips: Vec<_> = std::iter::successors(up(n), |n| up(n)).take(10_000).filter(|f| f.clip && f.kind.is_frame_like()).collect();
    let own = doc.world_transform(n.id);
    let cuts = |f: &&figcraft_doc::Node| {
        let world = doc.world_transform(f.id);
        // Its corners, by a hair within it: a side that both share cuts nothing.
        let within = n.local_rect().inset(-0.01);
        let corners = [(within.x0, within.y0), (within.x1, within.y0), (within.x1, within.y1), (within.x0, within.y1)];
        let Some((outline, _)) = crate::draw::node_outline(doc, f).filter(|_| world.determinant().abs() > 1e-12) else { return false };
        corners.iter().any(|c| outline.winding(world.inverse() * own * figcraft_geom::Point::new(c.0, c.1)) == 0)
    };
    if clips.iter().any(cuts) { clips.iter().map(|f| f.id).collect() } else { Vec::new() }
}

/// The nearest group or frame round layer `id` that casts a shadow.
fn shadowed_group(doc: &Document, id: NodeId) -> Option<NodeId> {
    let casts = |n: &figcraft_doc::Node| n.effects.iter().any(|e| e.visible && matches!(e.kind, figcraft_doc::EffectKind::DropShadow(_)));
    let up = |i: &NodeId| doc.node(*i)?.parent;
    std::iter::successors(up(&id), up).take(10_000).find(|i| doc.node(*i).is_some_and(casts))
}

/// How much the last of the larger pixels (`by` across) that a box `long` pixels long takes in shows of what lies past it,
/// beside the part of it that does, where something is `beside` the box, not a clip's end or the image's. Measured at a
/// quarter of the size: half of the next one for a pixel or less that is left over, a quarter for two; nothing at half
/// the size.
fn past_the_end(long: f64, by: u8, beside: bool) -> f32 {
    let over = long.rem_euclid(f64::from(by));
    if by < 4 || !beside || over < 0.01 || over > f64::from(by) - 0.01 { 0.0 } else { ((3.0 - over) / 4.0).clamp(0.0, 0.5) as f32 }
}

/// Mixes the column (for `columns`; else the row) `ends.0` with the one before it and `ends.1` with the one after it, by
/// the `shares`.
fn take_in(p: &mut Pixmap, ends: (usize, usize), shares: (f32, f32), columns: bool) {
    let (w, h) = (p.width() as usize, p.height() as usize);
    let (long, across) = if columns { (w, h) } else { (h, w) };
    let px = p.data_mut().as_chunks_mut::<4>().0;
    let at = |along: usize, i: usize| if columns { i * w + along } else { along * w + i };
    for (to, from, share) in [(ends.0, ends.0.wrapping_sub(1), shares.0), (ends.1, ends.1.wrapping_add(1), shares.1)] {
        if share <= 0.0 || to >= long || from >= long {
            continue;
        }
        for i in 0..across {
            if let (Some(a), Some(b)) = (px.get(at(to, i)).copied(), px.get(at(from, i)).copied())
                && let Some(v) = px.get_mut(at(to, i))
            {
                *v = std::array::from_fn(|c| (f32::from(a[c]) + (f32::from(b[c]) - f32::from(a[c])) * share).round() as u8);
            }
        }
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

/// Blurs `p` by a Gaussian of deviation `sigma` pixels, the edges of `part` of it going on past that as they do in `p`, and makes of each colour what
/// `then` does before it is a whole level.
pub(crate) fn soften(p: &mut Pixmap, sigma: f64, part: Rect, then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    blurred(p, sigma, Some(part), (true, false), then);
}

/// [`soften`] for a picture at a smaller size.
pub(crate) fn soften_smaller(p: &mut Pixmap, sigma: f64, then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    blurred(p, sigma, None, (true, true), then);
}

/// [`soften`] for a layer, past whose pixels lies nothing.
pub(crate) fn soften_alone(p: &mut Pixmap, sigma: f64) {
    blurred(p, sigma, None, (false, false), |px| px);
}

/// [`soften`] without its last step: the numbers between the levels.
pub(crate) fn softened(p: &Pixmap, sigma: f64, part: Rect) -> Vec<[f32; 4]> {
    let whole = || p.data().as_chunks::<4>().0.iter().map(|px| px.map(f32::from)).collect();
    if !(sigma.is_finite() && sigma > 0.1) {
        return whole();
    }
    if let Some(soft) = by_the_system(p, sigma, Some(part), true) {
        return soft;
    }
    let loss = loss(sigma);
    let mut soft = fx::gaussian_floats(p, sigma.min(fx::MAX_SIGMA), REACH, true);
    if soft.len() != p.pixels().len() {
        return whole();
    }
    soft.iter_mut().for_each(|v| *v = v.map(|c| c - loss * step(c)));
    soft
}

/// `p` blurred by the system itself where that is there, in the numbers between the levels: of what lies in `part`, with nothing
/// past it.
pub(crate) fn softened_alone(p: &Pixmap, sigma: f64, part: Rect) -> Option<Vec<[f32; 4]>> {
    by_the_system(p, sigma, Some(part), false)
}

/// `p` blurred by Core Image itself ([`figcraft_system_blur`]), in the numbers between the levels: on macOS, where the
/// system's drawing is on ([`figcraft_text::system_ink`]). What follows it here stands in elsewhere.
fn by_the_system(p: &Pixmap, sigma: f64, part: Option<Rect>, goes_on: bool) -> Option<Vec<[f32; 4]>> {
    let mut picture = figcraft_system_blur::Picture::new(p.data(), p.width(), p.height());
    if let Some(part) = part {
        let ((x0, x1), (y0, y1)) = crate::backdrop::pixels_of(p, part)?;
        picture.part = [x0, y0, x1 - x0 + 1, y1 - y0 + 1].map(|v| v as u32);
    }
    (sigma > 0.1 && figcraft_text::system_ink()).then(|| figcraft_system_blur::numbers(picture, sigma, !goes_on))?
}

fn blurred(p: &mut Pixmap, sigma: f64, part: Option<Rect>, (goes_on, half): (bool, bool), then: impl Fn([f32; 4]) -> [f32; 4] + Sync + Send) {
    if !(sigma.is_finite() && sigma >= 0.0) {
        return;
    }
    let w = p.width() as usize;
    if let Some(soft) = by_the_system(p, sigma, part, goes_on) {
        fx::rows_mut(p.data_mut(), w, |y0, rows| {
            for (px, soft) in rows.as_chunks_mut::<4>().0.iter_mut().zip(soft.get(y0 * w..).unwrap_or_default()) {
                *px = then(*soft).map(|c| (c + 0.5).clamp(0.0, 255.0) as u8);
            }
        });
        return;
    }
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
