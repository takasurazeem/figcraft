//! Recursive scene drawing.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use figcraft_color::{BlendMode, ImagePaint, ImageScaleMode, Paint, PaintKind};
use figcraft_doc::{Document, Effect, EffectKind, GrainAnchor, Node, NodeId, NodeKind, StrokeAlign, StrokeJoin};
use figcraft_geom::{Affine, BezPath, Rect, Shape};
use figcraft_pathops::PathOpsError;
use tiny_skia::{FillRule, FilterQuality, IntRect, Mask, MaskType, Pixmap, PixmapPaint, Transform};

use crate::backdrop::{self, Under};
use crate::boolean::{PathCache, locked};
use crate::edge::{self, Surface};
use crate::paint::{Prepared, prepare_at, ts_blend};
use crate::system_path::{Exact, Image};
use crate::system_steps::Step;
use crate::{blur, grain, lod, shadow};

/// Shared state for one render.
#[derive(Clone, Copy)]
/// `'d`: the document's (layers looked up for the render are kept that long), `'a`: the rest.
pub struct Ctx<'a, 'd> {
    pub doc: &'d Document,
    /// Device pixels per document unit (for effect radii).
    pub scale: f64,
    pub outline_mode: bool,
    /// What outline mode draws besides shapes, and its line colour.
    pub outline: crate::Outline,
    /// Layers drawn in outline mode with their contents (outlines for the selection).
    pub outlined: &'a [NodeId],
    /// Nodes not to draw (e.g. text being edited draws through the editor).
    pub skip: &'a [NodeId],
    /// Approximate what's too small to see in detail (canvas previews; see [`crate::lod`]).
    pub lod: bool,
    /// A canvas preview at any zoom ([`crate::Options::lod`]): large images shown smaller than
    /// their pixels draw from smaller copies (see [`crate::images::shown`]).
    pub preview: bool,
    /// For the canvas: `preview`, or a pattern's cell in one, whose images are an export's.
    pub canvas: bool,
    pub magnified_image_pixels: bool,
    /// The surfaces under the one being drawn into, when it is an isolated layer (for backdrops).
    pub under: Option<&'a Under<'a>>,
    /// Seconds into animated GIFs (0: their first frame; only the presenter plays them).
    pub time: f64,
    /// What code shaders read ([`crate::Live`]).
    pub live: crate::Live,
    /// Paint bounds already worked out in this render.
    pub bounds: &'a Bounds<'d>,
    /// Drawing only what a pass-through layer casts its shadows from, before it draws again onto
    /// the canvas: layers inside don't draw twice themselves (nested, the draws would double at
    /// each level).
    pub casting: bool,
    /// Drawing a mask's pixels: a shown mask in it masks without drawing itself too (nested shown
    /// masks would otherwise draw twice at each level).
    pub masking: bool,
    /// Letters are drawn as designed, not where the system's text drawing puts them
    /// ([`has_letters_on_pixels`]): for what lies under or over text an export has as vectors.
    pub designed_letters: bool,
    /// [`crate::Options::dark_sections`].
    pub dark_sections: bool,
    /// The page drawn is one the system's own graphics draw ([`Document::system_drawing`]).
    pub system_drawing: bool,
    /// It is, and not for the canvas: its edges lie on the pixels where the system puts them.
    pub system_edges: bool,
    /// What is drawn is all of an export, not a view or a part of one, whose parts have to agree.
    pub whole: bool,
    /// The clips drawn in, whose edges cut each step on its own ([`crate::steps`]).
    pub cut: Option<&'a crate::steps::Cut<'a>>,
    /// The one layer a faded group shows, and how faded: it takes the group's opacity ([`faded_leaf`]).
    pub fade: Option<(NodeId, f32)>,
    /// What an export draws, for a wide background blur to draw again ([`crate::system_backdrop`]).
    pub export: Option<&'a crate::system_backdrop::Export<'a>>,
    /// Drawing again only what lies under a layer.
    pub until: Option<&'a crate::system_backdrop::Until>,
    /// The mask whose border is drawn next, over what it clips ([`draw_rimmed`]), and the layer that draws that.
    pub rim: Option<(NodeId, &'a Node)>,
}

impl Ctx<'_, '_> {
    /// How shadows are drawn on a pixmap that lies at `on`.
    fn shadows_on(&self, on: Image) -> shadow::System {
        shadow::System::on(self.system_drawing, on).halved(self.is_smaller()).starting_at(self.export.map_or((0, 0), |e| e.corner))
    }

    /// Whether what lies under a layer is drawn again at a smaller size.
    fn is_smaller(&self) -> bool {
        self.until.is_some_and(crate::system_backdrop::Until::is_smaller)
    }

    /// Runs `draw`, what a layer draws. Where it draws that `again` after, a render that ended in it ends there once more.
    fn first_pass(&self, again: bool, draw: impl FnOnce()) {
        let ended = self.until.is_some_and(|u| u.reached());
        draw();
        if again {
            self.until.inspect(|u| u.go_on(ended));
        }
    }

    /// This render for layer `id`, drawn as its page is ([`Document::system_drawing`]).
    #[must_use]
    pub fn on_page_of(self, id: NodeId) -> Self {
        let system_drawing = self.doc.system_drawing(id);
        Self { system_drawing, system_edges: system_drawing && !self.canvas, ..self }
    }
}

impl Ctx<'_, '_> {
    /// `draw` on `pix` as one step of the drawing: the clips' edges take their share of it.
    fn step(&self, pix: &mut Pixmap, draw: impl FnOnce(&mut Pixmap)) {
        match self.cut {
            Some(cut) => cut.step(pix, self.under, draw),
            None => draw(pix),
        }
    }

    /// What `edges` cover of `pix`, their top-left at `at`, in `color`, as one step ([`Ctx::step`]).
    fn fill_levels(&self, pix: &mut Pixmap, at: (i32, i32), edges: &Mask, color: tiny_skia::Color) {
        let mut cut = None;
        if let Some(clips) = self.cut {
            clips.through(cut.insert(edges.clone()), at, self.under);
        }
        crate::levels::fill(pix, at, cut.as_ref().unwrap_or(edges), color, tiny_skia::BlendMode::SourceOver);
    }

    /// [`Ctx::composite`] as one step ([`Ctx::step`]). Where the blend adds up or takes away no further than white or
    /// black, the clips' edges take their share of the layer before that.
    fn lay(&self, dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, opacity: f32, blend: BlendMode) {
        if let Some(clips) = self.cut.filter(|_| matches!(blend, BlendMode::PlusLighter | BlendMode::PlusDarker)) {
            let mut cut = src.clone();
            clips.through_picture(&mut cut, at, self.under);
            return self.composite(dst, at, &cut, opacity, blend);
        }
        self.step(dst, |dst| self.composite(dst, at, src, opacity, blend));
    }

    /// [`crate::paint::composite`] as this page is drawn: on one the system draws
    /// ([`Ctx::system_drawing`]) plus lighter adds the alphas up with the colours.
    fn composite(&self, dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, opacity: f32, blend: BlendMode) {
        crate::paint::composite_on(self.system_drawing, dst, at, src, opacity, blend);
    }
}

/// What one render works out about layers with children, which a walk down their subtree finds:
/// their local paint bounds by greeking scale, and whether they can be splatted (see
/// [`lod::splattable`]). Culling asks for a node's and then for each of its children's, so without
/// them every layer's subtree was walked again at each level above it. Each answer keeps how many
/// levels its walk went down.
/// It also keeps the layers it looked up: the walks for culling, splatting and drawing go down the
/// same layers, and in a large document a lookup is a good part of a layer's cost.
#[derive(Default)]
pub struct Bounds<'a> {
    paint: std::cell::RefCell<IdMap<BoundsKey, (Rect, usize)>>,
    pub(crate) splat: std::cell::RefCell<IdMap<NodeId, (bool, usize)>>,
    nodes: std::cell::RefCell<IdMap<NodeId, Option<&'a Node>>>,
    /// Each parent's children's box sides ([`snapped_box`]).
    edges: std::cell::RefCell<IdMap<NodeId, Edges>>,
}

impl<'a> Bounds<'a> {
    /// Node `id` of `doc`, looked up once for the render.
    pub(crate) fn node(&self, doc: &'a Document, id: NodeId) -> Option<&'a Node> {
        if let Some(n) = self.nodes.borrow().get(&id) {
            return *n;
        }
        let n = doc.node(id);
        self.nodes.borrow_mut().insert(id, n);
        n
    }
}

/// A hash map keyed by node ids, which need no SipHash: they are counters (or a peer's range of
/// them), and SipHash took a good part of a render. A file can choose its ids, so each map is
/// seeded at random and the hash mixes its high bits down (ids differing only up high would
/// otherwise share a bucket).
type IdMap<K, V> = HashMap<K, V, IdState>;

/// Builds [`IdHash`]es from a per-map random seed.
#[derive(Clone)]
pub(crate) struct IdState(u64);

impl Default for IdState {
    fn default() -> Self {
        use std::hash::BuildHasher;
        IdState(std::collections::hash_map::RandomState::new().hash_one(0u8))
    }
}

impl std::hash::BuildHasher for IdState {
    type Hasher = IdHash;
    fn build_hasher(&self) -> IdHash {
        IdHash(self.0)
    }
}

/// Mixes each word in with a multiply (Fibonacci hashing), so ids that differ in low bits spread.
pub(crate) struct IdHash(u64);

impl Hasher for IdHash {
    fn finish(&self) -> u64 {
        // The multiply's low bits depend only on the input's low bits: mix the high ones down.
        let h = (self.0 ^ (self.0 >> 32)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        h ^ (h >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(u64::from(*b));
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

/// A layer, the scale its text is greeked at (none: drawn in full), and the linear part of its
/// page map when that stretches unevenly (then its effects reach differently as it turns, and a
/// repeat draws it turned under several maps).
type BoundsKey = (NodeId, Option<u64>, Option<[u64; 4]>);

/// Deepest nesting the paint bounds walk follows.
const MAX_BOUNDS_DEPTH: usize = 64;

pub fn ts_transform(a: Affine) -> Transform {
    let c = a.as_coeffs();
    Transform::from_row(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32, c[4] as f32, c[5] as f32)
}

/// kurbo path → tiny-skia path (None when empty or degenerate).
pub fn ts_path(p: &BezPath) -> Option<tiny_skia::Path> {
    use figcraft_geom::kurbo::PathEl;
    let mut b = tiny_skia::PathBuilder::new();
    for el in p.elements() {
        match *el {
            PathEl::MoveTo(p) => b.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => b.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(c, p) => b.quad_to(c.x as f32, c.y as f32, p.x as f32, p.y as f32),
            PathEl::CurveTo(c1, c2, p) => b.cubic_to(c1.x as f32, c1.y as f32, c2.x as f32, c2.y as f32, p.x as f32, p.y as f32),
            PathEl::ClosePath => b.close(),
        }
    }
    b.finish()
}

/// The longest side of an image tile scaled ahead of repeating it, in device pixels.
const MAX_TILE: u32 = 4096;

const IMAGE_PIXELS_SHOWN_FROM_MAGNIFICATION: f64 = 2.0;

fn pixels_when_magnified(prep: Prepared, device_scale: f64) -> Prepared {
    let Prepared::Pattern { pixmap, mode, quality, opacity, transform } = prep else { return prep };
    let image_scale = f64::from(transform.sx * transform.sy - transform.kx * transform.ky).abs().sqrt();
    let magnification = device_scale * image_scale;
    let quality = if magnification >= IMAGE_PIXELS_SHOWN_FROM_MAGNIFICATION { FilterQuality::Nearest } else { quality };
    Prepared::Pattern { pixmap, mode, quality, opacity, transform }
}

/// An image pattern shown smaller than its pixels, straight, drawn `within` bounds under `xf` (local
/// → device) on a `limit`-sized pixmap: replaced by the device pixels it covers, each the average
/// of the image under it (see [`crate::resample`]), laid on the pixel grid. Others as they are.
fn averaged_when_shrunk(prep: Prepared, within: tiny_skia::Rect, xf: Affine, limit: (u32, u32)) -> Prepared {
    let Prepared::Pattern { pixmap, mode: tiny_skia::SpreadMode::Pad, opacity, transform, .. } = &prep else { return prep };
    on_device_pixels(within, xf, limit, *opacity, |device, area, clip| {
        crate::resample::area_averaged(pixmap, device.pre_concat(*transform), area, clip)
    })
    .unwrap_or(prep)
}

/// Image paint `p` of a `w` × `h` box, straight, drawn `within` bounds under `xf` (local → device) on a
/// `limit`-sized pixmap as the system scales it ([`crate::resample::system`]). `None` for others.
fn scaled_by_the_system(ctx: &Ctx, p: &Paint, (w, h): (f64, f64), within: tiny_skia::Rect, xf: Affine, limit: (u32, u32)) -> Option<Prepared> {
    let PaintKind::Image(img) = &p.kind else { return None };
    if !(ctx.system_edges && !ctx.magnified_image_pixels && p.visible && p.opacity > 0.0) {
        return None;
    }
    let device = ts_transform(xf);
    if img.scale_mode == ImageScaleMode::Tile {
        return system_tile(ctx, img, device, p.opacity.clamp(0.0, 1.0));
    }
    let takes = |placed| crate::resample::takes(device.pre_concat(placed));
    let (image, transform) = crate::paint::whole_image(img, (w, h), ctx.time, ctx.doc, takes)?;
    let covers = crate::paint::covers_box(img, f64::from(image.width()), f64::from(image.height()), w, h);
    // Drawn past the box too: round it, as a stroke.
    let past = [-within.left(), -within.top(), within.right() - w as f32, within.bottom() - h as f32].iter().any(|v| *v > 1e-3);
    let drawing = as_drawn(ctx, img, &image, transform);
    // A drawing ends where it ends, also within a pixel that the outline covers no more of: that has its share of both.
    let ends = drawing.is_some();
    let (image, transform) = drawing.unwrap_or((image, transform));
    on_device_pixels(within, xf, limit, p.opacity.clamp(0.0, 1.0), |device, area, clip| {
        let clip = if ends { clip.round_out().map_or(clip, |r| r.to_rect()) } else { clip };
        let edge = match (ends || !covers, img.own_edge) {
            (false, own) if past || !own => crate::resample::Edge::GoesOn,
            (_, true) => crate::resample::Edge::Own,
            _ => crate::resample::Edge::Shared,
        };
        crate::resample::system(&image, device.pre_concat(transform), area, clip, edge)
    })
}

/// `image`, placed by `to_box`, that `img` shows, where that was made from a drawing, as the system has it: the drawing
/// at its own size, a pixel to a point of what is exported, which is scaled from there as any picture is.
fn as_drawn(ctx: &Ctx, img: &ImagePaint, image: &Pixmap, to_box: Transform) -> Option<(std::sync::Arc<Pixmap>, Transform)> {
    let (w, h) = figcraft_format::drawing::size_of(&ctx.doc.images.get(&img.image)?.bytes()?)?;
    let side = |v: f64| (v * ctx.scale).round().clamp(1.0, 16_384.0) as u32;
    let area = IntRect::from_xywh(0, 0, side(w), side(h))?;
    let less = (area.width() as f32 / image.width() as f32, area.height() as f32 / image.height() as f32);
    let small = crate::resample::area_averaged(image, Transform::from_scale(less.0, less.1), area, area.to_rect())?;
    Some((std::sync::Arc::new(small), to_box.pre_scale(1.0 / less.0, 1.0 / less.1)))
}

/// Gradient paint `p` of a `w` × `h` box, drawn `within` bounds under `xf` (local → device) on a
/// `limit`-sized pixmap as the system draws it ([`crate::shading::system`]). `None` for others.
fn shaded_by_the_system(ctx: &Ctx, p: &Paint, (w, h): (f64, f64), within: tiny_skia::Rect, xf: Affine, limit: (u32, u32)) -> Option<Prepared> {
    let PaintKind::Gradient(g) = &p.kind else { return None };
    if !(ctx.system_edges && p.visible && p.opacity > 0.0) {
        return None;
    }
    let size = (crate::paint::paint_side(w), crate::paint::paint_side(h));
    let b = within.transform(ts_transform(xf))?;
    let corner = (snap_px(b.left().into()).floor() as i32, snap_px(b.top().into()).floor() as i32);
    on_device_pixels(within, xf, limit, 1.0, |_, area, _| {
        // The system starts the pattern where it starts to draw: past the export's edge there is nothing.
        let corner = if ctx.whole { (area.x(), area.y()) } else { corner };
        crate::shading::system(g, size, p.opacity.clamp(0.0, 1.0), xf, area, corner)
    })
}

/// The tiles of image paint `img`, upright and drawn by `device` (local → device), as the system
/// repeats them: one tile scaled to whole device pixels, rounded up, then laid side by side.
fn system_tile(ctx: &Ctx, img: &ImagePaint, device: Transform, opacity: f32) -> Option<Prepared> {
    let upright = device.kx == 0.0 && device.ky == 0.0 && device.sx > 0.0 && device.sy > 0.0;
    let plain = img.rotation.rem_euclid(4) == 0 && img.tile_transform == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let whole = ImagePaint { scale_mode: ImageScaleMode::Fill, ..img.clone() };
    if !(upright && plain && img.scale.is_finite() && img.scale > 0.0) {
        return None;
    }
    let (image, _) = crate::paint::whole_image(&whole, (1.0, 1.0), ctx.time, ctx.doc, |_| true)?;
    let side = |pixels: u32, scale: f32| (f64::from(pixels) * img.scale * f64::from(scale) - 1e-3).ceil().max(1.0);
    let (tw, th) = (side(image.width(), device.sx), side(image.height(), device.sy));
    if tw > f64::from(MAX_TILE) || th > f64::from(MAX_TILE) {
        return None;
    }
    let onto = Transform::from_scale(tw as f32 / image.width() as f32, th as f32 / image.height() as f32);
    let area = IntRect::from_xywh(0, 0, tw as u32, th as u32)?;
    let pixmap = if (tw as u32, th as u32) == (image.width(), image.height()) {
        image
    } else {
        std::sync::Arc::new(crate::resample::system(&image, onto, area, area.to_rect(), crate::resample::Edge::Shared)?)
    };
    Some(Prepared::Pattern {
        pixmap,
        mode: tiny_skia::SpreadMode::Repeat,
        quality: FilterQuality::Nearest,
        opacity,
        transform: Transform::from_scale(1.0 / device.sx, 1.0 / device.sy),
    })
}

/// The device pixels bounds `within` cover under `xf` (local → device) on a `limit`-sized pixmap,
/// as `draw`n: given local → device, their area, and the bounds there.
fn on_device_pixels(
    within: tiny_skia::Rect,
    xf: Affine,
    limit: (u32, u32),
    opacity: f32,
    draw: impl FnOnce(Transform, IntRect, tiny_skia::Rect) -> Option<Pixmap>,
) -> Option<Prepared> {
    let device = ts_transform(xf);
    let clip = within.transform(device)?;
    let area = int_rect(Rect::new(clip.left().into(), clip.top().into(), clip.right().into(), clip.bottom().into()), limit)?;
    let back = device.invert()?;
    Some(Prepared::Pattern {
        pixmap: std::sync::Arc::new(draw(device, area, clip)?),
        mode: tiny_skia::SpreadMode::Pad,
        quality: FilterQuality::Nearest,
        opacity,
        transform: back.pre_translate(area.x() as f32, area.y() as f32),
    })
}

/// What paints cover: `path`, filled by `rule`, and the bounds the layer's outline keeps them
/// `within` (the path's own, unless an outline cuts it later).
#[derive(Clone, Copy)]
struct PaintArea<'a> {
    path: &'a tiny_skia::Path,
    rule: FillRule,
    within: tiny_skia::Rect,
    /// `path` as it was worked out.
    own: Option<&'a BezPath>,
    /// The letters `path` is made up of, each filled by itself as the system's text drawing does.
    letters: &'a [tiny_skia::Path],
}

impl<'a> PaintArea<'a> {
    fn new(path: &'a tiny_skia::Path, rule: FillRule) -> Self {
        PaintArea { path, rule, within: path.bounds(), own: None, letters: &[] }
    }

    /// That of `own`, which `path` holds.
    fn of(path: &'a tiny_skia::Path, own: &'a BezPath, rule: FillRule) -> Self {
        PaintArea { own: Some(own), ..PaintArea::new(path, rule) }
    }
}

/// Paint `paints` `on` an area, bottom first. Each blends by its own mode with what lies under it:
/// within a layer that isn't pass-through (`isolate`), only with the paints below it in the list,
/// the list then laid over the canvas as one (the reference tool's: a shape's fills on a
/// coloured backdrop, a plus-lighter or luminosity fill over a translucent one, come out the
/// same with or without effects on the shape); a pass-through frame's paints blend with the
/// backdrop too.
fn fill_with(pix: &mut Pixmap, on: PaintArea, paints: &[Paint], w: f64, h: f64, xf: Affine, ctx: &Ctx, isolate: bool) {
    let blended = |p: &Paint| p.visible && p.opacity > 0.0 && !matches!(p.blend, BlendMode::Normal | BlendMode::PassThrough);
    if isolate && paints.iter().any(blended) {
        let area = on
            .path
            .bounds()
            .transform(ts_transform(xf))
            .and_then(|b| int_rect(Rect::new(b.left().into(), b.top().into(), b.right().into(), b.bottom().into()), (pix.width(), pix.height())));
        // Past the layer budget, the paints blend with the canvas too rather than not draw.
        if let Some(r) = area
            && let Some(_held) = crate::layer_budget::Held::take(r.width(), r.height(), 1)
            && let Some(mut alone) = Pixmap::new(r.width(), r.height())
        {
            let at = Affine::translate((-f64::from(r.x()), -f64::from(r.y()))) * xf;
            paint_each(&mut alone, on, paints, w, h, at, &Ctx { cut: None, ..*ctx }, None);
            ctx.lay(pix, (r.x(), r.y()), &alone, 1.0, BlendMode::Normal);
            return;
        }
    }
    paint_each(pix, on, paints, w, h, xf, ctx, None);
}

/// Paint `paints` `on` an area of `pix`, each by its own blend mode.
fn paint_each(pix: &mut Pixmap, on: PaintArea, paints: &[Paint], w: f64, h: f64, xf: Affine, ctx: &Ctx, mask: Option<&Mask>) {
    let PaintArea { path, rule, within, own, letters } = on;
    let scale = xf.determinant().abs().sqrt();
    let image = Image::of(pix, ctx.under);
    let shape = |xf: Affine, at| Exact { path, own: own.map(|p| (p, xf)), on: Some(image.at_pixel(at)) };
    let fill = |pix: &mut Pixmap, paint: &tiny_skia::Paint, xf: Affine, at| {
        let t = ts_transform(xf);
        if letters.is_empty() {
            crate::fine_edges::fill(pix, shape(xf, at), paint, rule, t, ctx.system_edges);
        }
        for letter in letters {
            crate::fine_edges::fill_letter(pix, letter, paint, t);
        }
    };
    // An image picks its copy by the direction shown the most device pixels (a layer can be squeezed).
    let [a, b, c, d, ..] = xf.as_coeffs();
    let stretch = crate::paint::max_stretch(a, b, c, d);
    for p in paints {
        let limit = (pix.width(), pix.height());
        let prep = if let Some(prep) = scaled_by_the_system(ctx, p, (w, h), within, xf, limit) {
            prep
        } else if let Some(prep) = shaded_by_the_system(ctx, p, (w, h), within, xf, limit) {
            prep
        } else {
            let k = if matches!(p.kind, PaintKind::Image(_)) { stretch } else { scale };
            let preview = if matches!(p.kind, PaintKind::Pattern(_)) { ctx.canvas } else { ctx.preview };
            let Some(prep) = prepare_at(p, w, h, k, ctx.doc, (ctx.time, ctx.live.time), preview) else { continue };
            let prep = if ctx.magnified_image_pixels && matches!(p.kind, PaintKind::Image(_)) { pixels_when_magnified(prep, scale) } else { prep };
            if matches!(p.kind, PaintKind::Image(_)) { averaged_when_shrunk(prep, within, xf, limit) } else { prep }
        };
        let paint = tiny_skia::Paint { shader: prep.shader(), anti_alias: true, blend_mode: ts_blend(p.blend), ..Default::default() };
        if crate::paint::own_blend(p.blend) {
            // No tiny-skia mode: the paint alone over its pixels, then blended in.
            let area = path
                .bounds()
                .transform(ts_transform(xf))
                .and_then(|b| int_rect(Rect::new(b.left().into(), b.top().into(), b.right().into(), b.bottom().into()), (pix.width(), pix.height())));
            let Some(r) = area else { continue };
            // Past the layer budget, the paint draws in the nearest mode tiny-skia has instead.
            let held = crate::layer_budget::Held::take(r.width(), r.height(), 1);
            let Some(mut alone) = held.as_ref().and_then(|_| Pixmap::new(r.width(), r.height())) else {
                // Not in one that can turn black there: then the paint covers instead.
                let nearest = if crate::tones::has(paint.blend_mode) { tiny_skia::BlendMode::SourceOver } else { paint.blend_mode };
                pix.fill_path(path, &tiny_skia::Paint { blend_mode: nearest, ..paint }, rule, ts_transform(xf), mask);
                continue;
            };
            let t = Affine::translate((-f64::from(r.x()), -f64::from(r.y()))) * xf;
            let over = tiny_skia::Paint { blend_mode: tiny_skia::BlendMode::SourceOver, ..paint };
            fill(&mut alone, &over, t, (r.x(), r.y()));
            ctx.lay(pix, (r.x(), r.y()), &alone, 1.0, p.blend);
            continue;
        }
        if let (Some(clips), true) = (ctx.cut, ctx.system_edges && mask.is_none() && letters.is_empty())
            && crate::fine_edges::fill_within(pix, shape(xf, (0, 0)), &paint, rule, ts_transform(xf), |edges, at| clips.through(edges, at, ctx.under))
        {
            continue;
        }
        ctx.step(pix, |pix| match mask {
            None => fill(pix, &paint, xf, (0, 0)),
            _ => pix.fill_path(path, &paint, rule, ts_transform(xf), mask),
        });
    }
}

/// Stroke outline cache: (geometry hash) → outline path.
fn stroke_cache() -> &'static Mutex<PathCache> {
    static C: OnceLock<Mutex<PathCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(PathCache::new(4096)))
}

pub(crate) fn hash_path(p: &BezPath, h: &mut impl Hasher) {
    for el in p.elements() {
        use figcraft_geom::kurbo::PathEl::*;
        match *el {
            MoveTo(a) | LineTo(a) => (0u8, a.x.to_bits(), a.y.to_bits()).hash(h),
            QuadTo(a, b) => (1u8, a.x.to_bits(), a.y.to_bits(), b.x.to_bits(), b.y.to_bits()).hash(h),
            CurveTo(a, b, c) => (2u8, a.x.to_bits(), a.y.to_bits(), b.x.to_bits(), b.y.to_bits(), c.x.to_bits(), c.y.to_bits()).hash(h),
            ClosePath => 3u8.hash(h),
        }
    }
}

/// Per-side strokes on rectangles and frames (a ring under non-zero winding too), if `n` has them.
fn side_strokes(n: &Node) -> Option<Arc<BezPath>> {
    let props = &n.stroke;
    let sides = props.sides?;
    if !n.kind.has_independent_corners() {
        return None;
    }
    let c = &n.corners;
    // A dynamic stroke wobbles each side's band along the shape's own path.
    Some(Arc::new(if props.dynamic.is_some() {
        cut_side_strokes(n, &figcraft_doc::geometry::shape_path(n)?, sides)
    } else if c.uniform() == Some(0.0) {
        figcraft_pathops::rect_side_strokes(n.width, n.height, sides, props.align)
    } else if c.style.is_round() {
        let rounded = if c.smooth_by_side { figcraft_geom::rounded_rect_by_side } else { figcraft_geom::rounded_rect };
        figcraft_pathops::side_strokes_along(rounded, n.width, n.height, c.radii, c.smoothing, sides, props.align)
    } else {
        cut_side_strokes(n, &figcraft_doc::geometry::shape_path(n)?, sides)
    }))
}

/// A plain stroke: no dashes, width profile, brush or wobble.
fn plain_stroke(n: &Node) -> bool {
    let props = &n.stroke;
    props.dashes.is_empty() && props.profile().is_none() && props.brush.is_none() && props.dynamic.is_none()
}

/// Whether a closed node's inside/outside stroke is an even-odd ring of two outlines ([`ring`]).
fn ring_stroke(n: &Node, closed: bool) -> bool {
    let props = &n.stroke;
    plain_stroke(n) && closed && props.align != StrokeAlign::Center
        // An outside ring grows square corners as miters; other joins take the generic outline.
        && !(props.align == StrokeAlign::Outside && props.join != StrokeJoin::Miter && n.corners.radii.contains(&0.0))
        // Inside, the corners moved in by the weight must still fit the box moved in, or the ring
        // would refit them and its band would narrow round the corner. (Outside they always fit,
        // and a weight that fits also fits at half.)
        && (props.align != StrokeAlign::Inside || offset_corners_fit(n, props.weight))
}

/// Whether `n`'s drawn corner radii, moved `inset` inwards, still fit its box moved in as much, so
/// [`ring`] offsets them as they are. True for a shape [`ring`] doesn't draw as a rounded box, or
/// one inset to nothing.
fn offset_corners_fit(n: &Node, inset: f64) -> bool {
    let (ww, hh) = (n.width - 2.0 * inset, n.height - 2.0 * inset);
    if !(ww > 0.0 && hh > 0.0 && n.corners.style.is_round() && n.corners.smoothing == 0.0) {
        return true;
    }
    let moved = figcraft_geom::fit_radii(n.width, n.height, n.corners.radii).map(|r| if r > 0.0 { (r - inset).max(0.0) } else { 0.0 });
    figcraft_geom::fit_radii(ww, hh, moved).iter().zip(moved).all(|(a, b)| (a - b).abs() <= 1e-9 * b.max(1.0))
}

/// A rect's or full ellipse's outline moved `inset` inwards (outwards when negative), `None` for
/// other shapes or one inset to nothing.
pub(crate) fn ring(n: &Node, inset: f64) -> Option<BezPath> {
    let (x0, y0, ww, hh) = (inset, inset, n.width - 2.0 * inset, n.height - 2.0 * inset);
    if ww <= 0.0 || hh <= 0.0 {
        return None;
    }
    match n.kind {
        NodeKind::Rectangle
        | NodeKind::Frame
        | NodeKind::Component { .. }
        | NodeKind::ComponentSet { .. }
        | NodeKind::Instance { .. }
        | NodeKind::Section { .. }
            if n.corners.style.is_round() && n.corners.smoothing == 0.0 =>
        {
            // The drawn (fitted) radii, offset: a constant-width band round the corner as drawn.
            let radii = figcraft_geom::fit_radii(n.width, n.height, n.corners.radii).map(|r| if r > 0.0 { (r - inset).max(0.0) } else { 0.0 });
            let mut p = figcraft_geom::rounded_rect(ww, hh, radii, 0.0);
            p.apply_affine(Affine::translate((x0, y0)));
            Some(p)
        }
        NodeKind::Ellipse { sweep, inner, .. } if figcraft_geom::full_sweep(sweep) && inner == 0.0 => {
            Some(figcraft_geom::kurbo::Ellipse::from_rect(Rect::new(x0, y0, x0 + ww, y0 + hh)).to_path(0.05))
        }
        _ => None,
    }
}

/// Stroke each side at its own weight, meeting its neighbours on the corner bisectors.
fn cut_side_strokes(n: &Node, path: &BezPath, sides: [f64; 4]) -> BezPath {
    let band = |weight| figcraft_pathops::stroke_outline(path, &figcraft_doc::StrokeProps { weight, sides: None, ..n.stroke.clone() }, true);
    if sides.iter().all(|w| *w == sides[0]) {
        // Side strokes fill even-odd: a centred band (non-zero, where a wobble or brush overlaps
        // itself) is simplified first, as the cut sides below are by their boolean.
        let b = band(sides[0]);
        return if n.stroke.align == StrokeAlign::Center { figcraft_pathops::simplify(&b).unwrap_or(b) } else { b };
    }
    let (w, h) = (n.width, n.height);
    let mid = w.min(h) / 2.0;
    let inner = [(mid, mid), (w - mid, mid), (w - mid, h - mid), (mid, h - mid)];
    let mut out = BezPath::new();
    for (i, weight) in sides.into_iter().enumerate().filter(|(_, weight)| *weight > 0.0) {
        let stroke = band(weight);
        let b = stroke.bounding_box();
        let pad = 1.0 + (-b.x0).max(-b.y0).max(b.x1 - w).max(b.y1 - h).max(0.0);
        let outer = [(-pad, -pad), (w + pad, -pad), (w + pad, h + pad), (-pad, h + pad)];
        let next = (i + 1) % 4;
        let mut side = BezPath::new();
        side.move_to(outer[i]);
        side.line_to(outer[next]);
        side.line_to(inner[next]);
        side.line_to(inner[i]);
        side.close_path();
        if let Ok(part) = figcraft_pathops::boolean_step(&stroke, &side, figcraft_doc::BoolOp::Intersect) {
            out.extend(part.elements().iter().copied());
        }
    }
    out
}

/// A text layout's glyph outlines grouped by style, in style order: each style's glyphs, then its
/// decorations, in the layout's own space (as the canvas and PDF group them).
pub fn text_style_paths(layout: &figcraft_text::TextLayout) -> std::collections::BTreeMap<usize, BezPath> {
    let mut by_style: std::collections::BTreeMap<usize, BezPath> = std::collections::BTreeMap::new();
    for g in &layout.glyphs {
        by_style.entry(g.style).or_default().extend(g.path().elements().iter().copied());
    }
    for d in &layout.decorations {
        by_style.entry(d.style).or_default().extend(d.path().elements().iter().copied());
    }
    by_style
}

/// The areas text layer `n`'s strokes paint, a style at a time in its layout's own space, with how
/// far down the layer that space sits. Stroked there and moved after, a wobble or brush seeded
/// along the glyphs draws as the canvas draws it.
pub fn text_stroke_areas(n: &Node) -> Option<(Vec<Arc<BezPath>>, f64)> {
    let (layout, dy) = figcraft_text::layout_node(n)?;
    Some((text_style_paths(&layout).values().map(|g| stroke_area(n, g, true)).collect(), dy))
}

/// The stroke area of a node in local coordinates.
pub fn stroke_area(n: &Node, path: &BezPath, closed: bool) -> Arc<BezPath> {
    if let Some(p) = side_strokes(n) {
        return p;
    }
    // Rect/ellipse inside/outside strokes without booleans: an even-odd ring of two outlines.
    if ring_stroke(n, closed) {
        let w = n.stroke.weight;
        let (outer, inner) = match n.stroke.align {
            StrokeAlign::Inside => (ring(n, 0.0), ring(n, w)),
            _ => (ring(n, -w), ring(n, 0.0)),
        };
        if let Some(mut o) = outer {
            if let Some(i) = inner {
                o.extend(i.elements().iter().copied());
            }
            return Arc::new(o);
        }
    }
    cached_stroke_outline(n, path, closed)
}

/// What a closed node with outline `path` (filled by `rule`) fills under an inside or outside
/// stroke that hides what is under it: out to the middle of the stroke, so the fill neither shows
/// at the stroke's outer edge (a light fringe on an inside stroke) nor leaves a gap at its inner
/// edge (what is behind showing between an outside stroke and the fill) (#2635). `None`: fill
/// `path` as it is.
pub(crate) fn fill_to_stroke_middle(n: &Node, path: &BezPath, rule: FillRule) -> Option<(Arc<BezPath>, FillRule)> {
    let props = &n.stroke;
    let opaque = n
        .strokes
        .iter()
        .rev()
        .find(|p| p.visible && p.opacity > 0.0)
        .is_some_and(|p| p.blend == BlendMode::Normal && p.opacity >= 1.0 && matches!(p.kind, PaintKind::Solid { color } if color.a >= 1.0));
    if !(opaque && plain_stroke(n) && props.sides.is_none() && props.align != StrokeAlign::Center && n.has_visible_stroke()) {
        return None;
    }
    let half = match props.align {
        StrokeAlign::Inside => props.weight / 2.0,
        _ => -props.weight / 2.0,
    };
    if ring_stroke(n, true)
        && let Some(r) = ring(n, half)
    {
        return Some((Arc::new(r), FillRule::Winding));
    }
    // shortcut: even-odd outlines (booleans, even-odd networks) keep filling as they are, until
    // the boolean below reads them by their own rule.
    if rule != FillRule::Winding {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_path(path, &mut h);
    ("fill to stroke middle", props.weight.to_bits(), props.align as u8, props.join as u8, props.miter_limit.to_bits()).hash(&mut h);
    let key = h.finish();
    let cached = locked(stroke_cache()).get(key);
    let out = match cached {
        Some(p) => p,
        None => {
            let centre = figcraft_pathops::stroke_center(path, props.weight, props);
            let op = if half > 0.0 { figcraft_doc::BoolOp::Subtract } else { figcraft_doc::BoolOp::Union };
            let p = Arc::new(figcraft_pathops::boolean_step(path, &centre, op).ok()?);
            locked(stroke_cache()).insert(key, p.clone());
            p
        }
    };
    Some((out, FillRule::EvenOdd))
}

/// The stroke a boolean operand contributes: like [`stroke_area`], but never an even-odd ring
/// (boolean folding uses non-zero winding).
fn operand_stroke(n: &Node, path: &BezPath, closed: bool) -> Arc<BezPath> {
    side_strokes(n).unwrap_or_else(|| cached_stroke_outline(n, path, closed))
}

/// A non-zero stroke outline (cached), shared by painting and boolean operands.
fn cached_stroke_outline(n: &Node, path: &BezPath, closed: bool) -> Arc<BezPath> {
    let props = &n.stroke;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_path(path, &mut h);
    (props.weight.to_bits(), props.align as u8, props.cap_start as u8, props.cap_end as u8, props.join as u8, props.miter_limit.to_bits(), closed)
        .hash(&mut h);
    for d in &props.dashes {
        d.to_bits().hash(&mut h);
    }
    props.dashes.len().hash(&mut h);
    props.dash_cap.map(|c| c as u8).hash(&mut h);
    // Points' own caps and joins and the fill rule Inside/Outside clip by (vector networks).
    let net = match &n.kind {
        NodeKind::Vector { network } => Some(network),
        _ => None,
    };
    net.is_some_and(|n| n.regions.iter().any(|r| r.winding == figcraft_doc::WindingRule::EvenOdd)).hash(&mut h);
    // What is filled: only the fill's outline is aligned (other segments are stroked on their
    // centre), and the path alone doesn't say which segments the loops' numbers mean.
    for r in net.map(|n| n.regions.as_slice()).unwrap_or_default() {
        r.loops.hash(&mut h);
    }
    for s in net.map(|n| n.segments.as_slice()).unwrap_or_default() {
        (s.a, s.b, s.ta.0.to_bits(), s.ta.1.to_bits(), s.tb.0.to_bits(), s.tb.1.to_bits()).hash(&mut h);
    }
    for v in net.map(|n| n.vertices.as_slice()).unwrap_or_default() {
        (v.x.to_bits(), v.y.to_bits(), v.cap.map(|c| c as u8), v.join.map(|j| j as u8)).hash(&mut h);
    }
    for p in props.profile().map(|p| p.points.as_slice()).unwrap_or_default() {
        (p.t.to_bits(), p.scale.to_bits(), p.bias.to_bits()).hash(&mut h);
    }
    if let Some(b) = &props.brush {
        (&b.preset, b.spacing.to_bits(), b.size_jitter.to_bits(), b.rotation_jitter.to_bits(), b.scatter.to_bits(), b.seed, b.reversed).hash(&mut h);
    }
    if let Some(d) = &props.dynamic {
        ("dynamic", d.frequency.to_bits(), d.wiggle.to_bits(), d.smoothing.to_bits()).hash(&mut h);
    }
    let key = h.finish();
    if let Some(p) = locked(stroke_cache()).get(key) {
        return p;
    }
    // Points with styles of their own are stroked on the network as drawn (smoothed corners in).
    let drawn = net.map(|network| figcraft_doc::geometry::drawn_network(network, n.corners.smoothing));
    let out = Arc::new(figcraft_pathops::stroke_outline_of(path, props, closed, drawn.as_deref()));
    locked(stroke_cache()).insert(key, out.clone());
    out
}

/// A node's painted stroke area in local coordinates with the rule to fill it by (`None` without a
/// visible stroke or geometry). Text strokes follow its glyphs and aren't covered.
pub fn stroke_fill(doc: &Document, n: &Node) -> Option<(Arc<BezPath>, FillRule)> {
    if !n.has_visible_stroke() {
        return None;
    }
    let closed = figcraft_doc::geometry::is_closed(n) || matches!(n.kind, NodeKind::BooleanOp { .. });
    let geom = match &n.kind {
        NodeKind::BooleanOp { .. } => node_outline(doc, n).map(|(p, _)| p),
        NodeKind::Text(_) | NodeKind::Group | NodeKind::Page { .. } => None,
        _ => figcraft_doc::geometry::stroke_geometry(n),
    }?;
    Some((stroke_area(n, &geom, closed), stroke_rule(n, closed)))
}

/// Even-odd ring paths need the even-odd rule; everything else non-zero.
pub(crate) fn stroke_rule(n: &Node, closed: bool) -> FillRule {
    if n.stroke.sides.is_some() || (n.stroke.dashes.is_empty() && closed && n.stroke.align != StrokeAlign::Center) {
        FillRule::EvenOdd
    } else {
        FillRule::Winding
    }
}

/// The geometry a node fills, in local space: shapes, booleans (computed from children) and text
/// (glyph outlines). Groups and pages have none.
pub fn node_outline(doc: &Document, n: &Node) -> Option<(BezPath, FillRule)> {
    node_outline_at(doc, n, 0)
}

/// A boolean group's result, `depth` levels into a nesting. The error: an operand that can't be
/// read as drawn, or a fold (its own or a nested boolean's) past the path operations' caps, which
/// refuses the whole group rather than leave that operand out.
fn boolean_outline(doc: &Document, n: &Node, op: figcraft_doc::BoolOp, depth: usize) -> Result<BezPath, PathOpsError> {
    let mut operands: Vec<(BezPath, figcraft_doc::BoolOp)> = Vec::new();
    for c in n.children.iter().filter_map(|c| doc.node(*c)).filter(|c| c.visible) {
        let Some((mut p, rule)) = subtree_outline_at(doc, c, depth + 1, true)? else { continue };
        p.apply_affine(c.transform);
        // The fold reads operands non-zero. An even-odd one (a vector with holes) is
        // normalized first; a nested boolean's result already is.
        if rule == FillRule::EvenOdd && !matches!(c.kind, NodeKind::BooleanOp { .. }) {
            p = crate::boolean::solid_operand(p, true)?;
        }
        operands.push((p, c.bool_op.unwrap_or(op)));
    }
    // The group's corner radius rounds what is still sharp in the fold.
    crate::boolean::result_try(&operands, n.corners.radii[0], n.corners.smoothing)
}

/// [`node_outline_at`] for a boolean operand: a nested boolean's refusal is the error.
fn operand_outline_at(doc: &Document, n: &Node, depth: usize) -> Result<Option<(BezPath, FillRule)>, PathOpsError> {
    match &n.kind {
        NodeKind::BooleanOp { op } => boolean_outline(doc, n, *op, depth).map(|p| Some((p, FillRule::EvenOdd))),
        _ => Ok(node_outline_at(doc, n, depth)),
    }
}

/// [`node_outline`] `depth` levels into a boolean or group nesting (one budget for both).
fn node_outline_at(doc: &Document, n: &Node, depth: usize) -> Option<(BezPath, FillRule)> {
    match &n.kind {
        // Past the path operations' caps the group has no outline: it draws without its result.
        NodeKind::BooleanOp { op } => boolean_outline(doc, n, *op, depth).map_or_else(crate::boolean::refusal, Some).map(|p| (p, FillRule::EvenOdd)),
        NodeKind::Text(_) => {
            let (l, dy) = figcraft_text::layout_node(n)?;
            let mut p = l.to_path();
            p.apply_affine(Affine::translate((0.0, dy)));
            Some((p, FillRule::Winding))
        }
        NodeKind::Vector { network } => {
            let drawn = figcraft_doc::geometry::drawn_network(network, n.corners.smoothing);
            let net = drawn.as_ref();
            if network.regions.iter().any(|r| r.fills.is_some() || r.paint_space.is_some()) {
                let mut areas = BezPath::new();
                for (i, region) in net.regions.iter().enumerate() {
                    let paints = region.fills.as_deref().unwrap_or(&n.fills);
                    if !paints.iter().any(|p| p.visible) {
                        continue;
                    }
                    let Some(path) = net.region_path(i) else { continue };
                    let even_odd = region.winding == figcraft_doc::WindingRule::EvenOdd;
                    if let Ok(normalized) = figcraft_pathops::simplify_with_rule(&path, even_odd) {
                        areas.extend(normalized.elements().iter().copied());
                    } else {
                        // Invalid geometry still gets the renderer's best-effort path.
                        areas.extend(path.elements().iter().copied());
                    }
                }
                let silhouette = figcraft_pathops::simplify(&areas).unwrap_or(areas);
                return Some((silhouette, FillRule::Winding));
            }
            let rule =
                if network.regions.iter().any(|r| r.winding == figcraft_doc::WindingRule::EvenOdd) { FillRule::EvenOdd } else { FillRule::Winding };
            Some((net.fill_path(), rule))
        }
        _ => figcraft_doc::geometry::shape_path(n).map(|p| (p, FillRule::Winding)),
    }
}

/// The union outline of a node and its descendants (for booleans of groups/frames).
pub fn subtree_outline(doc: &Document, n: &Node, depth: usize) -> Option<(BezPath, FillRule)> {
    // Only boolean operands are cleaned up, so this never fails.
    subtree_outline_at(doc, n, depth, false).ok().flatten()
}

/// Boolean operands with only a stroke contribute the painted band, not their interior.
/// As an operand (`stroke_only`), a group's pieces are each normalized before they are laid side
/// by side, so they add up to their union under the non-zero rule (holes and mirrored layers too);
/// a piece that can't be normalized is the error.
fn subtree_outline_at(doc: &Document, n: &Node, depth: usize, stroke_only: bool) -> Result<Option<(BezPath, FillRule)>, PathOpsError> {
    if depth > 64 {
        return Ok(None);
    }
    let piece = |p: BezPath, rule: FillRule| if stroke_only { crate::boolean::solid_operand(p, rule == FillRule::EvenOdd) } else { Ok(p) };
    Ok(match &n.kind {
        NodeKind::Group | NodeKind::Frame | NodeKind::Component { .. } | NodeKind::Instance { .. } if !n.children.is_empty() => {
            let mut out = BezPath::new();
            if n.kind.is_frame_like()
                && let Some(p) = figcraft_doc::geometry::shape_path(n)
            {
                if n.fills.iter().any(|f| f.visible) {
                    out.extend(piece(p, FillRule::Winding)?.elements().iter().copied());
                } else if stroke_only && n.has_visible_stroke() {
                    out.extend(piece((*operand_stroke(n, &p, true)).clone(), FillRule::Winding)?.elements().iter().copied());
                }
            }
            let mut done = Ok(());
            // Each copy of a repeated group's children, as drawn.
            figcraft_doc::each_repeat(doc, n, |t| {
                if done.is_err() {
                    return;
                }
                done = n.children.iter().filter_map(|c| doc.node(*c)).filter(|c| c.visible).try_for_each(|c| {
                    if let Some((mut p, rule)) = subtree_outline_at(doc, c, depth + 1, stroke_only)? {
                        p.apply_affine(t * c.transform);
                        out.extend(piece(p, rule)?.elements().iter().copied());
                    }
                    Ok(())
                });
            });
            done?;
            Some((out, FillRule::Winding))
        }
        _ if stroke_only && !n.fills.iter().any(|p| p.visible) && n.has_visible_stroke() => {
            let Some((path, _)) = operand_outline_at(doc, n, depth)? else { return Ok(None) };
            let path = if matches!(n.kind, NodeKind::Text(_)) { path } else { figcraft_doc::geometry::stroke_geometry(n).unwrap_or(path) };
            let closed = figcraft_doc::geometry::is_closed(n) || matches!(n.kind, NodeKind::BooleanOp { .. });
            Some(((*operand_stroke(n, &path, closed)).clone(), FillRule::Winding))
        }
        _ if stroke_only => operand_outline_at(doc, n, depth)?,
        _ => node_outline_at(doc, n, depth),
    })
}

fn device_rect(xf: Affine, r: Rect) -> Rect {
    figcraft_geom::transform_rect_bbox(xf, r)
}

/// The area text may paint without its glyphs being looked at: its box, generously grown.
fn text_box_bounds(n: &Node) -> Rect {
    n.local_rect().inflate(n.height.max(10.0), n.height.max(10.0) * 0.5)
}

/// Local bounds a node paints into (its box grown by stroke/effect reach, plus unclipped children).
/// Text that overflows its box counts where its glyphs are, so it isn't culled while visible;
/// text greeked at `greek_scale` (see [`lod::greeked`]) paints only inside [`text_box_bounds`].
/// `to_page` is the node's local → page map, for how far its effects reach (see [`local_reach`]).
pub(crate) fn local_paint_bounds(doc: &Document, n: &Node, to_page: Affine, depth: usize, greek_scale: Option<f64>) -> Rect {
    bounds_within(doc, n, to_page, depth, greek_scale, None).0
}

/// Whether `m` scales evenly in every direction (turning, mirroring and moving aside), so a reach
/// on the page is as far in the layer whichever way the layer turns.
fn keeps_shape(m: Affine) -> bool {
    let [a, b, c, d, _, _] = m.as_coeffs();
    let (x, y) = (a * a + b * b, c * c + d * d);
    let tol = 1e-9 * (x + y);
    (x - y).abs() <= tol && (a * c + b * d).abs() <= tol
}

/// How far `reach` page units go in a layer's local units along x and y, under `to_page` (its
/// local → page map): effects are drawn at their size in page units however the layer is scaled,
/// so they reach further in a layer scaled down. A page square of half-size `reach` comes back as
/// the rows of the inverse map, however small the scale (capped where the sums would overflow); a
/// map that collapses the layer keeps `reach`.
fn local_reach(to_page: Affine, reach: f64) -> (f64, f64) {
    let [a, b, c, d, _, _] = to_page.as_coeffs();
    let det = (a * d - b * c).abs();
    if reach <= 0.0 || !reach.is_finite() || !det.is_finite() || det == 0.0 {
        return (reach, reach);
    }
    let along = |u: f64, v: f64| {
        let r = (u.abs() + v.abs()) / det * reach;
        if r.is_nan() { reach } else { r.min(MAX_LOCAL_REACH) }
    };
    (along(d, c), along(b, a))
}

/// The most [`local_reach`] makes of a reach (local units): bounds that large are cut to the view,
/// and grown by it they stay finite.
const MAX_LOCAL_REACH: f64 = 1e150;

/// [`local_paint_bounds`], kept in and read from `memo` when there is one. Also returns how many
/// levels the walk went down, or `None` when the nesting cap cut it short: such bounds depend on
/// the depth they were asked at and aren't kept, and kept bounds are read only where their levels
/// still fit under the cap. They are kept by node, and by the linear part of `to_page` where that
/// stretches unevenly: a repeat can draw a node turned under several such maps (an even one
/// reaches as far in the layer whichever way it turns).
pub(crate) fn bounds_within<'a>(
    doc: &'a Document,
    n: &Node,
    to_page: Affine,
    depth: usize,
    greek_scale: Option<f64>,
    memo: Option<&Bounds<'a>>,
) -> (Rect, Option<usize>) {
    // A layer without children is quicker to work out again than to look up.
    let memo = memo.filter(|_| !n.children.is_empty());
    let linear = (!keeps_shape(to_page)).then(|| {
        let [a, b, c, d, _, _] = to_page.as_coeffs();
        [a, b, c, d].map(f64::to_bits)
    });
    let key = (n.id, greek_scale.map(f64::to_bits), linear);
    if let Some((r, levels)) = memo.and_then(|m| m.paint.borrow().get(&key).copied())
        && depth + levels <= MAX_BOUNDS_DEPTH
    {
        return (r, Some(levels));
    }
    // Effects in page units, but a filled outline's spread in local units: as far as either goes.
    let (fx, fy) = n.outline_spreads().fold(local_reach(to_page, n.effect_paint_reach()), |(x, y), (spread, page)| {
        let (px, py) = local_reach(to_page, page);
        (x.max(spread + px), y.max(spread + py))
    });
    let outline = n.outline_reach();
    let grow = |r: Rect| r.inflate(outline + fx, outline + fy);
    let mut r = grow(n.local_rect());
    let mut levels = Some(0);
    let clips = n.clip && n.kind.is_frame_like();
    if (!clips || n.kind.bounds_follow_children()) && !n.hides_contents() {
        if depth < MAX_BOUNDS_DEPTH {
            let mut below = Some(0);
            let mut kids: Option<Rect> = None;
            // Effects reach as far on the page whichever way a copy turns, unless the page map
            // stretches unevenly: then each turned copy is measured where it is drawn (and not
            // kept, as it is a map of its own).
            let turned = doc.shown_repeat(n).is_some_and(|r| r.kind == figcraft_doc::RepeatKind::Radial) && !keeps_shape(to_page);
            for c in n.children.iter().filter_map(|c| memo.map_or_else(|| doc.node(*c), |m| m.node(doc, *c))) {
                if !c.visible {
                    continue;
                }
                if turned {
                    figcraft_doc::each_repeat(doc, n, |t| {
                        let (cb, c_levels) = bounds_within(doc, c, to_page * t * c.transform, depth + 1, greek_scale, None);
                        below = below.zip(c_levels).map(|(b, l)| b.max(l));
                        let cb = figcraft_geom::transform_rect_bbox(t * c.transform, cb);
                        kids = Some(kids.map_or(cb, |k| k.union(cb)));
                    });
                    continue;
                }
                let (cb, c_levels) = bounds_within(doc, c, to_page * c.transform, depth + 1, greek_scale, memo);
                below = below.zip(c_levels).map(|(b, l)| b.max(l));
                // Where each copy of a repeated group draws the child.
                figcraft_doc::each_repeat(doc, n, |t| {
                    let cb = figcraft_geom::transform_rect_bbox(t * c.transform, cb);
                    kids = Some(kids.map_or(cb, |k| k.union(cb)));
                });
            }
            // This layer's effects apply to what its children paint, past its box included.
            if let Some(k) = kids {
                let (ex, ey) = local_reach(to_page, n.effects_reach());
                r = r.union(if ex > 0.0 || ey > 0.0 { k.inflate(ex, ey) } else { k });
            }
            levels = below.map(|b| b + 1);
        } else if !n.children.is_empty() {
            levels = None;
        }
    }
    // Text can overflow its box.
    if let NodeKind::Text(_) = n.kind {
        r = r.union(grow(text_box_bounds(n)));
        if !greek_scale.is_some_and(|s| lod::greeked(n, s))
            && let Some((l, dy)) = figcraft_text::layout_node(n)
            && let Some(ink) = l.ink_bounds()
        {
            r = r.union(ink + figcraft_geom::kurbo::Vec2::new(0.0, dy));
        }
    }
    if let (Some(m), Some(l)) = (memo, levels) {
        m.paint.borrow_mut().insert(key, (r, l));
    }
    (r, levels)
}

/// The most one effect counts for in [`effect_margin`] (document units): far past any view, and
/// sums of any number of them stay finite.
pub(crate) const MAX_REACH: f64 = 1e12;

/// How far (document units) effects that read outside a node's paint bounds reach: blurs, glass,
/// drop shadows and texture. Culling and partial renders keep this much margin.
///
/// Layer blurs and texture apply one after another, each moving what the one before it moved, so
/// their reaches add up. What the other effects paint goes through them or is cast from their
/// result (drop shadows from the blurred layer, a backdrop blurred with it), so the largest of
/// those reaches comes on top. Each reach counts up to [`MAX_REACH`], so the sum stays finite.
pub fn effect_margin(n: &Node) -> f64 {
    margin_of(n, true)
}

/// [`effect_margin`], with or without what drop shadows reach (`drops`): shadows cast from the
/// layer's outline ([`shadow::outline_caster`]) read none of its pixels.
fn margin_of(n: &Node, drops: bool) -> f64 {
    let visible = || n.effects.iter().filter(|e| e.visible);
    let finite = |m: f64| if m.is_finite() { m.clamp(0.0, MAX_REACH) } else { 0.0 };
    let layer: f64 = visible()
        .map(|e| match &e.kind {
            EffectKind::LayerBlur(b) => b.max_radius() * 2.0,
            EffectKind::Texture(t) => t.radius.abs(),
            _ => 0.0,
        })
        .map(finite)
        .sum();
    let others = visible()
        .map(|e| match &e.kind {
            EffectKind::BackgroundBlur { .. } | EffectKind::Glass(_) => e.backdrop_radius() * 2.0,
            EffectKind::DropShadow(s) if drops => {
                s.radius * 2.0 + s.spread.abs() * figcraft_doc::SPREAD_MITER_LIMIT + s.offset.0.abs() + s.offset.1.abs()
            }
            // Inner shadows cast from around a layer's pixels (groups, image fills with alpha; any
            // image counts here): a layer cut off at the view would cast one from the cut.
            EffectKind::InnerShadow(s)
                if matches!(n.kind, NodeKind::Group) || n.fills.iter().any(|f| matches!(f.kind, PaintKind::Image(_) | PaintKind::Pattern(_))) =>
            {
                s.radius * 2.0 + s.spread.abs() + s.offset.0.abs() + s.offset.1.abs()
            }
            _ => 0.0,
        })
        .map(finite)
        .fold(0.0, f64::max);
    layer + others
}

/// Everything node `id` can paint, in page coordinates: its paint bounds, effects and glyphs of
/// overflowing text included. What a change to the node can affect on screen. Its effects' margin
/// (what they read from outside, see [`effect_margin`]) isn't added again: drawing the area
/// takes in what lies that far off, as culling does.
pub fn paint_bounds(doc: &Document, id: NodeId) -> Option<Rect> {
    let n = doc.node(id)?;
    let world = doc.world_transform(id);
    let local = local_paint_bounds(doc, n, world, 0, None);
    Some(figcraft_geom::transform_rect_bbox(world, local))
}

/// The local → page map of a layer drawn at `xf` (local → device): the view's scale taken out.
fn to_page(ctx: &Ctx, xf: Affine) -> Affine {
    if ctx.scale.is_finite() && ctx.scale > 0.0 { Affine::scale(1.0 / ctx.scale) * xf } else { xf }
}

/// Whether drop shadows are all that asks for a layer of `n`'s own (see [`needs_layer`]): it is
/// opaque, blends as its parent does and has no other effect, and its shadows blend normally
/// (or add nothing). Shadows that blend by another mode are a group among themselves first,
/// which the layer's path makes.
fn shadows_only(n: &Node) -> bool {
    n.opacity >= 0.999
        && matches!(n.blend, BlendMode::Normal | BlendMode::PassThrough)
        && !n.isolates_children()
        && n.effects
            .iter()
            .filter(|e| e.shows())
            .all(|e| matches!(&e.kind, EffectKind::DropShadow(s) if s.blend == BlendMode::Normal || s.color.a <= 0.0))
}

/// Whether the drop shadows of `n` that hide behind it (cast from its outline, see
/// [`shadow::outline_caster`]) show nowhere on a `size` pixmap it is drawn onto at `xf`: a
/// box with a fill that takes in the whole pixmap (close up, a band or patch inside a card).
fn shadows_hidden(n: &Node, xf: Affine, size: (u32, u32)) -> bool {
    // Round corners only: `clip_covers` takes a corner for an arc, and a chamfered or concave
    // one cuts off more.
    (n.kind.is_frame_like() || matches!(n.kind, NodeKind::Rectangle))
        && n.corners.style.is_round()
        && n.fills.iter().any(|f| f.visible)
        // A pixel more all round: a corner filled as straight pieces lies less than that inside its arc.
        && clip_covers(n, Affine::translate((1.0, 1.0)) * xf, (size.0 + 2, size.1 + 2), false)
}

/// The outlines the drop shadows of `n` are cast from in a render at `scale` (`lod`: one that draws
/// small layers as stand-ins, [`Ctx::lod`]), or `None` when they come from the layer's pixels. The
/// retained renderer asks too: what an edit inside `n` redraws depends on it.
pub(crate) fn outline_cast(doc: &Document, n: &Node, lod: bool, scale: f64) -> Option<Vec<shadow::Outline>> {
    if lod || backdrop::has_effects(n) { None } else { shadow::outline_caster_at(doc, n, scale) }
}

/// Whether all there is to `n` is one paint: a fill or a stroke, blended as usual.
fn one_paint(n: &Node) -> bool {
    let plain = n.children.is_empty() && matches!(n.blend, BlendMode::Normal | BlendMode::PassThrough) && !n.effects.iter().any(Effect::shows);
    let shown = |paints: &[Paint]| paints.iter().filter(|p| p.visible && p.opacity > 0.0).count();
    let strokes = if n.has_visible_stroke() { shown(&n.strokes) } else { 0 };
    let one = |fills: &[Paint]| shown(fills) + strokes <= 1;
    let own = |s: &figcraft_doc::TextStyle| s.fills.as_ref().is_none_or(|f| one(f));
    let letters = if let NodeKind::Text(t) = &n.kind { own(&t.style) && t.runs.iter().all(|r| own(&r.style)) } else { true };
    plain && one(&n.fills) && letters
}

/// Layer `n` faded in its paint instead of as a layer, where that is all there is to it: a fill or a stroke. The
/// app's graphics draw one so, which rounds once.
#[inline(never)]
fn faded_ink(n: &Node) -> Option<Box<Node>> {
    if n.opacity >= 0.999 || n.opacity <= 0.0 || !one_paint(n) {
        return None;
    }
    let by = n.opacity;
    let fade = |paints: &mut Vec<Paint>| paints.iter_mut().for_each(|p| p.opacity *= by);
    let mut n = Box::new(n.clone());
    if let NodeKind::Text(t) = &mut n.kind {
        t.style.fills.iter_mut().for_each(fade);
        t.runs.iter_mut().for_each(|r| r.style.fills.iter_mut().for_each(fade));
    }
    n.opacity = 1.0;
    fade(&mut n.fills);
    fade(&mut n.strokes);
    Some(n)
}

/// Whether `n`, which holds no layers, has nothing to show.
fn shows_nothing(n: &Node) -> bool {
    n.children.is_empty() && !n.is_mask && n.paints_nothing() && !matches!(n.kind, NodeKind::Text(_))
}

/// The one layer that shows of faded group `n`, whatever masks and frames cut it, where it fades in its paint
/// ([`faded_ink`]): the app's graphics draw no layer for such a group.
fn faded_leaf(ctx: &Ctx, n: &Node) -> Option<NodeId> {
    let plain = |n: &Node| matches!(n.blend, BlendMode::Normal | BlendMode::PassThrough) && !n.effects.iter().any(Effect::shows);
    let holds = |n: &Node| {
        let painted = n.fills.iter().any(|p| p.visible && p.show_in_export) || n.has_visible_stroke();
        matches!(n.kind, NodeKind::Group) || n.kind.is_frame_like() && !painted
    };
    if !holds(n) || !(n.visible && n.opacity > 0.0 && n.opacity < 0.999) {
        return None;
    }
    let mut at = n;
    while holds(at) {
        if !plain(at) || at.repeat.is_some() || at.hides_contents() {
            return None;
        }
        let layers = at.children.iter().filter_map(|c| ctx.doc.node(*c)).filter(|c| c.visible && !shows_nothing(c));
        let mut shown = None;
        for c in layers {
            if c.is_mask {
                // Any other kind of mask is a layer of its own.
                if c.show_mask || c.mask_type != figcraft_doc::MaskType::Vector {
                    return None;
                }
            } else if shown.replace(c).is_some() {
                return None;
            }
        }
        at = shown?;
    }
    one_paint(at).then_some(at.id)
}

fn needs_layer(n: &Node) -> bool {
    n.opacity < 0.999
        || !matches!(n.blend, BlendMode::Normal | BlendMode::PassThrough)
        || n.effects.iter().any(Effect::shows)
        || n.isolates_children()
}

/// `v` on the whole pixel that only float noise keeps it off: an edge on a pixel boundary comes out
/// a hair either side of it depending on the view's origin, and rounding outwards would then
/// take in a whole extra row or column in one render and not in another.
fn snap_px(v: f64) -> f64 {
    let r = v.round();
    if (v - r).abs() < 1e-6 { r } else { v }
}

fn int_rect(r: Rect, limit: (u32, u32)) -> Option<IntRect> {
    let x0 = snap_px(r.x0).floor().max(0.0);
    let y0 = snap_px(r.y0).floor().max(0.0);
    let x1 = snap_px(r.x1).ceil().min(f64::from(limit.0));
    let y1 = snap_px(r.y1).ceil().min(f64::from(limit.1));
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    IntRect::from_xywh(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// The most a layer reaches past the view for its effects, in device pixels.
const MAX_EFFECT_MARGIN_PX: f64 = 2048.0;

thread_local! {
    /// How deep the layer being drawn on this thread is. A pattern fill draws its source inside the
    /// layer's paint, which has no depth of its own: it goes on from here, so one depth cap bounds
    /// the whole render, patterns in patterns included (#1082).
    static LAYER_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The depth of the layer being drawn on this thread (0 outside a render), or the one an
/// exporter gave [`at_layer_depth`].
pub fn layer_depth() -> usize {
    LAYER_DEPTH.with(std::cell::Cell::get)
}

/// Run `f` as if a layer `depth` levels deep were drawing: what it renders (a layer drawn alone,
/// a pattern cell) goes on from there. Exporters, which nest layers themselves, call the renderer
/// through this so one depth cap bounds their nesting and the render's together (#1082).
pub fn at_layer_depth<T>(depth: usize, f: impl FnOnce() -> T) -> T {
    let _depth = LayerDepth::enter(depth);
    f()
}

/// [`LAYER_DEPTH`] while a layer draws; the one around it again after (on unwinding too).
struct LayerDepth(usize);

impl LayerDepth {
    fn enter(depth: usize) -> Self {
        Self(LAYER_DEPTH.with(|d| d.replace(depth)))
    }
}

impl Drop for LayerDepth {
    fn drop(&mut self) {
        LAYER_DEPTH.with(|d| d.set(self.0));
    }
}

/// `n` as this render draws it, when that differs: a section in dark tones on a dark interface.
pub(crate) fn toned(ctx: &Ctx, n: &Node) -> Option<Box<Node>> {
    if ctx.dark_sections { n.section_in_dark() } else { None }
}

/// Draw node `id` onto `pix`, where `parent_xf` maps the parent's space to `pix` pixels.
pub fn draw_node(ctx: &Ctx, pix: &mut Pixmap, id: NodeId, parent_xf: Affine, depth: usize) {
    if let Some(n) = ctx.doc.node(id) {
        draw_layer(ctx, pix, n, parent_xf, depth);
    }
}

/// Draw `n` where it is a faded group that shows one layer, unfaded with that layer faded instead
/// ([`faded_leaf`]), or that layer, or one that fades in its paint. False, with nothing drawn, for any other. (Kept out of [`draw_layer`], whose
/// frame every nested layer adds to the stack.)
#[inline(never)]
fn draw_faded(ctx: &Ctx, pix: &mut Pixmap, n: &Node, parent_xf: Affine, depth: usize) -> bool {
    if !ctx.system_edges {
        return false;
    }
    let (fade, opacity) = match ctx.fade {
        Some((leaf, by)) if leaf == n.id => (None, n.opacity * by),
        fade => {
            if let Some(own) = faded_ink(n) {
                draw_layer(ctx, pix, &own, parent_xf, depth);
                return true;
            }
            let Some(leaf) = faded_leaf(ctx, n) else { return false };
            (Some((leaf, fade.map_or(1.0, |(_, by)| by) * n.opacity)), 1.0)
        }
    };
    let mut own = Box::new(n.clone());
    own.opacity = opacity;
    draw_layer(&Ctx { fade, ..*ctx }, pix, &own, parent_xf, depth);
    true
}

/// Draw `n` where it is a group that casts a shadow which the system's graphics finish on its own, what it holds as one plain
/// layer over the shadow, before they lay it down as one: what blends in it reaches no further than what it holds. It is so
/// where nothing in it blurs what is under it, or where that is nowhere opaque. False, with nothing drawn, for any other.
#[inline(never)]
fn draw_apart(ctx: &Ctx, pix: &mut Pixmap, n: &Node, parent_xf: Affine, depth: usize) -> bool {
    if !(ctx.system_edges && n.visible && n.blend == BlendMode::PassThrough)
        || ctx.outline_mode
        || ctx.outlined.contains(&n.id)
        || !n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::DropShadow(_)))
        || !shadow::holds_only(n)
    {
        return false;
    }
    let xf = parent_xf * n.transform;
    let local = bounds_within(ctx.doc, n, to_page(ctx, xf), 0, None, Some(ctx.bounds)).0;
    let room = crate::fx::SMALL_SHADOW_TAIL + 1.0;
    let Some(area) = int_rect(device_rect(xf, local).inflate(room, room), (pix.width(), pix.height())) else { return false };
    let (at, w, h) = ((area.x(), area.y()), area.width(), area.height());
    // From the pixmap to the page and back: where each layer in it lies.
    let own = ctx.doc.world_transform(n.id);
    let placed = if own.determinant().abs() > 1e-12 { xf * own.inverse() } else { return false };
    let on_a_fill = |c: &Node| {
        let b = device_rect(placed * ctx.doc.world_transform(c.id), c.local_rect());
        let Some(r) = int_rect(b, (pix.width(), pix.height())) else { return false };
        backdrop::backdrop(pix, ctx.under, r.x(), r.y(), r.width(), r.height()).is_none_or(|b| b.pixels().iter().any(|p| p.alpha() == 255))
    };
    if ctx.doc.subtree(n.id).iter().skip(1).filter_map(|c| ctx.doc.node(*c)).any(|c| c.visible && backdrop::has_effects(c) && on_a_fill(c)) {
        return false;
    }
    let Some(_held) = crate::layer_budget::Held::take(w, h, 1) else { return false };
    let Some(mut alone) = Pixmap::new(w, h) else { return false };
    {
        let under = Under { system_drawing: true, ..Under::new(pix, at, ctx.under) };
        let back = Affine::translate((-f64::from(at.0), -f64::from(at.1)));
        let mut own = Box::new(n.clone());
        own.blend = BlendMode::Normal;
        draw_layer(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut alone, &own, back * parent_xf, depth);
    }
    ctx.lay(pix, at, &alone, 1.0, BlendMode::Normal);
    true
}

/// Whether a fill of `n` blends by a mode of its own, exported or not.
fn has_blended_fill(n: &Node) -> bool {
    let shown = |f: &Paint| f.visible && (f.opacity > 0.0 || !f.show_in_export);
    n.fills.iter().any(|f| shown(f) && !matches!(f.blend, BlendMode::Normal | BlendMode::PassThrough))
}

/// Draw `n` where it is a frame that clips and paints something of its own, a fill, a border, an inner shadow or a blur, with
/// layers in it or inner shadows that blend: the system's graphics finish it before they lay it down, so those blend with
/// what is in the frame only. Not where one of its own fills blends, exported or not. False, with nothing drawn, for any
/// other.
#[inline(never)]
fn draw_closed(ctx: &Ctx, pix: &mut Pixmap, n: &Node, parent_xf: Affine, depth: usize) -> bool {
    let shown = || n.fills.iter().filter(|f| f.visible && f.opacity > 0.0);
    let insides =
        || n.effects.iter().filter(|e| e.visible).filter_map(|e| if let EffectKind::InnerShadow(s) = &e.kind { Some(s.blend) } else { None });
    let blends = |b: BlendMode| !matches!(b, BlendMode::Normal | BlendMode::PassThrough);
    let paints = || shown().next().is_some() || n.has_visible_stroke() || insides().next().is_some() || backdrop::has_effects(n);
    if !(ctx.system_edges && n.visible && n.clip && n.kind.is_frame_like() && n.blend == BlendMode::PassThrough)
        || has_blended_fill(n)
        || !paints()
        || !(insides().any(blends) || n.children.iter().filter_map(|c| ctx.doc.node(*c)).any(|c| c.visible && blends_below(ctx.doc, c)))
    {
        return false;
    }
    let mut own = Box::new(n.clone());
    own.blend = BlendMode::Normal;
    draw_layer(ctx, pix, &own, parent_xf, depth);
    true
}

/// Draw `n` where it is a blurred layer that doesn't lie on whole pixels: the system's graphics make it there, and move it
/// ([`Step`]). False, with nothing drawn, for any other.
#[inline(never)]
fn draw_stepped(ctx: &Ctx, pix: &mut Pixmap, n: &Node, parent_xf: Affine, depth: usize) -> bool {
    let blurs = |e: &Effect| e.visible && matches!(&e.kind, EffectKind::LayerBlur(b) if !b.is_progressive() && b.sanitized().radius > 0.0);
    if !(ctx.system_edges && n.visible && n.effects.iter().any(blurs)) || ctx.outline_mode || ctx.outlined.contains(&n.id) || ctx.is_smaller() {
        return false;
    }
    let xf = parent_xf * n.transform;
    let step = Step::at(xf * figcraft_geom::Point::ORIGIN);
    if step.back == (0.0, 0.0) {
        return false;
    }
    let local = bounds_within(ctx.doc, n, to_page(ctx, xf), 0, None, Some(ctx.bounds)).0;
    let room = crate::fx::SMALL_SHADOW_TAIL + 2.0;
    // A pixel more on every side than shows: it is moved into the first.
    let seen = Rect::new(-1.0, -1.0, f64::from(pix.width()) + 1.0, f64::from(pix.height()) + 1.0);
    let area = device_rect(xf, local).inflate(room, room).intersect(seen).expand();
    if !(area.width() >= 1.0 && area.height() >= 1.0) {
        return false;
    }
    let (at, w, h) = ((area.x0 as i32, area.y0 as i32), area.width() as u32, area.height() as u32);
    let Some(_held) = crate::layer_budget::Held::take(w, h, 1) else { return false };
    let Some(mut alone) = Pixmap::new(w, h) else { return false };
    {
        let under = Under { system_drawing: true, ..Under::new(pix, at, ctx.under) };
        let back = step.whole(Affine::translate((-f64::from(at.0), -f64::from(at.1))));
        let mut own = Box::new(n.clone());
        own.blend = BlendMode::Normal;
        draw_layer(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut alone, &own, back * parent_xf, depth);
    }
    step.mix(&mut alone);
    ctx.lay(pix, at, &alone, 1.0, n.blend);
    true
}

/// [`draw_node`] for a node already looked up.
fn draw_layer(ctx: &Ctx, pix: &mut Pixmap, n: &Node, parent_xf: Affine, depth: usize) {
    let toned = toned(ctx, n);
    let n = toned.as_deref().unwrap_or(n);
    // Its drop shadows as drawn: an unclipped frame's without their spread.
    let cast = n.without_ignored_spread();
    let n = cast.as_deref().unwrap_or(n);
    let id = n.id;
    if depth > crate::MAX_EXPORT_DEPTH
        || ctx.until.is_some_and(|u| u.ends(id) || u.leaves_out(ctx.doc, n))
        || ctx.skip.contains(&id)
        || draw_faded(ctx, pix, n, parent_xf, depth)
        || draw_closed(ctx, pix, n, parent_xf, depth)
        || draw_apart(ctx, pix, n, parent_xf, depth)
        || draw_stepped(ctx, pix, n, parent_xf, depth)
    {
        return;
    }
    let _depth = LayerDepth::enter(depth);
    let outline = ctx.outline_mode || ctx.outlined.contains(&id);
    if n.is_mask && !n.show_mask || n.opacity <= 0.0 && n.visible {
        return;
    }
    if !n.visible {
        // Outline mode can show hidden layers too (nothing of them is culled: a hidden layer
        // isn't counted in its parent's bounds).
        if outline && ctx.outline.hidden {
            draw_outline(&Ctx { outline_mode: true, ..*ctx }, pix, n, parent_xf * n.transform, depth);
        }
        return;
    }
    let xf = parent_xf * n.transform;
    let (pw, ph) = (pix.width(), pix.height());
    let local = bounds_within(ctx.doc, n, to_page(ctx, xf), 0, ctx.lod.then_some(ctx.scale), Some(ctx.bounds)).0;
    let dev = device_rect(xf, local);
    // Effects that read outside (blur) need a margin when culling. Absurd effects (a spread or
    // blur of millions of pixels) keep a sane layer: what lies further off reads as empty.
    // On a page the system draws, small shadows (its own or a layer's inside) reach further.
    let tail = if ctx.system_drawing { crate::fx::SMALL_SHADOW_TAIL } else { 0.0 };
    let blur_margin = (effect_margin(n) * ctx.scale + tail).min(MAX_EFFECT_MARGIN_PX);
    let view = Rect::new(0.0, 0.0, f64::from(pw), f64::from(ph)).inflate(blur_margin, blur_margin);
    if dev.intersect(view).is_zero_area() && !(dev.width() == 0.0 || dev.height() == 0.0) {
        return;
    }
    if outline {
        draw_outline(&Ctx { outline_mode: true, ..*ctx }, pix, n, xf, depth);
        return;
    }
    if ctx.lod && dev.width().max(dev.height()) < lod::TINY_PX && lod::splattable_within(ctx.doc, n, 0, Some(ctx.bounds)).0 {
        lod::splat_subtree(ctx, pix, n, xf, None, 1.0, depth);
        return;
    }
    if !needs_layer(n) {
        draw_content(ctx, pix, n, xf, depth, Surface::default());
        return;
    }
    draw_in_a_layer(ctx, pix, n, xf, depth, (dev, view, tail));
}

/// The rest of [`draw_layer`] for a layer that needs pixels of its own: `dev` is where it paints, `tail` how much further its
/// small shadows reach, and `view` what of that shows. (On its own, so layers nested in plain ones don't take the stack it needs.)
fn draw_in_a_layer(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize, (dev, view, tail): (Rect, Rect, f64)) {
    let id = n.id;
    let (pw, ph) = (pix.width(), pix.height());
    // Isolated layer covering the node's paint bounds, clipped to the visible area + margin. Its
    // origin can be negative (inside the margin); the size counts from there, or a layer starting
    // above or left of the pixmap came out short by the margin (a band missing at its far edge).
    // Drop shadows cast from the layer's outline need none of its pixels: the layer then ends
    // where the pixmap does (plus what its other effects read), however far the shadows reach.
    let cast_outline = outline_cast(ctx.doc, n, ctx.lod, ctx.scale);
    if let Some(outlines) = &cast_outline
        && shadows_only(n)
    {
        // Nothing else asks for a layer: the shadows go onto the pixmap and the node over them.
        draw_outline_shadows(ctx, pix, n, xf, outlines);
        draw_content(ctx, pix, n, xf, depth, Surface::default());
        return;
    }
    let view = match &cast_outline {
        Some(_) => {
            let m = (margin_of(n, false) * ctx.scale).min(MAX_EFFECT_MARGIN_PX);
            Rect::new(0.0, 0.0, f64::from(pw), f64::from(ph)).inflate(m, m)
        }
        None => view,
    };
    let vis = dev.inflate(tail, tail).intersect(view);
    let (x0, y0) = (vis.x0.floor(), vis.y0.floor());
    let (w, h) = (vis.x1.ceil() - x0, vis.y1.ceil() - y0);
    if !(x0.is_finite() && y0.is_finite() && w >= 1.0 && h >= 1.0) {
        return;
    }
    let (lx, ly) = (x0 as i32, y0 as i32);
    let lw = w.min(16_384.0) as u32;
    let lh = h.min(16_384.0) as u32;
    // Nested layers hold their pixmaps while the ones inside them draw: within one budget.
    let Some(_held) = crate::layer_budget::Held::take(lw, lh, 1) else { return };
    let Some(mut layer) = Pixmap::new(lw, lh) else { return };
    let lxf = Affine::translate((-f64::from(lx), -f64::from(ly))) * xf;
    // Where it lies on the image.
    let own = Image::of(pix, ctx.under).at_pixel((lx, ly));
    let letters = if ctx.designed_letters { None } else { letters_on_pixels(n, lxf) };
    let shape = letters.clone().or_else(|| node_outline(ctx.doc, n));
    // Background blur and glass: the whole backdrop under the layer (every surface below this
    // one, composited), through the shape, under the content.
    // The system's graphics cut it by a text's letters as designed, wherever the letters themselves go.
    let back_shape = backdrop::shown_through(ctx.doc, n, letters.as_ref().filter(|_| !ctx.system_drawing));
    // Fills or inner shadows end at the same edge: the outline then cuts them together, by this.
    let has_inner = shape.is_some() && n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::InnerShadow(_)));
    let shares_edge = !matches!(n.kind, NodeKind::Group | NodeKind::Text(_)) && (has_inner || n.fills.iter().any(|f| f.visible && f.opacity > 0.0));
    let back_cover = back_shape
        .as_ref()
        .filter(|_| shares_edge)
        .and_then(|sh| shadow::spread_alpha(std::slice::from_ref(sh), 0.0, lxf, lw, lh, ctx.system_drawing));
    let read_backdrop =
        |pix: &Pixmap, uncut: bool| back_shape.as_ref().and_then(|sh| backdrop_layer(ctx, pix, n, sh, (lx, ly), (lw, lh), lxf, uncut));
    // With drop shadows too, the layer casts them from what it paints, not from the backdrop, and
    // the backdrop is read again once they lie under it (a shadow showing behind is seen through
    // it). Until then, the layer's content sees the backdrop read first under it (#255).
    // The system's graphics put a blurred backdrop in the place of the sharp one before anything
    // else is drawn, so it goes the same way.
    let swaps = ctx.system_drawing && backdrop::replace_backdrop(n);
    let casts = back_shape.is_some() && (swaps || n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::DropShadow(_))));
    // Kept apart, the first read is only what backdrop effects inside the content see: without
    // any, the backdrop (blur or glass, the costly part) is computed once, after the shadows.
    let nested = || ctx.doc.subtree(id).iter().skip(1).any(|c| ctx.doc.node(*c).is_some_and(backdrop::has_effects));
    // It is cut by the shape then: nothing else cuts what they see.
    let first_back = if !casts || nested() { read_backdrop(pix, back_cover.is_some() && !casts) } else { None };
    let op = n.opacity.clamp(0.0, 1.0);
    let whole = is_one_step(n);
    // Drawn onto the canvas after its shadows, the layer below is only what they are cast from.
    // The system's graphics draw the backdrop effects first, then the shadows over them and the
    // content over both: the blur doesn't take the shadows in, and along the edge they stay whole.
    let straight_on = !ctx.casting && blends_through(ctx.doc, n, ctx.system_drawing);
    // A symbol's instance without its fills is one picture over its shadows.
    let back_first =
        casts && ctx.system_drawing && !shadow::unfilled(n) && (straight_on || n.blend != BlendMode::PassThrough || !content_blends(ctx.doc, n));
    let through = straight_on && (back_first || !(casts || first_back.is_some()));
    // Likewise with a backdrop of its own kept apart for its shadows: the content is drawn again,
    // onto that backdrop, so its blend modes reach it as they do without the shadows.
    // (A group's inner shadows are cast from its pixels alone, so a group stays as it is.)
    let onto_backdrop =
        casts && !back_first && !ctx.casting && n.blend == BlendMode::PassThrough && !matches!(n.kind, NodeKind::Group) && content_blends(ctx.doc, n);
    {
        // Backdrops further down see this layer composited onto `pix` (over its backdrop, when
        // that is kept apart for now).
        let under = Under { opacity: op, blend: n.blend, system_drawing: ctx.system_drawing, ..Under::new(pix, (lx, ly), ctx.under) };
        let over_back = first_back.as_ref().filter(|_| casts).map(|b| Under::new(b, (0, 0), Some(&under)));
        let content_under = over_back.as_ref().unwrap_or(&under);
        // What a layer effect takes in isn't cut before it.
        let cut = ctx.cut.filter(|_| !(whole || through || onto_backdrop));
        let sub = Ctx { under: Some(content_under), casting: ctx.casting || through || onto_backdrop, cut, ..*ctx };
        // Inner shadows paint over the fills, under the children and strokes: cast from around the
        // outline, or around the fills' pixels where images paint their own alpha.
        let inner = |l: &mut Pixmap, at: (i32, i32), uncut: bool| {
            if !shadow::inner_from_pixels(ctx.doc, n) {
                draw_inner_shadows(&sub, l, n, shape.as_ref(), (at, own), (lw, lh), lxf, uncut);
                return;
            }
            let fills = l.clone();
            for e in n.effects.iter().filter(|e| e.visible) {
                if let EffectKind::InnerShadow(s) = &e.kind
                    && let Some(inner) = shadow::inner_shadow_of(&fills, ctx.scale, ctx.shadows_on(own), s)
                {
                    sub.lay(l, (0, 0), &inner, 1.0, s.blend);
                }
            }
        };
        let (plain, behind) = match &first_back {
            Some(back) if !casts => put_together_apart(ctx, n, back, (back_shape.as_ref(), back_cover.as_ref()), lxf),
            _ => (None, None),
        };
        if let Some(b) = behind.as_ref().filter(|_| plain.is_some()) {
            layer.clone_from(b);
        }
        let back = match &behind {
            Some(_) if plain.is_some() => None,
            Some(b) => Some((b, None)),
            None => first_back.as_ref().filter(|_| !casts).map(|b| (b, back_cover.as_ref())),
        };
        let n = plain.as_deref().unwrap_or(n);
        let surface = Surface { back, inner: has_inner.then_some(&inner), ..Surface::default() };
        ctx.first_pass(through || onto_backdrop, || draw_content(&sub, &mut layer, n, lxf, depth, surface));
    }
    draw_group_inner_shadows(ctx, &mut layer, n);
    // Layer blur, noise and texture, in list order, over everything else.
    if !casts {
        layer_effects(ctx, &mut layer, n, id, lxf);
    }
    let mut unshadowed = if casts && ctx.system_drawing { read_backdrop(pix, back_cover.is_some() || (back_first && swaps)) } else { None };
    if back_first && let Some(b) = unshadowed.take() {
        let own = back_shape.as_ref().map(|shape| backdrop::picture_box(n, shape, lxf, ctx.scale));
        match back_shape.as_ref().filter(|_| swaps) {
            Some(shape) => {
                ctx.step(pix, |pix| backdrop::put_through(pix, (lx, ly), &b, (shape, lxf), op, own.filter(|_| backdrop::is_apart(ctx.under))))
            }
            None => ctx.lay(pix, (lx, ly), &cut_by(b, back_cover.as_ref()), op, n.blend),
        }
    }
    // Where the backdrop goes with the content instead, what shows behind the layer lies on it.
    let kept = unshadowed.as_mut().zip(back_shape.as_ref());
    let mut kept = kept.and_then(|(back, shape)| Kept::new(n, back, shape, back_cover.is_some(), lxf, (lx, ly)));
    // Drop shadows go under the layer, in effect-list order. A layer in a blend mode of its own
    // (Normal included) is a group: its shadows blend by their own modes among themselves, then
    // lie under it as one (two linear-burn shadows darken where they overlap, not the backdrop
    // under them). A pass-through layer's blend by their modes with the backdrop. A shadow that
    // adds nothing (fully transparent) doesn't make the others a group. Past the layer budget
    // they lie under the layer one by one.
    let blended = n.blend != BlendMode::PassThrough
        && n.effects.iter().any(|e| e.visible && matches!(&e.kind, EffectKind::DropShadow(s) if s.blend != BlendMode::Normal && s.color.a > 0.0));
    if let Some(outlines) = &cast_outline {
        let cover = shadow::hiding_cover(ctx.doc, n, false);
        let shadows: Vec<_> = n
            .effects
            .iter()
            .filter(|e| e.visible)
            .filter_map(|e| match &e.kind {
                EffectKind::DropShadow(s) => {
                    let (mut sh, at) = shadow::outline_drop_shadow(
                        outlines,
                        cover.as_deref().unwrap_or(outlines),
                        s,
                        xf,
                        ctx.scale,
                        ctx.shadows_on(Image::of(pix, ctx.under)),
                        (pw, ph),
                        op,
                    )?;
                    kept.iter_mut().for_each(|k| k.take(ctx, &mut sh, at, s));
                    Some(((sh, at), s.blend))
                }
                _ => None,
            })
            .collect();
        // Blended, they go into a group as large as the area they cover.
        let area = shadows
            .iter()
            .map(|((sh, (x, y)), _)| (*x, *y, *x + sh.width() as i32, *y + sh.height() as i32))
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
        let grouped = area.filter(|_| blended).and_then(|(x0, y0, x1, y1)| {
            let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
            let held = crate::layer_budget::Held::take(w, h, 1)?;
            Some((held, Pixmap::new(w, h)?, (x0, y0)))
        });
        match grouped {
            Some((_held, mut g, (x0, y0))) => {
                for ((sh, (x, y)), blend) in &shadows {
                    ctx.composite(&mut g, (x - x0, y - y0), sh, 1.0, *blend);
                }
                ctx.lay(pix, (x0, y0), &g, op, BlendMode::Normal);
            }
            None => {
                for ((sh, at), blend) in &shadows {
                    ctx.lay(pix, *at, sh, op, *blend);
                }
            }
        }
    } else {
        // Kept apart, the backdrop isn't in the layer yet: the shadows are cast from the content
        // with the layer effects it will get (a copy only when it gets some).
        let layer_fx = n
            .effects
            .iter()
            .any(|e| e.shows() && matches!(e.kind, EffectKind::LayerBlur(_) | EffectKind::Noise(_) | EffectKind::Texture(_) | EffectKind::Shader(_)));
        let content = (casts && layer_fx).then(|| {
            let mut c = layer.clone();
            layer_effects(ctx, &mut c, n, id, lxf);
            c
        });
        let from = content.as_ref().unwrap_or(&layer);
        draw_pixel_shadows(ctx, pix, (n, from), (lxf, letters.as_ref()), ((lx, ly), own), (op, blended), kept.as_mut());
    }
    // Its share of the budget is free again for what the content draws.
    drop(kept);
    if back_first {
        layer_effects(ctx, &mut layer, n, id, lxf);
    } else if casts {
        // The backdrop with the shadows under it (without, as the system draws it), the content
        // over it, then the layer effects.
        if let Some(b) = &unshadowed.or_else(|| read_backdrop(pix, back_cover.is_some())) {
            let back = (b, back_cover.as_ref());
            if onto_backdrop {
                let inner =
                    |p: &mut Pixmap, at: (i32, i32), uncut: bool| draw_inner_shadows(ctx, p, n, shape.as_ref(), (at, own), (lw, lh), lxf, uncut);
                let under = Under { opacity: op, blend: n.blend, system_drawing: ctx.system_drawing, ..Under::new(pix, (lx, ly), ctx.under) };
                layer.fill(tiny_skia::Color::TRANSPARENT);
                draw_content(
                    &Ctx { under: Some(&under), ..*ctx },
                    &mut layer,
                    n,
                    lxf,
                    depth,
                    Surface { back: Some(back), inner: Some(&inner), ..Surface::default() },
                );
            } else {
                edge::lay_under(&mut layer, back);
            }
        }
        layer_effects(ctx, &mut layer, n, id, lxf);
    }
    if through {
        // A pass-through layer whose only effects are shadows isn't a group: once its shadows lie
        // under it, what it paints blends by its own modes with the backdrop, as without them
        // (the layer above was what the shadows were cast from).
        let inner = |p: &mut Pixmap, (x, y): (i32, i32), uncut: bool| {
            draw_inner_shadows(ctx, p, n, shape.as_ref(), ((x + lx, y + ly), own), (lw, lh), lxf, uncut)
        };
        draw_content(ctx, pix, n, xf, depth, Surface { back: None, inner: has_inner.then_some(&inner), ..Surface::default() });
        return;
    }
    if whole {
        ctx.lay(pix, (lx, ly), &layer, op, n.blend);
    } else {
        ctx.composite(pix, (lx, ly), &layer, op, n.blend);
    }
}

/// Keeps what of `p` lies in `r`, whose edges cut the pixels they are in.
fn keep_within(p: &mut Pixmap, r: Rect) {
    let w = p.width() as usize;
    let part = |i: usize, from: f64, to: f64| ((i as f64 + 1.0).min(to) - (i as f64).max(from)).clamp(0.0, 1.0);
    for (y, row) in p.data_mut().as_chunks_mut::<4>().0.chunks_exact_mut(w).enumerate() {
        let down = part(y, r.y0, r.y1);
        for (x, px) in row.iter_mut().enumerate() {
            let kept = down * part(x, r.x0, r.x1);
            if kept < 1.0 {
                *px = px.map(|v| (f64::from(v) * kept).round() as u8);
            }
        }
    }
}

/// What `n` paints, without its shadows, drawn on whole pixels: the system's graphics cast a soft shadow of what isn't one shape
/// from that ([`Step`]). `None` where it lies there anyway, or has none.
fn painted_whole(ctx: &Ctx, n: &Node, lxf: Affine, (w, h): (u32, u32)) -> Option<Pixmap> {
    let casts = |e: &Effect| matches!(&e.kind, EffectKind::DropShadow(s) if e.visible && s.radius * ctx.scale > 0.0);
    let step = Step::at(lxf * figcraft_geom::Point::ORIGIN);
    if !ctx.system_edges || ctx.is_smaller() || step.back == (0.0, 0.0) || !n.effects.iter().any(casts) {
        return None;
    }
    let _held = crate::layer_budget::Held::take(w, h, 1)?;
    let mut alone = Pixmap::new(w, h)?;
    let mut own = Box::new(n.clone());
    own.effects.retain(|e| !matches!(e.kind, EffectKind::DropShadow(_)));
    (own.opacity, own.blend) = (1.0, BlendMode::Normal);
    draw_layer(&Ctx { casting: true, cut: None, under: None, ..*ctx }, &mut alone, &own, step.whole(lxf) * n.transform.inverse(), 0);
    Some(alone)
}

/// `n`'s drop shadows, cast from the pixels it paints (`from`, placed by `lxf` and at `at` on `pix`), onto `pix` at opacity
/// `op`: as one group where they are `blended`. What shows of them behind the layer goes on the backdrop `kept` for it.
fn draw_pixel_shadows(
    ctx: &Ctx,
    pix: &mut Pixmap,
    (n, from): (&Node, &Pixmap),
    (lxf, letters): (Affine, Option<&shadow::Outline>),
    (at, own): ((i32, i32), Image),
    (op, blended): (f32, bool),
    mut kept: Option<&mut Kept>,
) {
    let mut caster = shadow::Caster::new(ctx.doc, n, from, lxf, ctx.scale, letters);
    caster.on = Some(own);
    caster.corner = ctx.export.map_or((0, 0), |e| e.corner);
    caster.half = ctx.is_smaller();
    if letters.is_some() {
        caster.designed = shadowed_letters(n, lxf).map(|l| vec![l]);
        caster.inked = one_ink(n);
    }
    let whole = if caster.has_outline() { None } else { painted_whole(ctx, n, lxf, (from.width(), from.height())) };
    caster.whole = whole.as_ref();
    let (w, h) = (from.width(), from.height());
    // The box of a text cuts its shadows off, unless it grows with its lines.
    let shows = match &n.kind {
        NodeKind::Text(t) if ctx.system_edges && t.system_text && t.auto_resize == figcraft_doc::TextAutoResize::None && is_axis_aligned(lxf) => {
            Some(figcraft_geom::transform_rect_bbox(lxf, n.local_rect()))
        }
        _ => None,
    };
    let held = if blended { crate::layer_budget::Held::take(w, h, 1) } else { None };
    let mut group = held.as_ref().and_then(|_| Pixmap::new(w, h));
    for e in n.effects.iter().filter(|e| e.visible) {
        if let EffectKind::DropShadow(s) = &e.kind
            && let Some(mut sh) = shadow::drop_shadow(&caster, s)
        {
            if let Some(shows) = shows {
                keep_within(&mut sh, shows);
            }
            if let Some(k) = &mut kept {
                k.take(ctx, &mut sh, at, s);
            }
            match group.as_mut() {
                Some(g) => ctx.composite(g, (0, 0), &sh, 1.0, s.blend),
                None => ctx.lay(pix, at, &sh, op, s.blend),
            }
        }
    }
    if let Some(g) = &group {
        ctx.lay(pix, at, g, op, BlendMode::Normal);
    }
}

/// In a blend mode of its own, a layer the system draws is put together apart: the picture of what is behind it (`back`, seen
/// through its shape and what that covers) first, then a fill that blends, plainly over that. The layer with such fills
/// plain, and the picture as it goes under them; `None` where they are as in any layer.
fn put_together_apart(
    ctx: &Ctx,
    n: &Node,
    back: &Pixmap,
    (shape, cover): (Option<&shadow::Outline>, Option<&Pixmap>),
    lxf: Affine,
) -> (Option<Box<Node>>, Option<Pixmap>) {
    let normal = |b: BlendMode| matches!(b, BlendMode::Normal | BlendMode::PassThrough);
    if !ctx.system_drawing || normal(n.blend) {
        return (None, None);
    }
    let plain = n.fills.iter().any(|f| f.visible && !normal(f.blend)).then(|| {
        let mut plain = Box::new(n.clone());
        plain.fills.iter_mut().for_each(|f| f.blend = BlendMode::Normal);
        plain
    });
    if plain.is_none() && cover.is_some() {
        return (None, None);
    }
    let mut behind = back.clone();
    if let Some(shape) = shape {
        behind = cut_by(behind, cover);
        let row = behind.width() as usize;
        backdrop::soften_start(behind.data_mut(), (row, 4), backdrop::picture_box(n, shape, lxf, ctx.scale));
    }
    (plain, Some(behind))
}

/// The drop shadows of `n` that `outlines` cast, straight onto `pix`.
fn draw_outline_shadows(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, outlines: &[shadow::Outline]) {
    let size = (pix.width(), pix.height());
    let cover = shadow::hiding_cover(ctx.doc, n, false);
    let hidden = shadows_hidden(n, xf, size);
    let on = ctx.shadows_on(Image::of(pix, ctx.under));
    for s in n.effects.iter().filter(|e| e.visible).filter_map(|e| if let EffectKind::DropShadow(s) = &e.kind { Some(s) } else { None }) {
        if (!hidden || s.show_behind)
            && let Some((sh, at)) = shadow::outline_drop_shadow(outlines, cover.as_deref().unwrap_or(outlines), s, xf, ctx.scale, on, size, 1.0)
        {
            ctx.lay(pix, at, &sh, 1.0, s.blend);
        }
    }
}

/// Whether the clips' edges cut `n` once, as what it comes to: a layer effect takes in uncut pixels, and
/// so do a group's inner shadows, which are cast from what its layers come to.
fn is_one_step(n: &Node) -> bool {
    n.effects.iter().filter(|e| e.shows()).any(|e| match e.kind {
        EffectKind::LayerBlur(_) | EffectKind::Noise(_) | EffectKind::Texture(_) | EffectKind::Shader(_) => true,
        EffectKind::InnerShadow(_) => matches!(n.kind, NodeKind::Group),
        _ => false,
    })
}

/// `back` cut by the coverage of the shape it goes in, where it isn't yet.
fn cut_by(mut back: Pixmap, cover: Option<&Pixmap>) -> Pixmap {
    if let Some(cover) = cover {
        crate::fx::mask_by(&mut back, cover, false);
    }
    back
}

/// A layer's backdrop effects read before its shadows, to go under its content once they are drawn.
struct Kept<'a> {
    back: &'a mut Pixmap,
    /// How much of each of its pixels the layer's shape covers.
    cover: Pixmap,
    /// Whether the backdrop is yet to be cut by the shape.
    uncut: bool,
    /// Where they lie on the canvas.
    at: (i32, i32),
    /// The cover's share of the layers' budget.
    _held: crate::layer_budget::Held,
}

impl<'a> Kept<'a> {
    /// The backdrop `back` of `n`, whose `shape` is placed by `lxf`; `None` where no shadow shows
    /// behind `n`, and past the layers' budget.
    fn new(n: &Node, back: &'a mut Pixmap, shape: &shadow::Outline, uncut: bool, lxf: Affine, at: (i32, i32)) -> Option<Self> {
        if !n.effects.iter().any(|e| e.visible && matches!(&e.kind, EffectKind::DropShadow(s) if s.show_behind)) {
            return None;
        }
        let held = crate::layer_budget::Held::take(back.width(), back.height(), 1)?;
        let cover = shadow::spread_alpha(std::slice::from_ref(shape), 0.0, lxf, back.width(), back.height(), true)?;
        Some(Kept { back, cover, uncut, at, _held: held })
    }

    /// Draw what of `shadow` (`s`, `at` a place on the canvas) shows behind the layer onto the
    /// backdrop, which would hide it, and leave the rest of it for the canvas. Past the layers'
    /// budget all of it is left.
    fn take(&mut self, ctx: &Ctx, shadow: &mut Pixmap, at: (i32, i32), s: &figcraft_doc::Shadow) {
        if !s.show_behind {
            return;
        }
        let (x, y) = (at.0 - self.at.0, at.1 - self.at.1);
        let (w, h) = (self.cover.width(), self.cover.height());
        let Some(_held) = crate::layer_budget::Held::take(w, h, 1) else { return };
        let Some(mut behind) = Pixmap::new(w, h) else { return };
        crate::paint::composite(&mut behind, (x, y), shadow, 1.0, BlendMode::Normal);
        if !self.uncut {
            crate::fx::mask_by(&mut behind, &self.cover, false);
        }
        ctx.composite(self.back, (0, 0), &behind, 1.0, s.blend);
        let cut = tiny_skia::PixmapPaint { blend_mode: tiny_skia::BlendMode::DestinationOut, ..Default::default() };
        shadow.draw_pixmap(-x, -y, self.cover.as_ref(), &cut, Transform::identity(), None);
    }
}

/// The inner shadows of `n` if it is a group, over its `layer`: a group is no outline of its own, so
/// they are cast from around what its layers draw together.
fn draw_group_inner_shadows(ctx: &Ctx, layer: &mut Pixmap, n: &Node) {
    if !matches!(n.kind, NodeKind::Group) || !n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::InnerShadow(_))) {
        return;
    }
    let cover = layer.clone();
    for e in n.effects.iter().filter(|e| e.visible) {
        if let EffectKind::InnerShadow(s) = &e.kind
            && let Some(sh) = shadow::inner_shadow_of(&cover, ctx.scale, shadow::System::from(ctx.system_drawing).halved(ctx.is_smaller()), s)
        {
            ctx.composite(layer, (0, 0), &sh, 1.0, s.blend);
        }
    }
}

/// `n`'s inner shadows, cast from its outline `shape`, over what `p` holds where its `size` layer
/// lies (`at`, and there on the image; local → layer pixels through `lxf`), each blended by its own mode and cut by the
/// outline, or `uncut` for what is cut as a whole (see [`Surface`]).
fn draw_inner_shadows(
    ctx: &Ctx,
    p: &mut Pixmap,
    n: &Node,
    shape: Option<&shadow::Outline>,
    (at, on): ((i32, i32), Image),
    size: (u32, u32),
    lxf: Affine,
    uncut: bool,
) {
    let system = ctx.shadows_on(on).framed(n.clip && n.kind.is_frame_like());
    // In a frame that is a glass with light, or has no fill where one of them blends, the system draws them by themselves
    // first, and cuts what they come to: their blend modes reach only each other.
    let lit = |e: &Effect| e.visible && matches!(&e.kind, EffectKind::Glass(g) if g.pull && g.light_intensity > 0.0);
    let blends =
        |e: &Effect| e.visible && matches!(&e.kind, EffectKind::InnerShadow(s) if !matches!(s.blend, BlendMode::Normal | BlendMode::PassThrough));
    let bare = || ctx.system_edges && !n.fills.iter().any(|f| f.visible) && n.effects.iter().any(blends);
    let apart = n.kind.is_frame_like() && (n.effects.iter().any(lit) || bare());
    let cast = if uncut || apart { shadow::inner_shadow_uncut } else { shadow::inner_shadow };
    let shadows = n.effects.iter().filter(|e| e.visible).filter_map(|e| if let EffectKind::InnerShadow(s) = &e.kind { Some(s) } else { None });
    let shadows = shadows.filter_map(|s| Some((shape.and_then(|sh| cast(sh, size.0, size.1, lxf, ctx.scale, system, s))?, s.blend)));
    if apart
        && let Some(_held) = crate::layer_budget::Held::take(size.0, size.1, 1)
        && let Some(mut own) = Pixmap::new(size.0, size.1)
    {
        shadows.for_each(|(sh, blend)| ctx.composite(&mut own, (0, 0), &sh, 1.0, blend));
        if uncut {
            return ctx.composite(p, at, &own, 1.0, BlendMode::Normal);
        }
        if let Some(cover) = shape.and_then(|sh| shadow::spread_alpha(std::slice::from_ref(sh), 0.0, lxf, size.0, size.1, true)) {
            crate::fx::mask_by(&mut own, &cover, false);
            ctx.lay(p, at, &own, 1.0, BlendMode::Normal);
        }
        return;
    }
    shadows.for_each(|(sh, blend)| {
        if uncut {
            ctx.composite(p, at, &sh, 1.0, blend);
        } else {
            ctx.lay(p, at, &sh, 1.0, blend);
        }
    });
}

/// Whether pass-through layer `n` draws straight onto the canvas after its shadows instead of as
/// a layer: fully opaque, with no effect but drop and inner shadows (`backdrops`: or background
/// blur and glass, already on the canvas) and with paints or layers inside in a blend mode of
/// their own, which would otherwise blend only with the layer's other content.
fn blends_through(doc: &Document, n: &Node, backdrops: bool) -> bool {
    if n.blend != BlendMode::PassThrough || n.opacity < 0.999 {
        return false;
    }
    let stays = |e: &Effect| match e.kind {
        EffectKind::DropShadow(_) | EffectKind::InnerShadow(_) => true,
        EffectKind::BackgroundBlur(_) | EffectKind::Glass(_) => backdrops,
        _ => false,
    };
    if !n.effects.iter().filter(|e| e.shows()).all(stays) {
        return false;
    }
    content_blends(doc, n)
}

/// Whether what `n` paints (its own paints, or layers inside it) has blend modes that reach what
/// lies under it, and can be drawn there directly: inner shadows cast from its own pixels can't.
fn content_blends(doc: &Document, n: &Node) -> bool {
    if shadow::inner_from_pixels(doc, n) && n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::InnerShadow(_))) {
        return false;
    }
    paints_blend(n)
        || inner_shadows_blend(doc, n)
        || doc.subtree(n.id).iter().skip(1).filter_map(|c| doc.node(*c)).any(|c| match c.blend {
            // A hidden layer draws nothing (nor do the layers inside it).
            _ if !c.visible => false,
            BlendMode::Normal => false,
            // Its paints blend with what lies under it too.
            BlendMode::PassThrough => paints_blend(c),
            _ => true,
        })
}

/// Whether an inner shadow of `n` has a blend mode of its own that reaches the backdrop its effects
/// put in the layer, or what lies under it where it has no fill, as the system's own graphics draw it.
fn inner_shadows_blend(doc: &Document, n: &Node) -> bool {
    let own =
        |e: &Effect| e.visible && matches!(&e.kind, EffectKind::InnerShadow(s) if !matches!(s.blend, BlendMode::Normal | BlendMode::PassThrough));
    let bare = || !n.fills.iter().any(|f| f.visible && f.opacity > 0.0);
    n.effects.iter().any(own) && (backdrop::has_effects(n) || bare()) && doc.system_drawing(n.id)
}

/// Whether something of `n` is added to or taken from what lies under `n`, no further than white or black: a clip's edge
/// takes its share of that before ([`Ctx::lay`]).
fn adds_up(doc: &Document, n: &Node, depth: usize) -> bool {
    n.visible
        && (blends_adding(n.blend)
            || n.blend == BlendMode::PassThrough
                && (n.paints().any(adds)
                    || depth < MAX_ADDS_DEPTH && n.children.iter().filter_map(|c| doc.node(*c)).any(|c| adds_up(doc, c, depth + 1))))
}

fn blends_adding(b: BlendMode) -> bool {
    matches!(b, BlendMode::PlusLighter | BlendMode::PlusDarker)
}

/// Whether paint `p` shows and adds up so.
fn adds(p: &Paint) -> bool {
    p.visible && p.opacity > 0.0 && blends_adding(p.blend)
}

/// How far down [`adds_up`] looks.
const MAX_ADDS_DEPTH: usize = 32;

/// Whether `n` has a blend mode of its own, or lets one of what it paints reach what lies under it.
fn blends_below(doc: &Document, n: &Node) -> bool {
    match n.blend {
        BlendMode::Normal => false,
        BlendMode::PassThrough => content_blends(doc, n),
        _ => true,
    }
}

/// Whether one of `n`'s own paints (fills, strokes, region and text fills) has a blend mode of its own.
fn paints_blend(n: &Node) -> bool {
    let own = |p: &Paint| p.visible && !matches!(p.blend, BlendMode::Normal | BlendMode::PassThrough);
    n.paints().any(own)
}

/// The boxes of the frames round `n` that clip it, in the pixels `lxf` puts `n` in.
fn clips_round<'a>(doc: &'a Document, n: &Node, lxf: Affine) -> impl Iterator<Item = Rect> + 'a {
    let up = |n: &Node| doc.node(n.parent?);
    let own = doc.world_transform(n.id);
    let placed = (own.determinant().abs() > 1e-12).then(|| lxf * own.inverse());
    std::iter::successors(up(n), move |n| up(n))
        .take(crate::MAX_EXPORT_DEPTH)
        .filter(|f| f.clip && f.kind.is_frame_like())
        .filter_map(move |f| Some(figcraft_geom::transform_rect_bbox(placed? * doc.world_transform(f.id), f.local_rect())))
}

/// Node `n`'s backdrop effects through its backdrop outline `sh`, for its `size` layer at `at` on
/// `pix` (local → layer pixels through `lxf`): what `pix` holds there now, over what lies under it.
/// `uncut`: the outline doesn't cut them yet (see [`Surface`]).
fn backdrop_layer(
    ctx: &Ctx,
    pix: &Pixmap,
    n: &Node,
    sh: &shadow::Outline,
    at: (i32, i32),
    size: (u32, u32),
    lxf: Affine,
    uncut: bool,
) -> Option<Pixmap> {
    // Under an opaque fill the system leaves a blur out: nothing of it shows, not even along the edge. (Round a text's letters
    // it does.)
    let covered =
        || n.fills.iter().any(|f| f.visible && matches!(f.blend, BlendMode::Normal | BlendMode::PassThrough) && shadow::fills_opaque(ctx.doc, n, f));
    if ctx.system_edges
        && !matches!(n.kind, NodeKind::Text(_))
        && covered()
        && !n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::Glass(_)))
    {
        return None;
    }
    let ((lx, ly), (lw, lh)) = (at, size);
    let on = Image::of(pix, ctx.under).at_pixel(at).at;
    let there = figcraft_geom::kurbo::Vec2::new(f64::from(on.0), f64::from(on.1));
    let whole = backdrop::seen(sh, lxf);
    let drawn_there =
        |e: &&crate::system_backdrop::Export| crate::system_backdrop::drawn_there(ctx.doc, e, n.id, sh, (whole.x0 + there.x, whole.y0 + there.y));
    // Only what overlaps it is taken in, and with none of that nothing is shown.
    let below = ctx.export.filter(|e| ctx.system_edges && drawn_there(e)).and_then(|_| crate::system_overlap::below(ctx, n));
    if below.is_some_and(|b| !b.overlaps) {
        return None;
    }
    let pad = backdrop::pad(n, ctx.scale);
    let p = i32::try_from(pad).unwrap_or(0);
    let back = backdrop::backdrop(pix, ctx.under, lx.saturating_sub(p), ly.saturating_sub(p), lw + pad * 2, lh + pad * 2)?;
    let canvas = || backdrop::canvas(pix, ctx.under) - figcraft_geom::kurbo::Vec2::new(f64::from(lx), f64::from(ly));
    // The picture that is blurred ends with the image and with each frame round the layer that clips it; what glass shows
    // goes on past those frames.
    let glass = n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::Glass(_)));
    // A layer that only lies beside it, in the same pixels, isn't taken in.
    let mut back = back;
    // Glass takes in what the frames round it cut off as well.
    let open = if glass && below.is_some() { crate::system_backdrop::cut_into(ctx.doc, n) } else { Vec::new() };
    if (below.is_some_and(|b| b.beside) || !open.is_empty())
        && let Some(alone) =
            crate::system_backdrop::beneath_alone(ctx, n.id, figcraft_geom::transform_rect_bbox(ctx.doc.world_transform(n.id), n.local_rect()), open)
        && let Some(part) = backdrop::backdrop(&alone, None, on.0.saturating_sub(p), on.1.saturating_sub(p), back.width(), back.height())
    {
        back = part;
    }
    let room = ctx.system_drawing.then(|| {
        let clips = || clips_round(ctx.doc, n, lxf).filter(|_| !glass);
        let own = |c: &Rect| [c.x0 - whole.x0, c.y0 - whole.y0, c.x1 - whole.x1, c.y1 - whole.y1].iter().all(|d| d.abs() < 0.01);
        let within = |far: bool| clips().filter(|c| !far || !own(c)).fold(canvas(), |room, c| room.intersect(c));
        let [a, b, c, d, ..] = lxf.as_coeffs();
        let turned = if a.abs() + d.abs() >= b.abs() + c.abs() { (a < 0.0, d < 0.0) } else { (c < 0.0, b < 0.0) };
        crate::system_backdrop::Room { whole, all: within(false), far: within(true), turned }
    });
    let seen = room.map(|room| whole.intersect(room.all));
    let smaller = room.zip(backdrop::blurs_smaller(n, ctx.scale)).and_then(|(room, by)| {
        let export = ctx.export.filter(drawn_there).filter(|_| !crate::system_backdrop::in_glass(ctx.doc, n.id));
        let mut small = export.and_then(|_| crate::system_backdrop::beneath(ctx, n.id, room.moved(there), by))?;
        small.at = (small.at.0 - i64::from(on.0), small.at.1 - i64::from(on.1));
        Some(small)
    });
    let (exact, smaller, place) = (ctx.system_edges, smaller.as_ref(), backdrop::place(n, sh, lxf));
    backdrop::effects(
        n,
        backdrop::EffectFrame {
            shape: sh,
            back: &back,
            pad,
            size: (lw, lh),
            xf: lxf,
            scale: ctx.scale,
            uncut,
            seen,
            exact,
            smaller,
            place,
            inner: None,
        },
    )
}

/// Node `n`'s layer blur, noise, texture and shader on its `layer`, in list order.
fn layer_effects(ctx: &Ctx, layer: &mut Pixmap, n: &Node, id: NodeId, lxf: Affine) {
    for e in n.effects.iter().filter(|e| e.visible) {
        match &e.kind {
            EffectKind::LayerBlur(b) => blur::apply(layer, b, (n.width, n.height), lxf, ctx.scale, (ctx.system_drawing, ctx.system_edges)),
            EffectKind::Noise(nz) => {
                let (seed, at) = GrainAnchor::resolve(nz.anchor, id);
                grain::noise(layer, nz, lxf * at, seed);
            }
            EffectKind::Texture(t) => {
                let (seed, at) = GrainAnchor::resolve(t.anchor, id);
                grain::texture(layer, t, lxf * at, ctx.scale, seed);
            }
            EffectKind::Shader(s) => {
                // The pointer in the layer's own coordinates.
                let pointer = ctx.live.pointer.map(|p| ctx.doc.world_transform(id).inverse() * p);
                crate::shader::shader(layer, s, lxf, (n.width, n.height), ctx.live.time, pointer);
            }
            _ => {}
        }
    }
}

fn draw_outline(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize) {
    let color = if ctx.outline.light { tiny_skia::Color::WHITE } else { tiny_skia::Color::BLACK };
    let paint = tiny_skia::Paint { shader: tiny_skia::Shader::SolidColor(color), anti_alias: true, ..Default::default() };
    let stroke = tiny_skia::Stroke { width: 1.0 / ctx.scale.max(1e-6) as f32, ..Default::default() };
    if let Some((path, _)) = node_outline(ctx.doc, n)
        && !matches!(n.kind, NodeKind::Group)
        && let Some(tp) = ts_path(&path)
    {
        pix.stroke_path(&tp, &paint, &stroke, ts_transform(xf), None);
    }
    // Object bounds: the box of every layer whose outline isn't its box already.
    let boxed = matches!(n.kind, NodeKind::Rectangle) && n.corners.uniform() == Some(0.0) || n.kind.is_frame_like();
    if ctx.outline.bounds
        && !boxed
        && let Some(tp) = ts_path(&figcraft_geom::kurbo::Shape::to_path(&n.local_rect(), 0.1))
    {
        pix.stroke_path(&tp, &paint, &stroke, ts_transform(xf), None);
    }
    if !matches!(n.kind, NodeKind::BooleanOp { .. }) && !n.hides_contents() {
        figcraft_doc::each_repeat(ctx.doc, n, |t| {
            for c in n.paint_order() {
                draw_node(ctx, pix, c, xf * t, depth + 1);
            }
        });
    }
}

/// Whether `n`'s own paints blend only among themselves: every layer but a pass-through one (a
/// layer in a blend mode of its own, Normal included, is a group of its own).
fn isolates_paints(n: &Node) -> bool {
    n.blend != BlendMode::PassThrough
}

/// A vector's network when any of its regions has paints or a paint frame of its own.
fn region_painted(n: &Node) -> Option<&figcraft_doc::VectorNetwork> {
    match &n.kind {
        NodeKind::Vector { network } if network.regions.iter().any(|r| r.fills.is_some() || r.paint_space.is_some()) => Some(network),
        _ => None,
    }
}

/// Each region of a vector with region paints, filled with its own paints (or the layer's) in its
/// own paint frame.
fn fill_vector_regions(ctx: &Ctx, pix: &mut Pixmap, n: &Node, network: &figcraft_doc::VectorNetwork, xf: Affine) {
    let drawn = figcraft_doc::geometry::drawn_network(network, n.corners.smoothing);
    let net = drawn.as_ref();
    for (i, region) in net.regions.iter().enumerate() {
        let paints = region.fills.as_deref().unwrap_or(&n.fills);
        if let Some(mut path) = net.region_path(i) {
            let (pw, ph, frame) = region.paint_frame(n.width, n.height);
            path.apply_affine(frame.inverse());
            let Some(tp) = ts_path(&path) else { continue };
            let rule = if region.winding == figcraft_doc::WindingRule::EvenOdd { FillRule::EvenOdd } else { FillRule::Winding };
            fill_with(pix, PaintArea::new(&tp, rule), paints, pw, ph, xf * frame, ctx, isolates_paints(n));
        }
    }
}

/// `n`'s box in its parent's space, when its fill can meet a sibling's along an edge with nothing
/// else drawn against it: a visible, unrotated, square-cornered rectangle or frame with a fill and
/// no stroke, effect or children.
fn snapping_box(n: &Node) -> Option<Rect> {
    let boxed = matches!(n.kind, NodeKind::Rectangle | NodeKind::Frame) && n.corners.uniform() == Some(0.0);
    let filled = n.fills.iter().any(|p| p.visible && p.opacity > 0.0);
    let bare = !n.has_visible_stroke() && n.children.is_empty() && !n.effects.iter().any(Effect::shows);
    if !(boxed && filled && bare && n.visible && !n.is_mask && n.opacity > 0.0 && lod::axis_aligned(n.transform)) {
        return None;
    }
    let b = figcraft_geom::transform_rect_bbox(n.transform, n.local_rect());
    (b.width() > 1e-3 && b.height() > 1e-3).then_some(b)
}

/// What `n` lends a sibling's edge when the sibling snaps to it: its box and whether it is opaque
/// (see [`snapped_box`]); None when it has no box to meet along an edge.
pub(crate) fn snap_edge(n: &Node) -> Option<(Rect, bool)> {
    snapping_box(n).map(|b| (b, opaque_box(n)))
}

/// Whether `n` covers its box at full alpha, normally blended: drawn twice over a strip, it looks
/// the same.
fn opaque_box(n: &Node) -> bool {
    use figcraft_color::BlendMode as B;
    let fills = || n.fills.iter().filter(|p| p.visible);
    n.opacity >= 1.0 && matches!(n.blend, B::Normal | B::PassThrough) && fills().all(|p| p.blend == B::Normal) && fills().any(crate::shadow::opaque)
}

/// A box's sides (left, top, right, bottom): where each lies and the stretch along it.
fn sides(b: Rect) -> [(f64, (f64, f64)); 4] {
    [(b.x0, (b.y0, b.y1)), (b.y0, (b.x0, b.x1)), (b.x1, (b.y0, b.y1)), (b.y1, (b.x0, b.x1))]
}

/// How near, in units, sides lie to count as on one line, and stretches along it to count as
/// meeting: float noise in stored positions, not a gap anyone drew.
const EDGE_EPS: f64 = 1.0 / 4096.0;

/// A stretch of a line covered by box sides, merged, where across the line they lie, and whether
/// all their boxes are [`opaque_box`]es.
#[derive(Clone, Copy)]
struct Span {
    lo: f64,
    hi: f64,
    at_lo: f64,
    at_hi: f64,
    opaque: bool,
}

/// Sides of boxes by which side they are and where they lie (to [`EDGE_EPS`]): the stretches
/// along that line they cover, merged and in order.
type Edges = HashMap<(usize, i64), Vec<Span>>;

fn edge_key(side: usize, at: f64) -> (usize, i64) {
    (side, (at / EDGE_EPS).round() as i64)
}

/// The sides of `parent`'s children's [`snapping_box`]es, but for those in `skip` (not drawn here).
fn box_edges<'a>(doc: &'a Document, bounds: &Bounds<'a>, parent: &Node, skip: &[NodeId]) -> Edges {
    let mut edges = Edges::new();
    for n in parent.children.iter().filter(|c| !skip.contains(c)).filter_map(|&c| bounds.node(doc, c)) {
        let Some(b) = snapping_box(n) else { continue };
        let opaque = opaque_box(n);
        for (side, (at, (lo, hi))) in sides(b).into_iter().enumerate() {
            edges.entry(edge_key(side, at)).or_default().push(Span { lo, hi, at_lo: at, at_hi: at, opaque });
        }
    }
    for spans in edges.values_mut() {
        spans.sort_by(|a, b| a.lo.total_cmp(&b.lo));
        let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
        for &s in spans.iter() {
            match merged.last_mut() {
                Some(last) if s.lo <= last.hi + EDGE_EPS => {
                    last.hi = last.hi.max(s.hi);
                    last.at_lo = last.at_lo.min(s.at_lo);
                    last.at_hi = last.at_hi.max(s.at_hi);
                    last.opaque &= s.opaque;
                }
                _ => merged.push(s),
            }
        }
        *spans = merged;
    }
    edges
}

/// The merged stretch of `side` sides, all within `tol` (at most [`EDGE_EPS`]) of the line at
/// `at`, that covers the whole of `lo..hi`.
fn covering(edges: &Edges, side: usize, at: f64, (lo, hi): (f64, f64), tol: f64) -> Option<Span> {
    let (_, k) = edge_key(side, at);
    (k.saturating_sub(1)..=k.saturating_add(1)).find_map(|k| {
        let spans = edges.get(&(side, k))?;
        let s = spans[..spans.partition_point(|s| s.lo <= lo + EDGE_EPS)].last()?;
        (s.hi >= hi - EDGE_EPS && (s.at_lo - at).abs() <= tol && (s.at_hi - at).abs() <= tol).then_some(*s)
    })
}

/// `n`'s box drawn at `xf`, in device pixels, its sides that meet sibling boxes (all
/// [`snapping_box`]es) along their whole length moved to a whole pixel; None when no side does.
/// Each covering part of the pixels along their shared edge, two layers would let a hairline of
/// what lies under them show through (#544). Sides whose stretches match round to the nearest
/// pixel alike; a side meeting part of a longer one, which keeps its place, rounds outward over
/// it when both are [`opaque_box`]es (translucent, the strip drawn twice would show darker) and
/// stays put otherwise. A side, or part of one, meeting nothing keeps its exact coverage. An
/// export of a page the system draws ([`Ctx::system_edges`]) moves none: its graphics fill each
/// box where it lies, hairline and all.
pub(crate) fn snapped_box(ctx: &Ctx, n: &Node, xf: Affine) -> Option<Rect> {
    if ctx.system_edges {
        return None;
    }
    let b = snapping_box(n)?;
    let parent = n.parent?;
    if !lod::axis_aligned(xf) {
        return None;
    }
    // Parent space to device: unrotated, perhaps flipped.
    let to_dev = xf * n.transform.inverse();
    let c = to_dev.as_coeffs();
    let sides = sides(b);
    let opaque = opaque_box(n);
    // For a side that meets others: Some(the line, in parent space, that it and the sides it
    // matches all round to the nearest pixel), or None to round outward. None for one that doesn't.
    let rounding: [Option<Option<f64>>; 4] = {
        let mut cache = ctx.bounds.edges.borrow_mut();
        let edges = cache
            .entry(parent)
            .or_insert_with(|| ctx.bounds.node(ctx.doc, parent).map(|p| box_edges(ctx.doc, ctx.bounds, p, ctx.skip)).unwrap_or_default());
        std::array::from_fn(|side| {
            let (at, along) = sides[side];
            // A real gap or overlap a sixteenth of a device pixel wide or more is not a shared edge.
            let tol = EDGE_EPS.min(1.0 / 16.0 / c[if side % 2 == 0 { 0 } else { 3 }].abs());
            let theirs = covering(edges, (side + 2) % 4, at, along, tol)?;
            let ours = covering(edges, side, at, along, tol);
            let matched = ours.is_some_and(|o| (o.lo - theirs.lo).abs() <= EDGE_EPS && (o.hi - theirs.hi).abs() <= EDGE_EPS);
            // Both sides of the line pick the same one, so a hair apart they still round alike.
            let line = matched.then(|| ours.map_or(at, |o| o.at_lo).min(theirs.at_lo));
            (matched || opaque && theirs.opaque).then_some(line)
        })
    };
    if rounding.iter().all(Option::is_none) {
        return None;
    }
    let dev = [
        (to_dev * figcraft_geom::Point::new(b.x0, 0.0)).x,
        (to_dev * figcraft_geom::Point::new(0.0, b.y0)).y,
        (to_dev * figcraft_geom::Point::new(b.x1, 0.0)).x,
        (to_dev * figcraft_geom::Point::new(0.0, b.y1)).y,
    ];
    let [x0, y0, x1, y1] = std::array::from_fn(|side| {
        let v = dev[side];
        match rounding[side] {
            None => v,
            Some(Some(line)) if side % 2 == 0 => (to_dev * figcraft_geom::Point::new(line, 0.0)).x.round(),
            Some(Some(line)) => (to_dev * figcraft_geom::Point::new(0.0, line)).y.round(),
            Some(None) if v < dev[(side + 2) % 4] => v.floor(),
            Some(None) => v.ceil(),
        }
    });
    let s = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
    (s.is_finite() && s.width() > 0.0 && s.height() > 0.0).then_some(s)
}

/// Fills `n`'s closed outline `path` (by `rule`, drawn at `xf`) with `paints`, out to the middle of
/// a stroke that hides it ([`fill_to_stroke_middle`]).
fn fill_outline(ctx: &Ctx, pix: &mut Pixmap, n: &Node, paints: &[Paint], path: &BezPath, rule: FillRule, xf: Affine) {
    let under =
        if system_border(ctx, n, true).is_some() && !matches!(n.kind, NodeKind::Text(_)) { None } else { fill_to_stroke_middle(n, path, rule) };
    let (path, rule) = under.as_ref().map_or((path, rule), |(p, r)| (&**p, *r));
    if let Some(tp) = ts_path(path) {
        fill_with(pix, PaintArea::of(&tp, path, rule), paints, n.width, n.height, xf, ctx, isolates_paints(n));
    }
}

/// Fill `glyphs`, whose outlines `path` holds, with `paints` through the system's own text drawing
/// ([`figcraft_text::glyph_cover`]). False, with nothing drawn, where it can't, and for paints that
/// aren't plain colours.
fn draw_by_the_system(
    ctx: &Ctx,
    pix: &mut Pixmap,
    paints: &[Paint],
    glyphs: &[&figcraft_text::Glyph],
    path: &tiny_skia::Path,
    (xf, turned): (Affine, bool),
) -> bool {
    let shown = || paints.iter().filter(|p| p.visible && p.opacity > 0.0);
    let plain = |p: &Paint| matches!(p.kind, PaintKind::Solid { .. }) && matches!(p.blend, BlendMode::Normal | BlendMode::PassThrough);
    if !shown().all(plain) {
        return false;
    }
    let size = (pix.width(), pix.height());
    let Some(b) = path.bounds().transform(ts_transform(xf)) else { return false };
    let Some(area) = int_rect(Rect::new(b.left().into(), b.top().into(), b.right().into(), b.bottom().into()).inflate(2.0, 2.0), size) else {
        return true;
    };
    let at = Affine::translate((-f64::from(area.x()), -f64::from(area.y()))) * xf;
    let corner = Image::of(pix, ctx.under).corner((area.x(), area.y()), (area.width(), area.height()));
    let Some(cover) = figcraft_text::glyph_cover(glyphs, (at, turned), (area.width() as usize, area.height() as usize), corner) else { return false };
    let Some(mut edges) = Mask::new(area.width(), area.height()) else { return false };
    edges.data_mut().copy_from_slice(&cover);
    for p in shown() {
        if let PaintKind::Solid { color } = p.kind
            && let Some(color) = tiny_skia::Color::from_rgba(color.r, color.g, color.b, color.a * p.opacity)
        {
            ctx.fill_levels(pix, (area.x(), area.y()), &edges, color);
        }
    }
    true
}

/// Whether text `n` has its letters on the pixels the system's text drawing puts them on: not where
/// they follow a path or have a stroke, which follows the outline as designed, nor where several fills show in them:
/// they are drawn as any shape then.
fn has_letters_on_pixels(n: &Node, t: &figcraft_doc::TextData) -> bool {
    t.outlined == figcraft_doc::TextOutlined::No && as_letters(n, t)
}

/// Whether the system's text drawing draws text `n`, on whole pixels or not.
fn as_letters(n: &Node, t: &figcraft_doc::TextData) -> bool {
    let several = |fills: &[Paint]| fills.iter().filter(|f| f.visible && f.opacity > 0.0).count() > 1;
    let runs = || t.runs.iter().map(|r| &r.style).chain([&t.style]).filter_map(|s| s.fills.as_ref()).any(|f| several(f));
    !several(&n.fills) && !runs() && t.system_text && t.path.is_none() && !n.has_visible_stroke()
}

/// The outline of text `n` as its fills draw it at `xf`, where that isn't as designed
/// ([`has_letters_on_pixels`]).
fn letters_on_pixels(n: &Node, xf: Affine) -> Option<(BezPath, FillRule)> {
    letters_by(n, xf, figcraft_text::Glyph::pixel_path)
}

/// Whether text `n` is drawn in one opaque colour: a sharp shadow is then its own pixels.
fn one_ink(n: &Node) -> bool {
    let solid = |f: &[Paint]| f.iter().filter(|f| f.visible && f.opacity > 0.0).all(shadow::opaque);
    let NodeKind::Text(t) = &n.kind else { return false };
    solid(&n.fills) && t.runs.iter().map(|r| &r.style).chain([&t.style]).filter_map(|s| s.fills.as_ref()).all(|f| solid(f))
}

/// The outline a soft shadow of text `n` is cast from at `xf`, where its letters are on pixels.
fn shadowed_letters(n: &Node, xf: Affine) -> Option<(BezPath, FillRule)> {
    letters_by(n, Step::at(xf * figcraft_geom::Point::ORIGIN).whole(xf), figcraft_text::Glyph::shadow_path)
}

fn letters_by(n: &Node, xf: Affine, path: fn(&figcraft_text::Glyph, Affine) -> Option<BezPath>) -> Option<(BezPath, FillRule)> {
    let NodeKind::Text(t) = &n.kind else { return None };
    if !has_letters_on_pixels(n, t) {
        return None;
    }
    let (layout, dy) = figcraft_text::layout_node(n)?;
    let to_box = Affine::translate((0.0, dy));
    let mut all = BezPath::new();
    for g in &layout.glyphs {
        // A picture's own outline isn't what is drawn: it stays as designed.
        let held = if g.color(1.0).is_some() { None } else { path(g, xf * to_box) };
        all.extend(held.unwrap_or_else(|| g.path()));
    }
    for d in &layout.decorations {
        all.extend(d.path());
    }
    all.apply_affine(to_box);
    Some((all, FillRule::Winding))
}

/// The page area text `n` counts for in an export under `world`, where its letters are drawn as the
/// system draws them ([`has_letters_on_pixels`]); `None` elsewhere, for text that is turned or
/// stretched, and for text without letters or with pictures among them.
///
/// Exported by itself (`alone`), that is what its letters cover, less an edge too thin to show. In
/// another layer it is the text's box from its first line down, wider where a letter leaves it at a
/// side. Letters under the box, which it has no room for, don't count.
pub(crate) fn system_text_bounds(n: &Node, world: Affine, alone: bool) -> Option<Rect> {
    use figcraft_geom::kurbo::Shape;
    /// The part of a pixel that doesn't show.
    const FAINT: f64 = 0.01;
    let NodeKind::Text(t) = &n.kind else { return None };
    let [a, b, c, d, ..] = world.as_coeffs();
    let upright = b == 0.0 && c == 0.0 && a > 0.0 && (a - d).abs() < 1e-9 * a;
    if !upright || !has_letters_on_pixels(n, t) {
        return None;
    }
    // Emoji and other pictures have no outline to go by.
    if figcraft_text::layout_node(n)?.0.glyphs.iter().any(|g| g.color(1.0).is_some()) {
        return None;
    }
    if alone {
        let (mut letters, _) = letters_on_pixels(n, world)?;
        letters.apply_affine(world);
        let b = letters.bounding_box();
        return (b.width() > 2.0 * FAINT && b.height() > 2.0 * FAINT).then(|| b.inset(-FAINT));
    }
    let (layout, dy) = figcraft_text::layout_node(n)?;
    let letters = layout.to_path();
    let ink = (!letters.elements().is_empty()).then(|| letters.bounding_box())?;
    let b = Rect::new(ink.x0.min(0.0), dy.clamp(0.0, n.height), ink.x1.max(n.width), n.height);
    Some(figcraft_geom::transform_rect_bbox(world, b))
}

/// `n`'s fills with the rest of its `surface`, cut once by its closed outline `path` (see
/// [`fill_outline`]). False when it can't be drawn so.
fn cut_surface(ctx: &Ctx, pix: &mut Pixmap, n: &Node, surface: Surface, path: &BezPath, rule: FillRule, xf: Affine) -> bool {
    let under =
        if system_border(ctx, n, true).is_some() && !matches!(n.kind, NodeKind::Text(_)) { None } else { fill_to_stroke_middle(n, path, rule) };
    let (path, rule) = under.as_ref().map_or((path, rule), |(p, r)| (&**p, *r));
    let Some(tp) = ts_path(path) else { return true };
    let mut done = false;
    ctx.step(pix, |pix| {
        let surface = Surface { on: Some(Image::of(pix, ctx.under)), ..surface };
        done = surface.draw_cut(pix, (path, rule), xf, ctx.system_edges, |p, all, at| {
            let area = PaintArea { path: all, rule: FillRule::Winding, within: tp.bounds(), own: None, letters: &[] };
            fill_with(p, area, &n.fills, n.width, n.height, at, &Ctx { cut: None, ..*ctx }, isolates_paints(n));
        });
    });
    done
}

/// How the system's graphics draw a border inside or outside a closed shape.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Border {
    /// Over the fills, cut by the outline on its own ([`edge::border`]).
    Over,
    /// Inside a shape with an opaque fill: with the fills, one cut for both.
    Together,
    /// Outside one: whole on both sides of the outline, and the fills over it.
    Under,
}

/// How `n`'s border is drawn where it is as the system's graphics draw one ([`Border`]); `None`
/// where it is drawn as elsewhere.
fn system_border(ctx: &Ctx, n: &Node, closed: bool) -> Option<Border> {
    let props = &n.stroke;
    if !ctx.system_edges || !closed || !n.has_visible_stroke() || !plain_stroke(n) || props.sides.is_some() {
        return None;
    }
    // Only an outline has two sides: a network's other lines are stroked over their middle. Points
    // with joins of their own are drawn by the stroke.
    if let NodeKind::Vector { network } = &n.kind
        && (!network.is_one_outline() || network.has_point_styles(props.join))
    {
        return None;
    }
    let opaque = n.fills.iter().any(|f| f.visible && shadow::fills_opaque(ctx.doc, n, f));
    match props.align {
        StrokeAlign::Center => None,
        StrokeAlign::Inside if opaque => Some(Border::Together),
        StrokeAlign::Outside if opaque => Some(Border::Under),
        StrokeAlign::Inside | StrokeAlign::Outside => Some(Border::Over),
    }
}

/// Draw `n`'s strokes along its closed outline `path` (filled by `rule`) as `how` says, but for its last cut where that
/// is with the fills'. False, with nothing drawn, when it can't.
fn draw_system_border(ctx: &Ctx, pix: &mut Pixmap, n: &Node, (path, rule): (&BezPath, FillRule), how: Border, xf: Affine) -> bool {
    let w = n.stroke.weight;
    let band = system_band(n, path, w).unwrap_or_else(|| (figcraft_pathops::stroke_center(path, w * 2.0, &n.stroke), FillRule::Winding));
    let (Some(tp), Some(area)) = (ts_path(path), ts_path(&band.0)) else { return false };
    let image = Image::of(pix, ctx.under);
    let shape = Exact::new(&tp, path, xf).on(image);
    let cut = (how == Border::Over).then_some((shape, rule, n.stroke.align == StrokeAlign::Inside));
    let line = system_line(&n.stroke, w * 2.0).map(|line| (shape, line));
    let Some((cover, place)) = edge::border(pix, (Exact::new(&area, &band.0, xf).on(image), band.1), line, cut, xf) else { return true };
    paint_border(ctx, pix, n, (&cover, place), area.bounds(), xf)
}

/// What lies within `reach` of `path`, a closed shape's outline, to either side of it, as the system draws a line
/// round one. `None` for a shape it can't be told of.
fn system_band(n: &Node, path: &BezPath, reach: f64) -> Option<(BezPath, FillRule)> {
    // A square corner grows square: what shows of an inside border's is cut off, an outside one's
    // is as its join (a right angle's miter is √2 long).
    let square = n.stroke.align == StrokeAlign::Inside || (n.stroke.join == StrokeJoin::Miter && n.stroke.miter_limit > std::f64::consts::SQRT_2);
    let side = |by| crate::system_curves::beside_line(path, by, square);
    let mut band = side(reach)?;
    band.extend(side(-reach)?);
    Some((band, FillRule::EvenOdd))
}

/// Draw `n`'s strokes over the middle of its lines `path`, whose outline is `area`, as the system's graphics do.
/// False, with nothing drawn, when it can't.
fn draw_system_line(ctx: &Ctx, pix: &mut Pixmap, n: &Node, path: &BezPath, (area, rule): (&tiny_skia::Path, FillRule), xf: Affine) -> bool {
    let props = &n.stroke;
    if !(ctx.system_edges && figcraft_text::system_ink() && plain_stroke(n) && props.align == StrokeAlign::Center && props.sides.is_none())
        || matches!(&n.kind, NodeKind::Vector { network } if network.has_point_styles(props.join))
    {
        return false;
    }
    let (Some(tp), Some(line)) = (ts_path(path), system_line(props, props.weight)) else { return false };
    let band = system_band(n, path, props.weight / 2.0).and_then(|(p, rule)| Some((ts_path(&p)?, p, rule)));
    let (around, rule) = band.as_ref().map_or((area.into(), rule), |(t, p, rule)| (Exact::new(t, p, xf), *rule));
    let image = Image::of(pix, ctx.under);
    let Some((cover, place)) = edge::border(pix, (around.on(image), rule), Some((Exact::new(&tp, path, xf).on(image), line)), None, xf) else {
        return true;
    };
    paint_border(ctx, pix, n, (&cover, place), area.bounds(), xf)
}

/// Draw `n`'s dashed strokes along its lines `path` (a closed shape filled by `rule`) as the system's graphics do: inside
/// or outside, twice as wide and cut by the outline. False, with nothing drawn, when it can't.
fn draw_system_dashes(ctx: &Ctx, pix: &mut Pixmap, n: &Node, (path, rule): (&BezPath, FillRule), xf: Affine) -> bool {
    if !(ctx.system_edges && figcraft_text::system_ink()) || n.stroke.dashes.is_empty() {
        return false;
    }
    let Some(dashes) = figcraft_pathops::system_dash::system_dashes(path, &n.stroke) else { return false };
    let width = n.stroke.weight * if dashes.align == StrokeAlign::Center { 1.0 } else { 2.0 };
    let band = figcraft_pathops::stroke_center(&dashes.lines, width, &dashes.stroke);
    let (Some(shape), Some(lines), Some(area)) = (ts_path(path), ts_path(&dashes.lines), ts_path(&band)) else { return false };
    let image = Image::of(pix, ctx.under);
    let cut = (dashes.align != StrokeAlign::Center).then(|| (Exact::new(&shape, path, xf).on(image), rule, dashes.align == StrokeAlign::Inside));
    let line = system_line(&dashes.stroke, width).map(|line| (Exact::new(&lines, &dashes.lines, xf).on(image), line));
    let Some((cover, place)) = edge::border(pix, (Exact::new(&area, &band, xf).on(image), FillRule::Winding), line, cut, xf) else { return true };
    paint_border(ctx, pix, n, (&cover, place), area.bounds(), xf)
}

/// The dashes along `n`'s outline `path` where the system's graphics put them (cached); `None` where they don't
/// draw it, or it has none.
fn system_dashes(ctx: &Ctx, n: &Node, path: &BezPath) -> Option<Arc<BezPath>> {
    let props = &n.stroke;
    if !ctx.system_drawing || props.dashes.is_empty() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_path(path, &mut h);
    format!("system {props:?}").hash(&mut h);
    let key = h.finish();
    if let Some(p) = locked(stroke_cache()).get(key) {
        return Some(p);
    }
    let out = Arc::new(figcraft_pathops::system_dash::system_dash_outline(path, props)?);
    locked(stroke_cache()).insert(key, out.clone());
    Some(out)
}

/// The line of `props`, `width` wide, for the system to draw; `None` for one with ends it has none of.
fn system_line(props: &figcraft_doc::StrokeProps, width: f64) -> Option<crate::system_path::Line> {
    use figcraft_doc::StrokeCap;
    let cap = match props.cap_start {
        StrokeCap::None => tiny_skia::LineCap::Butt,
        StrokeCap::Round => tiny_skia::LineCap::Round,
        StrokeCap::Square => tiny_skia::LineCap::Square,
        _ => return None,
    };
    let join = match props.join {
        StrokeJoin::Miter => tiny_skia::LineJoin::Miter,
        StrokeJoin::Bevel => tiny_skia::LineJoin::Bevel,
        StrokeJoin::Round => tiny_skia::LineJoin::Round,
    };
    (props.cap_end == props.cap_start).then_some(crate::system_path::Line { width, cap, join, miter_limit: props.miter_limit })
}

/// Paint `n`'s strokes over what `cover` covers of `pix`, its top-left at `place`: `within` the border's own box.
fn paint_border(ctx: &Ctx, pix: &mut Pixmap, n: &Node, (cover, place): (&Pixmap, (i32, i32)), within: tiny_skia::Rect, xf: Affine) -> bool {
    let shown = || n.strokes.iter().filter(|p| p.visible && p.opacity > 0.0);
    // In a plain colour, that takes its share of each pixel first, as in any fill.
    // So it does in one that adds up no further than white or black: before that.
    let plain = |p: &Paint| matches!(p.kind, PaintKind::Solid { .. }) && (matches!(p.blend, BlendMode::Normal | BlendMode::PassThrough) || adds(p));
    let room = shown().any(adds).then(|| crate::layer_budget::Held::take(cover.width(), cover.height(), 1));
    if shown().all(plain) && !matches!(room, Some(None)) {
        let edges = Mask::from_pixmap(cover.as_ref(), tiny_skia::MaskType::Alpha);
        for p in shown() {
            if let PaintKind::Solid { color } = p.kind
                && let Some(color) = tiny_skia::Color::from_rgba(color.r, color.g, color.b, color.a * p.opacity.clamp(0.0, 1.0))
            {
                if adds(p)
                    && let Some(mut alone) = Pixmap::new(cover.width(), cover.height())
                {
                    crate::levels::fill(&mut alone, (0, 0), &edges, color, tiny_skia::BlendMode::SourceOver);
                    ctx.lay(pix, place, &alone, 1.0, p.blend);
                } else {
                    ctx.fill_levels(pix, place, &edges, color);
                }
            }
        }
        return true;
    }
    let mut done = false;
    ctx.step(pix, |pix| {
        done = edge::through(pix, cover, place, xf, |_, drawn, all, at| {
            let area = PaintArea { path: all, rule: FillRule::Winding, within, own: None, letters: &[] };
            fill_with(drawn, area, &n.strokes, n.width, n.height, at, &Ctx { cut: None, ..*ctx }, isolates_paints(n));
        });
    });
    done
}

/// Whether the system's graphics cut `n`'s fills and inner shadows by its outline together: where a plain
/// fill shows and nothing under it blends by a mode of its own.
fn is_one_surface(n: &Node) -> bool {
    let plain = |b: BlendMode| matches!(b, BlendMode::Normal | BlendMode::PassThrough);
    let mut fills = n.fills.iter().filter(|f| f.visible && f.opacity > 0.0).peekable();
    fills.peek().is_some()
        && fills.all(|f| plain(f.blend))
        && n.effects.iter().filter(|e| e.visible).all(|e| !matches!(&e.kind, EffectKind::DropShadow(s) if !plain(s.blend)))
}

/// Whether the bottom fill of `n` is opaque and plain, or all of them are plain: the system's graphics then cut the fills
/// and what the frame clips at once. Over any other, each fill meets the edge on its own, as without contents, and those are clipped after.
fn rests_on_a_fill(doc: &Document, n: &Node) -> bool {
    let shown = || n.fills.iter().filter(|f| f.visible && f.opacity > 0.0);
    shown().next().is_none_or(|f| shadow::fills_opaque(doc, n, f)) || shown().all(|f| matches!(f.blend, BlendMode::Normal | BlendMode::PassThrough))
}

/// Whether a layer in `n` shows what lies behind it, blurred or through glass: that goes on past `n`'s edge.
fn sees_backdrop(doc: &Document, n: &Node) -> bool {
    doc.subtree(n.id).iter().skip(1).any(|c| doc.node(*c).is_some_and(backdrop::has_effects))
}

/// The paints from the last one that hides those under it: the system draws a text's letters, or a shape, in no others, so
/// their edges aren't covered twice.
fn from_opaque(paints: &[Paint]) -> &[Paint] {
    let hides =
        |p: &Paint| p.visible && p.opacity >= 1.0 && p.blend == BlendMode::Normal && matches!(&p.kind, PaintKind::Solid { color } if color.a >= 1.0);
    paints.get(paints.iter().rposition(hides).unwrap_or(0)..).unwrap_or(paints)
}

/// Where the letters of a text lie past its box.
enum Past {
    /// Nowhere that matters: they are all drawn.
    No,
    /// Partly: the box cuts them.
    Cut,
    /// So far up that none is drawn.
    Gone,
}

/// Where the text `t` of `n` shows where its lines don't fit its box: in that. In a file its app saved, where the letters
/// lay then as well, and a pixel at either side of the box.
fn text_shows(n: &Node, t: &figcraft_doc::TextData) -> Rect {
    t.saved_ink.map_or(n.local_rect(), |[x0, y0, x1, y1]| Rect::new(x0, y0, x1, y1).union(n.local_rect().inflate(1.0, 0.0)))
}

/// The box `r` with its sides moved out to whole pixels of what `xf` puts it on, where it is upright there.
fn on_pixels_round(r: Rect, xf: Affine) -> Rect {
    const HAIR: f64 = 1e-3;
    if !is_axis_aligned(xf) || xf.determinant().abs() < 1e-12 {
        return r;
    }
    let on = figcraft_geom::transform_rect_bbox(xf, r).inflate(-HAIR, -HAIR).expand();
    figcraft_geom::transform_rect_bbox(xf.inverse(), on)
}

/// Where the letters of the text `t` of `n` lie past its box, on a page the system draws: it keeps what a text shows to
/// that ([`text_shows`]), and draws none where it would start more than the box's height above it.
fn text_past_its_box(ctx: &Ctx, n: &Node, t: &figcraft_doc::TextData) -> Past {
    use figcraft_geom::Shape;
    const HAIR: f64 = 0.01;
    if !ctx.system_drawing || !t.system_text || t.path.is_some() || t.outlined != figcraft_doc::TextOutlined::No {
        return Past::No;
    }
    let Some((layout, dy)) = figcraft_text::layout_node(n) else { return Past::No };
    if dy < -n.height - HAIR {
        return Past::Gone;
    }
    // Lines that fit, or nearly so, aren't cut, wherever their letters reach.
    const NEARLY: f64 = 1.0;
    let wide = layout.lines.iter().map(|l| l.width).fold(0.0, f64::max);
    if wide <= n.width + NEARLY && layout.height <= n.height + NEARLY {
        return Past::No;
    }
    let letters = layout.to_path();
    let ink = if letters.elements().is_empty() { Rect::ZERO } else { letters.bounding_box() + figcraft_geom::kurbo::Vec2::new(0.0, dy) };
    let shows = text_shows(n, t);
    let within = ink.x0 > shows.x0 - HAIR && ink.y0 > shows.y0 - HAIR && ink.x1 < shows.x1 + HAIR && ink.y1 < shows.y1 + HAIR;
    if within { Past::No } else { Past::Cut }
}

/// [`draw_content`] of the text `t` of `n`.
fn draw_text(ctx: &Ctx, pix: &mut Pixmap, (n, t): (&Node, &figcraft_doc::TextData), xf: Affine, surface: Surface) {
    let (w, h) = (n.width, n.height);
    ctx.step(pix, |pix| surface.draw_back(pix));
    let Some((layout, dy)) = figcraft_text::layout_node(n) else { return };
    let gxf = xf * Affine::translate((0.0, dy));
    // Colour glyphs (emoji) carry their own ink, which draws instead of their outline: a
    // bitmap the font ships, or COLR layers with a colour each.
    let gs = gxf.determinant().abs().sqrt();
    let mut ink: Vec<(usize, Ink)> = Vec::new();
    // Group glyphs by style so runs with their own fills paint with them.
    let mut by_style: HashMap<usize, BezPath> = HashMap::new();
    let mut letters: HashMap<usize, Vec<tiny_skia::Path>> = HashMap::new();
    // Letters on the pixels the system's text drawing puts them on. A stroke follows the
    // outline as designed, so stroked text keeps it.
    let on_pixels = !ctx.designed_letters && has_letters_on_pixels(n, t);
    // The system draws them itself where it can.
    let turned = ctx.system_edges && t.outlined == figcraft_doc::TextOutlined::Turned && layout.decorations.is_empty() && as_letters(n, t);
    let inked = turned || on_pixels && ctx.system_edges && figcraft_text::system_ink();
    let mut glyphs: HashMap<usize, Vec<&figcraft_text::Glyph>> = HashMap::new();
    for g in &layout.glyphs {
        match g.color(gs) {
            Some(figcraft_text::ColorInk::Bitmap(bitmap, place)) => {
                let held = on_pixels.then(|| g.pixel_picture(gxf)).flatten();
                ink.push((g.style, held.map_or(Ink::Bitmap(bitmap, place), |(held, place)| Ink::Held(held, place))));
            }
            Some(figcraft_text::ColorInk::Layers(layers)) => {
                for layer in layers.iter() {
                    ink.push((g.style, Ink::Layer(g.layer_path(layer.gid), layer.rgba)));
                }
            }
            None => {
                if inked {
                    glyphs.entry(g.style).or_default().push(g);
                }
                let path = on_pixels.then(|| g.pixel_path(gxf)).flatten().unwrap_or_else(|| g.path());
                if on_pixels && ctx.system_edges {
                    letters.entry(g.style).or_default().extend(ts_path(&path));
                }
                by_style.entry(g.style).or_default().extend(path.elements().iter().copied());
            }
        }
    }
    for d in &layout.decorations {
        let path = d.path();
        if on_pixels && ctx.system_edges {
            letters.entry(d.style).or_default().extend(ts_path(&path));
        }
        by_style.entry(d.style).or_default().extend(path.elements().iter().copied());
    }
    // A run can have ink and no outline at all (bitmap-only fonts).
    let mut keys: Vec<usize> = by_style.keys().copied().chain(ink.iter().map(|(style, _)| *style)).collect();
    keys.sort_unstable();
    keys.dedup();
    // Every run's fills (its ink included), then what paints over the fills, then the
    // strokes on top.
    for k in &keys {
        let fills = layout.styles.get(*k).and_then(|s| s.fills.as_ref()).unwrap_or(&n.fills);
        let fills = if ctx.system_drawing { from_opaque(fills) } else { fills };
        if let Some(path) = by_style.get(k) {
            match (letters.get(k), ts_path(path)) {
                (Some(letters), Some(tp)) => {
                    let own = letters.len() - layout.decorations.iter().filter(|d| d.style == *k).count().min(letters.len());
                    let drawn = glyphs.get(k).is_some_and(|g| draw_by_the_system(ctx, pix, fills, g, &tp, (gxf, false)));
                    let letters = letters.get(if drawn { own } else { 0 }..).unwrap_or_default();
                    if !letters.is_empty() {
                        let area = PaintArea { letters, ..PaintArea::new(&tp, FillRule::Winding) };
                        fill_with(pix, area, fills, w, h, gxf, ctx, isolates_paints(n));
                    }
                }
                (None, Some(tp)) if turned && glyphs.get(k).is_some_and(|g| draw_by_the_system(ctx, pix, fills, g, &tp, (gxf, true))) => {}
                _ => fill_outline(ctx, pix, n, fills, path, FillRule::Winding, gxf),
            }
        }
        for (_, item) in ink.iter().filter(|(style, _)| style == k) {
            match item {
                Ink::Bitmap(bitmap, place) => ctx.step(pix, |pix| blit(pix, bitmap, ts_transform(gxf * *place))),
                Ink::Held(bitmap, place) => ctx.step(pix, |pix| blit_held(pix, bitmap, *place)),
                Ink::Layer(path, rgba) => {
                    if let Some(tp) = ts_path(path) {
                        let mut paint = tiny_skia::Paint::default();
                        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
                        paint.anti_alias = true;
                        ctx.step(pix, |pix| pix.fill_path(&tp, &paint, FillRule::Winding, ts_transform(gxf), None));
                    }
                }
            }
        }
    }
    surface.draw_inner(pix);
    if n.has_visible_stroke() {
        // Glyph outlines are closed: inside and outside strokes clip to them (#615).
        for path in keys.iter().filter_map(|k| by_style.get(k)) {
            let s = stroke_area(n, path, true);
            if let Some(ts) = ts_path(&s) {
                fill_with(pix, PaintArea::new(&ts, stroke_rule(n, true)), &n.strokes, w, h, gxf, ctx, isolates_paints(n));
            }
        }
    }
    let _ = t;
}

/// Fills with the rest of the node's `surface`, children (clipped), strokes and text of a node,
/// without opacity and its other effects.
fn draw_content(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize, surface: Surface) {
    let doc = ctx.doc;
    let (w, h) = (n.width, n.height);
    match &n.kind {
        NodeKind::Page { .. } | NodeKind::Group => {
            ctx.step(pix, |pix| surface.draw_back(pix));
            draw_children(ctx, pix, n, xf, depth);
        }
        NodeKind::Text(_) if ctx.lod && lod::greeked(n, ctx.scale) => {
            surface.draw_back(pix);
            lod::greek_text(pix, n, xf, text_box_bounds(n));
            surface.draw_inner(pix);
        }
        NodeKind::Text(t) => match text_past_its_box(ctx, n, t) {
            Past::No => draw_text(ctx, pix, (n, t), xf, surface),
            Past::Cut => {
                draw_cut_to(ctx, pix, (n, on_pixels_round(text_shows(n, t), xf)), xf, None, |ctx, pix, xf| draw_text(ctx, pix, (n, t), xf, surface))
            }
            Past::Gone => {}
        },
        _ => {
            let closed = figcraft_doc::geometry::is_closed(n) || matches!(n.kind, NodeKind::BooleanOp { .. });
            let splatted = ctx.lod && closed && lod::splat_fills(ctx, pix, n, xf);
            let clips = n.clip && n.kind.is_frame_like() && !n.children.is_empty();
            let styled_network = region_painted(n);
            // The outline fills, clips children to rounded corners and strokes booleans.
            let outline =
                if styled_network.is_some() || (splatted && !(clips && n.corners.uniform() != Some(0.0))) { None } else { node_outline(doc, n) };
            let strokes_under = n.strokes_under_children();
            let border = if styled_network.is_some() || splatted { None } else { system_border(ctx, n, closed) };
            // What a frame clips ends at the same edge as its fills. The system's graphics cut them
            // together: a photo filling a rounded frame lets none of its fill through at the corners.
            let together = !(ctx.system_drawing && clips) || rests_on_a_fill(doc, n);
            let with_contents = ctx.system_drawing
                && clips
                && !n.children.is_empty()
                && !n.hides_contents()
                // What adds up over a fill that blends is cut before that. (Inner shadows go over what the frame holds.)
                && (surface.inner.is_some()
                    || !n.fills.iter().any(|f| f.visible && f.opacity > 0.0 && !matches!(f.blend, BlendMode::Normal | BlendMode::PassThrough))
                    || !n.children.iter().filter_map(|c| doc.node(*c)).any(|c| adds_up(doc, c, 0)))
                && (!(strokes_under && n.has_visible_stroke()) || border == Some(Border::Together))
                && n.fills.iter().any(|f| f.visible)
                && (together || sees_backdrop(doc, n))
                // A clip round it cuts both as well: together then, also where the frame takes in all of that.
                && (ctx.cut.is_some() || !clip_covers(n, xf, (pix.width(), pix.height()), ctx.system_edges));
            let bordered = std::cell::Cell::new(false);
            let contents = |p: &mut Pixmap, at: Affine, below: &Pixmap, place: (i32, i32), clip: &Mask| {
                // The system's graphics cut the frame once its contents are in it: what these see goes on past it.
                let under = Under { clip: (!ctx.system_drawing).then_some(clip), replaces: true, ..Under::new(below, place, ctx.under) };
                if with_contents {
                    draw_children(&Ctx { under: Some(&under), cut: None, ..*ctx }, p, n, at, depth);
                }
                if border == Some(Border::Together)
                    && let Some((path, rule)) = &outline
                {
                    bordered.set(draw_system_border(&Ctx { under: Some(&under), cut: None, ..*ctx }, p, n, (path, *rule), Border::Together, at));
                }
            };
            // The system's graphics cut each fill and inner shadow on its own; as one surface, several fills too, where a
            // plain fill shows and nothing under it blends by a mode of its own.
            let each = ctx.system_drawing && !is_one_surface(n) && !shadow::unfilled(n);
            let fills_alone = |pix: &mut Pixmap| {
                let Some((path, rule)) = &outline else { return };
                let alone = Surface { back: surface.back, on: surface.on, ..Surface::default() };
                if !(alone.shares_edge() && cut_surface(ctx, pix, n, alone, path, *rule, xf)) {
                    alone.draw_back(pix);
                    fill_outline(ctx, pix, n, &n.fills, path, *rule, xf);
                }
            };
            let by_layer = |p: &mut Pixmap, at: Affine, whole: &Pixmap, (below, place): (&Pixmap, (i32, i32)), clip: &Mask| {
                let mut cut = clip.clone();
                let mut inside = clip.clone();
                inside.data_mut().iter_mut().filter(|v| **v < 255).for_each(|v| *v = 0);
                let all = Under { replaces: true, ..Under::new(below, place, ctx.under) };
                let under = Under { clip: Some(&inside), replaces: true, ..Under::new(whole, (0, 0), Some(&all)) };
                let edge = crate::steps::Cut::take(&mut cut, (0, 0), Some(&under), ctx.cut);
                draw_children(&Ctx { under: Some(&under), cut: Some(&edge), ..*ctx }, p, n, at, depth);
            };
            let own_blends =
                || n.fills.iter().any(|f| f.visible && f.opacity > 0.0 && !matches!(f.blend, BlendMode::Normal | BlendMode::PassThrough));
            let adding = with_contents
                && border != Some(Border::Together)
                && own_blends()
                && n.children.iter().filter_map(|c| doc.node(*c)).any(|c| adds_up(doc, c, 0));
            let surface = Surface {
                by_layer: adding.then_some(&by_layer),
                contents: (with_contents || border == Some(Border::Together)).then_some(&contents),
                apart: each,
                own: ctx.system_edges && n.kind.is_frame_like() && is_one_surface(n) && !has_blended_fill(n),
                each: (with_contents && !together).then_some(&fills_alone),
                ..surface
            };
            if border == Some(Border::Under)
                && let Some((path, rule)) = &outline
            {
                bordered.set(draw_system_border(ctx, pix, n, (path, *rule), Border::Under, xf));
            }
            // One outline cuts the whole surface at once, unless the shadows are cast from what it cuts:
            // what the frame clips is then cut with what that comes to.
            let from_pixels = surface.inner.is_some() && shadow::inner_from_pixels(doc, n);
            // With what the frame clips the fills are one surface still.
            let apart = each && surface.contents.is_none() && surface.back.is_none();
            // The system's graphics cut a frame's stacked fills together as well, a shape's one by one.
            let stacked = || n.fills.iter().filter(|f| f.visible && f.opacity > 0.0).count() > 1;
            let cut = (surface.shares_edge() || ctx.system_drawing && n.kind.is_frame_like() && stacked())
                && !apart
                && !splatted
                && closed
                && styled_network.is_none()
                && !from_pixels
                && outline.as_ref().is_some_and(|(path, rule)| cut_surface(ctx, pix, n, surface, path, *rule, xf));
            if !cut {
                ctx.step(pix, |pix| surface.draw_back(pix));
            }
            if !cut && !splatted && closed {
                if let Some(network) = styled_network {
                    fill_vector_regions(ctx, pix, n, network, xf);
                } else if let Some((path, rule)) = &outline {
                    let snapped = snapped_box(ctx, n, xf).map(|s| figcraft_geom::transform_rect_bbox(xf.inverse(), s).to_path(0.1));
                    let fills = if ctx.system_drawing && !n.kind.is_frame_like() { from_opaque(&n.fills) } else { &n.fills };
                    fill_outline(ctx, pix, n, fills, snapped.as_ref().unwrap_or(path), *rule, xf);
                }
            }
            if !cut {
                surface.draw_inner(pix);
            }
            // Shadows cast from pixels make the frame a layer of its own, which holds only them yet.
            let with_contents = with_contents
                && (cut
                    || from_pixels
                        && closed
                        && !splatted
                        && outline.as_ref().is_some_and(|(path, rule)| {
                            let under = if border.is_some() { None } else { fill_to_stroke_middle(n, path, *rule) };
                            let (path, rule) = under.as_ref().map_or((path, *rule), |(p, r)| (&**p, *r));
                            let mut done = false;
                            ctx.step(pix, |pix| done = surface.draw_contents_over(pix, (path, rule), xf, ctx.system_edges));
                            done
                        }));
            let stroke = |pix: &mut Pixmap| {
                if !n.has_visible_stroke() || bordered.get() {
                    return;
                }
                let geom = match &n.kind {
                    NodeKind::BooleanOp { .. } => outline.as_ref().map(|(p, _)| p.clone()),
                    _ => figcraft_doc::geometry::stroke_geometry(n),
                };
                if let Some(g) = geom {
                    let rule = outline.as_ref().map_or(FillRule::Winding, |(_, r)| *r);
                    if border == Some(Border::Over) && draw_system_border(ctx, pix, n, (&g, rule), Border::Over, xf) {
                        return;
                    }
                    if draw_system_dashes(ctx, pix, n, (&g, rule), xf) {
                        return;
                    }
                    let area = system_dashes(ctx, n, &g).unwrap_or_else(|| stroke_area(n, &g, closed));
                    if let Some(tp) = ts_path(&area) {
                        if draw_system_line(ctx, pix, n, &g, (&tp, stroke_rule(n, closed)), xf) {
                            return;
                        }
                        fill_with(pix, PaintArea::of(&tp, &area, stroke_rule(n, closed)), &n.strokes, w, h, xf, ctx, isolates_paints(n));
                    }
                }
            };
            if strokes_under {
                stroke(pix);
            }
            if !with_contents && !matches!(n.kind, NodeKind::BooleanOp { .. }) && !n.children.is_empty() && !n.hides_contents() {
                if clips {
                    draw_children_clipped(ctx, pix, n, xf, depth, outline.as_ref().map(|(p, _)| p));
                } else {
                    draw_children(ctx, pix, n, xf, depth);
                }
            }
            if !strokes_under && !ctx.until.is_some_and(|u| u.reached()) {
                stroke(pix);
            }
        }
    }
}

/// `n`'s children, once for each copy of a repeated group.
fn draw_children(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize) {
    figcraft_doc::each_repeat(ctx.doc, n, |t| draw_children_once(ctx, pix, n, xf * t, depth));
}

fn draw_children_once(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize) {
    let kids = &n.children;
    // Each child looked up once: in a large document a lookup is a good part of a layer's cost.
    let nodes: Vec<Option<&Node>> = kids.iter().map(|c| ctx.bounds.node(ctx.doc, *c)).collect();
    let top_first = n.layout.as_ref().is_some_and(|l| l.reverse_z);
    // The layer another run is a mask lying on, as the mask looks.
    let look = |at: usize| {
        let (n, m) = (nodes.get(at).copied().flatten()?, nodes.get(at + 1).copied().flatten()?);
        (!top_first && is_drawn_mask(ctx, n, m)).then_some(n)
    };
    // A layer left for the mask above it to draw.
    let mut left = None;
    // The border drawn with what the mask under it clips.
    let mut rim = None;
    for run in Document::paint_runs_of(&nodes, top_first) {
        let (Some(&c), Some(Some(cn))) = (kids.get(run.start), nodes.get(run.start)) else { continue };
        if rim.take() == Some(run.start) {
            continue;
        }
        if !top_first
            && let Some(Some(border)) = nodes.get(run.start + 1)
            && !nodes.get(run.start + 2).copied().flatten().is_some_and(|next| is_rim(border, border.transform, next))
            && draw_rimmed(ctx, pix, (cn, border), xf, depth)
        {
            rim = Some(run.start + 1);
            continue;
        }
        if cn.is_mask && cn.visible {
            // Inside a mask's own pixels, a shown alpha or luminance mask draws once and masks
            // through those same pixels: drawn twice, nested ones would double at every level.
            let once = cn.show_mask && ctx.masking && cn.mask_type != figcraft_doc::MaskType::Vector;
            if cn.show_mask && !once {
                draw_layer(ctx, pix, cn, xf, depth + 1);
            }
            // Everything above the mask (until the next mask) is clipped by its alpha.
            draw_masked(ctx, pix, (c, kids.get(run.start + 1..run.end).unwrap_or(&[])), left.take(), xf, depth, once);
        } else {
            left = look(run.start);
            if left.is_none() {
                draw_layer(ctx, pix, cn, xf, depth + 1);
            }
        }
    }
}

/// Whether `border` is no more than the border of the box or shape `m` is, whatever else that is, which lies at `at` beside it.
fn is_rim(m: &Node, at: Affine, border: &Node) -> bool {
    let apart = border.transform.as_coeffs().iter().zip(at.as_coeffs()).any(|(a, b)| (a - b).abs() > 1e-6);
    !apart
        && (border.width, border.height) == (m.width, m.height)
        && border.corners == m.corners
        && border.kind == m.kind
        && border.visible
        && !border.is_mask
        && border.children.is_empty()
        && border.has_visible_stroke()
        && !border.fills.iter().any(|f| f.visible)
        && !border.effects.iter().any(|e| e.visible)
}

/// Draw group `g` of a mask and what it clips, and `border`, the mask's, over it, where the system's graphics cut both at once:
/// in a pixel at the edge the border takes its share, what the mask clips the share of what lies inside of the border, and
/// the page keeps the rest. False, with nothing drawn, for anything else.
#[inline(never)]
fn draw_rimmed(ctx: &Ctx, pix: &mut Pixmap, (g, border): (&Node, &Node), xf: Affine, depth: usize) -> bool {
    let plain = |p: &Paint| p.opacity >= 1.0 && p.blend == BlendMode::Normal && matches!(&p.kind, PaintKind::Solid { color } if color.a >= 1.0);
    let bare = |n: &Node| n.opacity >= 1.0 && matches!(n.blend, BlendMode::Normal | BlendMode::PassThrough) && !n.effects.iter().any(|e| e.visible);
    if !(ctx.system_edges && !ctx.casting && !ctx.masking && !ctx.outline_mode && ctx.until.is_none())
        || !(matches!(g.kind, NodeKind::Group) && g.visible && bare(g))
        || !(bare(border) && border.strokes.iter().filter(|p| p.visible).all(plain))
        || [g.id, border.id].iter().any(|id| ctx.skip.contains(id) || ctx.outlined.contains(id))
    {
        return false;
    }
    let mut masks = g.children.iter().filter_map(|c| ctx.doc.node(*c)).filter(|c| c.is_mask && c.visible);
    let Some(m) = masks.next().filter(|m| {
        !m.show_mask && m.mask_type == figcraft_doc::MaskType::Vector && m.children.is_empty() && is_rim(m, g.transform * m.transform, border)
    }) else {
        return false;
    };
    // Only over a fill of the mask's own, and a border at one side of its edge.
    let filled = |c: &NodeId| ctx.doc.node(*c).is_some_and(|c| !c.is_mask && is_drawn_mask(ctx, c, m));
    if masks.next().is_some() || border.stroke.align == figcraft_doc::StrokeAlign::Center || !g.children.first().is_some_and(filled) {
        return false;
    }
    let Some(area) = masked_area(ctx, pix, g.id, &[border.id], xf) else { return false };
    let Some(_held) = crate::layer_budget::Held::take(area.width(), area.height(), 2) else { return false };
    let Some(before) = pix.clone_rect(area) else { return false };
    let mut lined = before.clone();
    {
        let at = (area.x(), area.y());
        let under = Under { replaces: true, ..Under::new(pix, at, ctx.under) };
        let back = Affine::translate((-f64::from(at.0), -f64::from(at.1)));
        draw_layer(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut lined, border, back * xf, depth + 1);
    }
    draw_layer(&Ctx { rim: Some((m.id, border)), ..*ctx }, pix, g, xf, depth + 1);
    // What the border makes of the page is what it makes of this.
    crate::fx::overlap_rows(pix, (area.x(), area.y()), &lined, |to, lined, row, first| {
        let from = (row as usize * area.width() as usize + first as usize) * 4;
        let before = before.data().get(from..from + lined.len()).unwrap_or_default();
        for ((to, lined), before) in to.as_chunks_mut::<4>().0.iter_mut().zip(lined.as_chunks::<4>().0).zip(before.as_chunks::<4>().0) {
            if lined != before {
                let sum = |c: usize| (i16::from(to[c]) + i16::from(lined[c]) - i16::from(before[c])).clamp(0, 255) as u8;
                let alpha = sum(3);
                *to = [sum(0).min(alpha), sum(1).min(alpha), sum(2).min(alpha), alpha];
            }
        }
    });
    true
}

#[cfg(test)]
thread_local! {
    /// Tests: mask groups draw over the whole pixmap, as they did before [`masked_area`].
    pub(crate) static WHOLE_MASK_AREA: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The pixels of `pix` a mask group (mask `mask_id`, then `content`, drawn at `xf`) can paint,
/// rounded out to whole pixels: where the mask or the content reach, effects included (#1061).
fn masked_area(ctx: &Ctx, pix: &Pixmap, mask_id: NodeId, content: &[NodeId], xf: Affine) -> Option<IntRect> {
    let size = (pix.width(), pix.height());
    let whole = Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1));
    #[cfg(test)]
    if WHOLE_MASK_AREA.with(std::cell::Cell::get) {
        return int_rect(whole, size);
    }
    let reach = |id: &NodeId| {
        let n = ctx.bounds.node(ctx.doc, *id)?;
        let (local, levels) = bounds_within(ctx.doc, n, to_page(ctx, xf * n.transform), 0, ctx.lod.then_some(ctx.scale), Some(ctx.bounds));
        // Bounds the nesting cap cut short could miss a layer: anywhere then.
        if levels.is_none() {
            return Some(whole);
        }
        // A pixel more for antialiasing.
        let m = (effect_margin(n) * ctx.scale).min(MAX_EFFECT_MARGIN_PX) + 1.0;
        Some(device_rect(xf * n.transform, local).inflate(m, m))
    };
    let area = std::iter::once(&mask_id).chain(content).filter_map(reach).reduce(|a, b| a.union(b))?;
    int_rect(area, size)
}

/// Mask `m` drawn as if it weren't a mask into a `w` × `h` pixmap at `xf` (a vector mask: its
/// outline, fully opaque).
fn mask_pixels(ctx: &Ctx, m: &Node, (w, h): (u32, u32), image: Image, xf: Affine, depth: usize) -> Option<Pixmap> {
    // A mask's content is drawn here, not through `draw_layer`, so a chain of masks inside
    // masks needs the nesting limit checked here too, or it runs down the stack.
    if depth > crate::MAX_EXPORT_DEPTH {
        return None;
    }
    let mut mask_px = Pixmap::new(w, h)?;
    // It masks by what it looks like, selected or not: an outline drawn for the selection isn't part of that.
    let ctx = &Ctx { masking: true, outlined: &[], ..*ctx };
    let mut m2 = m.clone();
    m2.is_mask = false;
    let mxf = xf * m2.transform;
    if m.mask_type == figcraft_doc::MaskType::Vector {
        if let Some((outline, rule)) = subtree_outline(ctx.doc, &m2, depth + 1)
            && let Some(path) = ts_path(&outline)
        {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(255, 255, 255, 255);
            paint.anti_alias = true;
            crate::fine_edges::fill(&mut mask_px, Exact::new(&path, &outline, mxf).on(image), &paint, rule, ts_transform(mxf), ctx.system_edges);
        }
    } else if m2.effects.iter().any(Effect::shows) {
        // What the layer looks like masks, its blur and shadows too, however it would blend with what lies under it.
        m2.blend = BlendMode::Normal;
        // It masks while an editor draws it as well.
        let skip: Vec<_> = ctx.skip.iter().copied().filter(|id| *id != m.id).collect();
        draw_layer(&Ctx { under: None, skip: &skip, ..*ctx }, &mut mask_px, &m2, xf, depth + 1);
    } else if needs_layer(&m2) {
        let paint = PixmapPaint { opacity: m2.opacity, ..Default::default() };
        let _held = crate::layer_budget::Held::take(w, h, 1)?;
        if let Some(mut tmp) = Pixmap::new(w, h) {
            draw_content(ctx, &mut tmp, &m2, mxf, depth + 1, Surface::default());
            mask_px.draw_pixmap(0, 0, tmp.as_ref(), &paint, Transform::identity(), None);
        }
    } else {
        draw_content(ctx, &mut mask_px, &m2, mxf, depth + 1, Surface::default());
    }
    Some(mask_px)
}

/// Whether `n` is what mask `m`, the layer right above it, looks like: a fill whose edge is also the one that
/// cuts what `m` masks. The system's graphics then cut both at once ([`draw_masked`]).
fn is_drawn_mask(ctx: &Ctx, n: &Node, m: &Node) -> bool {
    let filled = |n: &Node| n.fills.iter().any(|f| f.visible && f.opacity > 0.0) && !n.has_visible_stroke() && one_paint(n);
    let masks = m.is_mask && m.visible && !m.show_mask && m.mask_type == figcraft_doc::MaskType::Vector;
    ctx.system_edges
        && !ctx.casting
        && !ctx.masking
        && masks
        && n.visible
        && !n.is_mask
        && !ctx.skip.contains(&n.id)
        && filled(n)
        // What a mask holds past its box masks too.
        && m.children.is_empty()
        && region_painted(n).is_none()
        && (n.transform, n.width, n.height) == (m.transform, m.width, m.height)
        && n.corners == m.corners
        && n.kind == m.kind
}

/// With `shown`, the mask also draws under `content`, from the pixels it masks with; `filled` shows there as the
/// mask itself would ([`is_drawn_mask`]).
fn draw_masked(ctx: &Ctx, pix: &mut Pixmap, (mask_id, content): (NodeId, &[NodeId]), filled: Option<&Node>, xf: Affine, depth: usize, shown: bool) {
    // Only over the pixels the group can paint, not the whole pixmap.
    let Some(area) = masked_area(ctx, pix, mask_id, content, xf) else { return };
    let (ax, ay, w, h) = (area.x(), area.y(), area.width(), area.height());
    // The mask's pixels. A layer of its own to draw it in is counted where that is made, and is gone again before the rest.
    let Some(_mask) = crate::layer_budget::Held::take(w, h, 1) else { return };
    let axf = Affine::translate((-f64::from(ax), -f64::from(ay))) * xf;
    let m = ctx.doc.node(mask_id);
    let mask_px = match m {
        Some(m) if shown => Pixmap::new(w, h).map(|mut px| {
            let under = Under::new(pix, (ax, ay), ctx.under);
            draw_layer(&Ctx { under: Some(&under), ..*ctx }, &mut px, m, axf, depth + 1);
            px
        }),
        Some(m) => mask_pixels(&Ctx { cut: None, ..*ctx }, m, (w, h), Image::of(pix, ctx.under).at_pixel((ax, ay)), axf, depth),
        None => Pixmap::new(w, h),
    };
    let Some(mask_px) = mask_px else { return };
    // Its coverage, the content, and the pixels that goes onto.
    let Some(_held) = crate::layer_budget::Held::take(w, h, 3) else { return };
    if ctx.system_edges && !ctx.casting && m.is_some_and(|m| m.mask_type == figcraft_doc::MaskType::Vector && !m.show_mask) {
        // The system's graphics clip by an outline, each layer drawn inside on its own: one paint by what is left
        // of its cover, anything more (a group, a layer with shadows) as it comes out whole.
        let mut whole = Mask::from_pixmap(mask_px.as_ref(), MaskType::Alpha);
        if let Some((_, border)) = ctx.rim.filter(|(id, _)| *id == mask_id)
            && border.stroke.align == figcraft_doc::StrokeAlign::Inside
            && let Some(mut alone) = Pixmap::new(w, h)
        {
            // It lies beside the group, the mask in it.
            let mut border = Box::new(border.clone());
            if let Some(m) = m {
                border.transform = m.transform;
            }
            draw_layer(&Ctx { under: None, cut: None, rim: None, ..*ctx }, &mut alone, &border, axf, depth + 1);
            whole.data_mut().iter_mut().zip(alone.data().as_chunks::<4>().0).for_each(|(c, px)| *c = c.saturating_sub(px[3]));
        }
        let whole = whole;
        if let Some(m) = filled {
            let Some(mut layer) = Pixmap::new(w, h) else { return };
            let mxf = axf * m.transform;
            let all = figcraft_geom::transform_rect_bbox(mxf.inverse(), Rect::new(-1.0, -1.0, f64::from(w) + 1.0, f64::from(h) + 1.0));
            if let (Some(all), Some(own)) = (ts_path(&all.to_path(0.1)), ts_path(&m.local_rect().to_path(0.1))) {
                let on = PaintArea { path: &all, rule: FillRule::Winding, within: own.bounds(), own: None, letters: &[] };
                let fade = faded_ink(m);
                fill_with(&mut layer, on, &fade.as_deref().unwrap_or(m).fills, m.width, m.height, mxf, &Ctx { cut: None, ..*ctx }, false);
            }
            {
                let under = Under { clip: Some(&whole), ..Under::new(pix, (ax, ay), ctx.under) };
                for c in content {
                    draw_node(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut layer, *c, axf, depth + 1);
                }
            }
            crate::levels::cut(&mut layer, &whole);
            ctx.lay(pix, (ax, ay), &layer, 1.0, BlendMode::Normal);
            return;
        }
        let mut inside = whole.clone();
        let cut = crate::steps::Cut::take(&mut inside, (ax, ay), ctx.under, ctx.cut);
        for c in content.iter().filter_map(|c| ctx.doc.node(*c)) {
            if one_paint(c) {
                let Some(mut layer) = pix.clone_rect(area) else { return };
                let under = Under { clip: Some(&inside), replaces: true, ..Under::new(pix, (ax, ay), ctx.under) };
                draw_layer(&Ctx { under: Some(&under), cut: Some(&cut), ..*ctx }, &mut layer, c, axf, depth + 1);
                backdrop::replace(pix, (ax, ay), &layer, Some((&inside, (0, 0))));
                continue;
            }
            // One that blends with what lies under it is drawn onto that, which it takes the place of through the mask.
            if blends_below(ctx.doc, c) {
                let Some(mut layer) = pix.clone_rect(area) else { return };
                let under = Under { clip: Some(&whole), replaces: true, ..Under::new(pix, (ax, ay), ctx.under) };
                draw_layer(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut layer, c, axf, depth + 1);
                backdrop::replace(pix, (ax, ay), &layer, Some((&whole, (0, 0))));
                continue;
            }
            let Some(mut layer) = Pixmap::new(w, h) else { return };
            let under = Under { clip: Some(&whole), ..Under::new(pix, (ax, ay), ctx.under) };
            draw_layer(&Ctx { under: Some(&under), cut: None, ..*ctx }, &mut layer, c, axf, depth + 1);
            crate::levels::cut(&mut layer, &whole);
            ctx.lay(pix, (ax, ay), &layer, 1.0, BlendMode::Normal);
        }
        return;
    }
    let Some(mut layer) = Pixmap::new(w, h) else { return };
    let kind = if m.is_some_and(|m| m.mask_type == figcraft_doc::MaskType::Luminance) { MaskType::Luminance } else { MaskType::Alpha };
    let mask = Mask::from_pixmap(mask_px.as_ref(), kind);
    {
        let under = Under { clip: Some(&mask), ..Under::new(pix, (ax, ay), ctx.under) };
        let sub = Ctx { under: Some(&under), ..*ctx };
        for c in content {
            draw_node(&sub, &mut layer, *c, axf, depth + 1);
        }
    }
    // The system's graphics cut the group as one, then put it down, each in whole levels.
    if ctx.system_edges && !shown {
        crate::levels::cut(&mut layer, &mask);
        crate::levels::onto(pix, (ax, ay), &layer, 1.0, tiny_skia::BlendMode::SourceOver);
        return;
    }
    // A mask applies to a pixmap of its own size: through it onto a copy of the area, put back.
    let Some(mut onto) = pix.clone_rect(area) else { return };
    if shown {
        onto.draw_pixmap(0, 0, mask_px.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    onto.draw_pixmap(0, 0, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), Some(&mask));
    backdrop::replace(pix, (ax, ay), &onto, None);
}

/// `n`'s children, cut to its box, or to `clip` where its outline is another.
fn draw_children_clipped(ctx: &Ctx, pix: &mut Pixmap, n: &Node, xf: Affine, depth: usize, clip: Option<&BezPath>) {
    draw_cut_to(ctx, pix, (n, n.local_rect()), xf, clip, |ctx, pix, xf| draw_children(ctx, pix, n, xf, depth));
}

/// What `draw` draws on the pixmap and with the transform it is given, cut to the box `own` of `n`, or to `clip` where its
/// outline is another.
fn draw_cut_to(
    ctx: &Ctx,
    pix: &mut Pixmap,
    (n, own): (&Node, Rect),
    xf: Affine,
    clip: Option<&BezPath>,
    draw: impl FnOnce(&Ctx, &mut Pixmap, Affine),
) {
    let (pw, ph) = (pix.width(), pix.height());
    let dev = device_rect(xf, own);
    let Some(ir) = int_rect(dev, (pw, ph)) else { return };
    // A clip that takes in the whole pixmap cuts nothing off here (a frame larger than the view,
    // or than the band or patch of it being drawn): the children draw as they are. So they do in one left open.
    if ctx.until.is_some_and(|u| !u.cuts(n.id)) || own == n.local_rect() && clip_covers(n, xf, (pw, ph), ctx.system_edges) {
        draw(ctx, pix, xf);
        return;
    }
    draw_through_a_clip(ctx, pix, (n, own), xf, clip, (dev, ir), draw);
}

/// The rest of [`draw_cut_to`] for a clip that cuts something off: of the pixels `ir` that its box takes in, which lies at `dev`.
/// (On its own for the stack, as [`draw_in_a_layer`].)
fn draw_through_a_clip(
    ctx: &Ctx,
    pix: &mut Pixmap,
    (n, own): (&Node, Rect),
    xf: Affine,
    clip: Option<&BezPath>,
    (dev, ir): (Rect, IntRect),
    draw: impl FnOnce(&Ctx, &mut Pixmap, Affine),
) {
    let (pw, ph) = (pix.width(), pix.height());
    let Some(_held) = crate::layer_budget::Held::take(ir.width(), ir.height(), 1) else { return };
    let (lx, ly) = (ir.x(), ir.y());
    // The layer starts as what lies under it and goes back in its place through the clip:
    // clipping cuts the children off without isolating them, so their blend modes reach the
    // layers behind the frame.
    let Some(mut layer) = pix.clone_rect(ir) else { return };
    let lxf = Affine::translate((-f64::from(lx), -f64::from(ly))) * xf;
    let square_aligned = n.corners.uniform() == Some(0.0) && is_axis_aligned(xf);
    let rect_clip = square_aligned && on_whole_pixels(dev, (pw, ph));
    // The clip (a rectangular one on whole pixels is the layer's own box) is known before the
    // children draw, so their backdrops are clipped the way the layer will be. An axis-aligned
    // square frame with fractional edges gets an anti-aliased mask of its box so its edge pixels
    // are only partly covered.
    let mask = if rect_clip {
        None
    } else {
        let own_box = (square_aligned && clip.is_none()).then(|| own.to_path(0.1));
        clip.or(own_box.as_ref()).and_then(|p| Some((p, ts_path(p)?))).and_then(|(own, cp)| {
            let mut m = Mask::new(ir.width(), ir.height())?;
            crate::fine_edges::clip(
                &mut m,
                Exact::new(&cp, own, lxf).on(Image::of(pix, ctx.under).at_pixel((lx, ly))),
                FillRule::Winding,
                ts_transform(lxf),
                ctx.system_edges,
            );
            Some(m)
        })
    };
    if !rect_clip && mask.is_none() {
        return;
    }
    // The system's graphics cut each step drawn inside by the clip's edge on its own.
    let mut mask = mask;
    // The box of an instance of a symbol that is a frame (its corners are those of one) cuts what is in it twice: for the
    // symbol and for the instance.
    if ctx.system_edges
        && square_aligned
        && n.corners.smooth_by_side
        && matches!(n.kind, NodeKind::Instance { .. })
        && let Some(m) = &mut mask
    {
        m.data_mut().iter_mut().for_each(|v| *v = (u32::from(*v) * u32::from(*v) / 255) as u8);
    }
    let cut = mask.as_mut().filter(|_| ctx.system_edges && !ctx.casting).map(|m| crate::steps::Cut::take(m, (lx, ly), ctx.under, ctx.cut));
    {
        let under = Under { clip: mask.as_ref(), replaces: true, ..Under::new(pix, (lx, ly), ctx.under) };
        draw(&Ctx { under: Some(&under), cut: cut.as_ref().or(ctx.cut), ..*ctx }, &mut layer, lxf);
    }
    backdrop::replace(pix, (lx, ly), &layer, mask.as_ref().map(|m| (m, (0, 0))));
}

/// Colour ink of a text run, in the order the run paints it. Strokes follow the outlines only: a
/// bitmap-strike glyph has no outline to stroke.
enum Ink {
    /// An embedded bitmap and the transform from its pixels into layout coordinates.
    Bitmap(Arc<figcraft_text::ColorBitmap>, Affine),
    /// An embedded bitmap as its font holds it and the transform from its pixels to the device's.
    Held(Arc<figcraft_text::ColorBitmap>, Affine),
    /// One COLR layer: its outline in layout coordinates and the colour to fill it with.
    Layer(BezPath, [u8; 4]),
}

/// Draw a colour bitmap (premultiplied RGBA) under a transform, sampled smoothly when the
/// transform scales it.
fn blit(pix: &mut Pixmap, bitmap: &figcraft_text::ColorBitmap, transform: Transform) {
    let Some(image) = tiny_skia::PixmapRef::from_bytes(&bitmap.rgba, bitmap.width, bitmap.height) else { return };
    let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
    pix.draw_pixmap(0, 0, image, &paint, transform, None);
}

/// [`blit`] of a picture as its font holds it, scaled to its device place by `place` as the system
/// scales images ([`crate::resample::system`]).
fn blit_held(pix: &mut Pixmap, bitmap: &figcraft_text::ColorBitmap, place: Affine) {
    let shown = || {
        let image = tiny_skia::PixmapRef::from_bytes(&bitmap.rgba, bitmap.width, bitmap.height)?.to_owned();
        let r = place.transform_rect_bbox(Rect::new(0.0, 0.0, f64::from(bitmap.width), f64::from(bitmap.height)));
        let r = r.intersect(Rect::new(0.0, 0.0, f64::from(pix.width()), f64::from(pix.height())));
        if r.width() <= 0.0 || r.height() <= 0.0 {
            return None;
        }
        let area = tiny_skia::IntRect::from_ltrb(r.x0.floor() as i32, r.y0.floor() as i32, r.x1.ceil() as i32, r.y1.ceil() as i32)?;
        let out = crate::resample::system(&image, ts_transform(place), area, area.to_rect(), crate::resample::Edge::Shared)?;
        Some((area, out))
    };
    match shown() {
        Some((area, out)) => pix.draw_pixmap(area.x(), area.y(), out.as_ref(), &PixmapPaint::default(), Transform::identity(), None),
        None => blit(pix, bitmap, ts_transform(place)),
    }
}

fn is_axis_aligned(xf: Affine) -> bool {
    let c = xf.as_coeffs();
    c[1].abs() < 1e-9 && c[2].abs() < 1e-9 && fract_ok(c[4]) && fract_ok(c[5])
}

fn fract_ok(_v: f64) -> bool {
    true
}

#[cfg(test)]
thread_local! {
    /// Tests: no clip or shadow is skipped for taking in the whole pixmap ([`clip_covers`]).
    pub(crate) static NO_COVER_SHORTCUTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the edges of the device rectangle `r` that cross a `size` pixmap lie on whole pixels,
/// up to the float noise `snap_px` forgives. An edge at or past the pixmap's own cuts no pixel
/// of it in part, wherever it lies.
fn on_whole_pixels(r: Rect, size: (u32, u32)) -> bool {
    let whole = |v: f64| (snap_px(v) - v.round()).abs() < 1e-9;
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    (r.x0 <= 0.0 || whole(r.x0)) && (r.y0 <= 0.0 || whole(r.y0)) && (r.x1 >= w || whole(r.x1)) && (r.y1 >= h || whole(r.y1))
}

/// Whether the box of frame `n` (its rounded corners cut off), drawn at `xf`, takes in every
/// pixel of a `size` pixmap: its clip then cuts nothing there. Errs towards `false`: smoothed,
/// chamfered and concave corners count as cut off square, and so do round ones drawn in straight
/// `pieces`, which lie inside their arc ([`crate::system_curves`]).
pub(crate) fn clip_covers(n: &Node, xf: Affine, size: (u32, u32), pieces: bool) -> bool {
    #[cfg(test)]
    if NO_COVER_SHORTCUTS.with(std::cell::Cell::get) {
        return false;
    }
    let (w, h) = (n.width, n.height);
    let det = xf.determinant();
    if !(det.is_finite() && det.abs() > 1e-12 && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return false;
    }
    // Only a plain round corner is tested as its arc: every other kind cuts off more.
    let smooth = if n.corners.smoothing > 0.0 || !n.corners.smoothing.is_finite() || !n.corners.style.is_round() { 1.0 } else { 0.0 };
    // Top-left, top-right, bottom-right, bottom-left: the corner and its radius, fitted as the
    // shape fits them (a non-finite one counts as large, erring towards cutting off more).
    let r = figcraft_geom::fit_radii(w, h, n.corners.radii.map(|r| if r.is_finite() { r } else { w.max(h) }));
    let corners = [(0.0, 0.0, r[0]), (w, 0.0, r[1]), (w, h, r[2]), (0.0, h, r[3])];
    let inside = |p: figcraft_geom::Point| {
        if !(p.x >= 0.0 && p.y >= 0.0 && p.x <= w && p.y <= h) {
            return false;
        }
        corners.iter().all(|(cx, cy, r)| {
            let (dx, dy) = ((p.x - cx).abs(), (p.y - cy).abs());
            let zone = r * (1.0 + smooth);
            // Outside the corner's square, or (a round corner) within its arc.
            dx >= zone || dy >= zone || (smooth == 0.0 && !pieces && (r - dx).powi(2) + (r - dy).powi(2) <= r * r)
        })
    };
    let inv = xf.inverse();
    let (pw, ph) = (f64::from(size.0), f64::from(size.1));
    [(0.0, 0.0), (pw, 0.0), (pw, ph), (0.0, ph)].into_iter().all(|p| inside(inv * figcraft_geom::Point::new(p.0, p.1)))
}

/// Whether point `p` (local) lies in the box of `n`, its rounded corners cut off. Errs towards
/// `false`: smoothed, chamfered and concave corners count as cut off square.
pub(crate) fn in_box(n: &Node, p: figcraft_geom::Point) -> bool {
    let (w, h) = (n.width, n.height);
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 && p.x >= 0.0 && p.y >= 0.0 && p.x <= w && p.y <= h) {
        return false;
    }
    // Only a plain round corner is tested as its arc: every other kind cuts off more.
    let smooth = if n.corners.smoothing > 0.0 || !n.corners.smoothing.is_finite() || !n.corners.style.is_round() { 1.0 } else { 0.0 };
    // Top-left, top-right, bottom-right, bottom-left: the corner and its radius, fitted as the
    // shape fits them (a non-finite one counts as large, erring towards cutting off more).
    let r = figcraft_geom::fit_radii(w, h, n.corners.radii.map(|r| if r.is_finite() { r } else { w.max(h) }));
    [(0.0, 0.0, r[0]), (w, 0.0, r[1]), (w, h, r[2]), (0.0, h, r[3])].iter().all(|(cx, cy, r)| {
        let (dx, dy) = ((p.x - cx).abs(), (p.y - cy).abs());
        let zone = r * (1.0 + smooth);
        // Outside the corner's square, or (a round corner) within its arc.
        dx >= zone || dy >= zone || (smooth == 0.0 && (r - dx).powi(2) + (r - dy).powi(2) <= r * r)
    })
}
