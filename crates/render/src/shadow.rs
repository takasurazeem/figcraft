//! Drop and inner shadows, with spread that offsets the shape's outline.
//!
//! Spread moves a shadow's outline out (or in) by the spread: the shape is filled and its outline
//! stroked twice the spread wide with mitred joins, drawn over it to grow and cut away to shrink.
//! Ellipses stay ellipses, stars keep their points, text keeps its letterforms, and a rectangle's
//! corner radii grow with the spread. Layers whose pixels aren't one outline (groups, layers with
//! image fills, ...) spread their pixels instead (a square neighbourhood). A frame that doesn't
//! clip its content ignores the spread ([`figcraft_doc::Node::spreads`]).
//!
//! The canvas, PNG/JPG/WebP exports and the PDF export's shadow images all come from here.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use figcraft_color::{Paint, PaintKind};
use figcraft_doc::{BoolOp, Document, EffectKind, Node, NodeKind, SPREAD_MITER_LIMIT, Shadow};
use figcraft_geom::{Affine, BezPath, Rect, Shape};
use tiny_skia::{FillRule, Pixmap, PixmapPaint, Transform};

use crate::draw::{fill_to_stroke_middle, hash_path, node_outline, stroke_area, stroke_rule, ts_path, ts_transform};
use crate::fx;
use crate::fx::Shade;
use crate::system_path::{Exact, Image};
use crate::system_steps::Step;

/// The largest spread drawn, in device pixels.
const MAX_SPREAD_PX: f64 = 1e6;

/// A shape in local space: an outline and the rule it fills with.
pub type Outline = (BezPath, FillRule);

/// The outlines a node's shadows are cast by when they spread, in local space: its fill outline
/// (when a fill shows) and its stroke area. `None` when the layer's pixels aren't those outlines:
/// groups, frames that don't clip their children or show no fill, layers filled only with images
/// or patterns (whose transparent pixels cast no shadow).
pub fn silhouette(doc: &Document, n: &Node) -> Option<Vec<Outline>> {
    outlines(doc, n, |f| f.visible && f.opacity > 0.0)
}

/// The outline that casts a node's shadows marked [`Shadow::from_outline`], in local space: that of
/// its visible fills, however translucent, and its stroke area, whatever its children paint. `None`
/// for layers with none (groups, frames that show no fill or stroke), with only images or patterns
/// for fills, or with colour glyphs (emoji), whose ink isn't their outline: those cast from their
/// pixels.
pub fn solid_outline(doc: &Document, n: &Node) -> Option<Vec<Outline>> {
    if !drop_shadows(n).any(|s| s.from_outline) || has_color_glyphs(n) {
        return None;
    }
    // (One an export leaves out is at 0% in it: see `Document::export_colors`.)
    if bare(n) {
        return node_outline(doc, n).map(|o| vec![o]);
    }
    outlines_with(doc, n, |f| f.visible, true)
}

/// Whether `n` is a closed shape that paints nothing of its own, neither fill nor stroke: it casts
/// the shadows marked [`Shadow::from_outline`] as if it were filled.
fn bare(n: &Node) -> bool {
    n.kind.is_shape() && figcraft_doc::geometry::is_closed(n) && !n.fills.iter().any(|f| f.visible) && !n.has_visible_stroke()
}

/// Whether `n` is a text with a glyph that carries its own colours (emoji).
fn has_color_glyphs(n: &Node) -> bool {
    matches!(n.kind, NodeKind::Text(_)) && figcraft_text::layout_node(n).is_some_and(|(l, _)| l.glyphs.iter().any(|g| g.color(1.0).is_some()))
}

/// `outlines` as one; `None` where they are too complex for that.
fn union(outlines: &[Outline]) -> Option<Outline> {
    let simple = |(p, rule): &Outline| Some((figcraft_pathops::simplify_with_rule(p, *rule == FillRule::EvenOdd).ok()?, BoolOp::Union));
    let operands = outlines.iter().map(simple).collect::<Option<Vec<_>>>()?;
    crate::boolean::fold_cached(&operands).map(|p| (p, FillRule::EvenOdd))
}

/// The area a node's paints cover, in local space: the outline of its visible fills (translucent
/// or at 0% too) and its stroke area; what hides its drop shadows unless they show behind
/// transparent areas. `None` where [`silhouette`] is.
pub fn cover(doc: &Document, n: &Node) -> Option<Vec<Outline>> {
    outlines(doc, n, |f| f.visible)
}

/// Whether the fills `counts` picks (one at least) all paint their own alpha within `n`'s outline,
/// not the whole outline: patterns, and images with transparent pixels or that leave part of the
/// box empty (Fit, a smaller crop). The layer's pixels then cast and hide its shadows.
fn alpha_fills(doc: &Document, n: &Node, counts: impl Fn(&Paint) -> bool) -> bool {
    let mut fills = n.fills.iter().filter(|f| counts(f)).peekable();
    fills.peek().is_some()
        && fills.all(|f| match &f.kind {
            PaintKind::Pattern(_) => true,
            PaintKind::Image(img) => !crate::paint::fills_box_opaque(doc, img, n.width, n.height),
            PaintKind::Solid { .. } | PaintKind::Gradient(_) => false,
        })
}

/// Whether `n`'s inner shadows are cast from around its pixels, not its outline: groups (no
/// outline of their own) and layers whose fills paint their own alpha (see [`alpha_fills`]). On a page
/// the system's graphics draw, a fill that is see-through altogether doesn't count.
pub fn inner_from_pixels(doc: &Document, n: &Node) -> bool {
    matches!(n.kind, NodeKind::Group) || alpha_fills(doc, n, |f| f.visible && (f.opacity > 0.0 || !doc.system_drawing(n.id)))
}

fn outlines(doc: &Document, n: &Node, fill_counts: fn(&Paint) -> bool) -> Option<Vec<Outline>> {
    outlines_with(doc, n, fill_counts, false)
}

/// [`outlines`]; `kids_within`: the caller knows the children paint nothing outside the outline.
fn outlines_with(doc: &Document, n: &Node, fill_counts: fn(&Paint) -> bool, kids_within: bool) -> Option<Vec<Outline>> {
    let has_fill = n.fills.iter().any(fill_counts);
    let is_bool = matches!(n.kind, NodeKind::BooleanOp { .. });
    let is_text = matches!(n.kind, NodeKind::Text(_));
    let kids = !is_bool && !kids_within && n.children.iter().any(|c| doc.node(*c).is_some_and(|c| c.visible));
    if matches!(n.kind, NodeKind::Group | NodeKind::Page { .. })
        || (kids && !(n.kind.is_frame_like() && n.clip && has_fill))
        || alpha_fills(doc, n, fill_counts)
    {
        return None;
    }
    let closed = is_bool || is_text || figcraft_doc::geometry::is_closed(n);
    let outline = node_outline(doc, n);
    let mut out = Vec::new();
    if has_fill
        && closed
        && let Some((path, rule)) = outline.clone()
    {
        // As the layer fills it: out to the middle of a stroke that hides it, so the fill and the
        // stroke share no anti-aliased edge that would count twice.
        out.push(fill_to_stroke_middle(n, &path, rule).map_or((path, rule), |(p, r)| ((*p).clone(), r)));
    }
    if n.has_visible_stroke() {
        // Booleans and text are stroked along the outline they fill.
        let geom = if is_bool || is_text { outline.map(|(p, _)| p) } else { figcraft_doc::geometry::stroke_geometry(n) };
        if let Some(g) = geom {
            out.push(((*stroke_area(n, &g, closed)).clone(), stroke_rule(n, closed)));
        }
    }
    // So they are to the system: the edge they share casts once.
    let system = out.len() > 1 && doc.system_drawing(n.id);
    if system && n.stroke.align == figcraft_doc::StrokeAlign::Inside && n.stroke.sides.is_none() {
        out = node_outline(doc, n).into_iter().collect();
    }
    // Shrunk, the fill and the stroke are one shape: not each by itself, from the edge they share too.
    if out.len() > 1
        && (system || drop_shadows(n).any(|s| s.spread < 0.0))
        && let Some(one) = union(&out)
    {
        out = vec![one];
    }
    (!out.is_empty()).then_some(out)
}

/// Cache of spread bands: (outline, width, direction, resolution) → the stroked band.
fn band_cache() -> &'static Mutex<HashMap<u64, Option<Arc<tiny_skia::Path>>>> {
    static C: OnceLock<Mutex<HashMap<u64, Option<Arc<tiny_skia::Path>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The band within `half` of `path`'s outline, mitred at corners, in local space. Shrinking first
/// resolves overlapping non-zero contours (overlapping glyph parts, vector regions), whose inner
/// edges aren't outline and must not be cut away.
fn band(path: &BezPath, rule: FillRule, half: f64, shrink: bool, res: f32) -> Option<Arc<tiny_skia::Path>> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_path(path, &mut h);
    (rule == FillRule::EvenOdd, half.to_bits(), shrink, res.to_bits()).hash(&mut h);
    let key = h.finish();
    if let Some(b) = band_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
        return b.clone();
    }
    let simplified = (shrink && rule == FillRule::Winding).then(|| figcraft_pathops::simplify(path).ok()).flatten();
    let stroke = tiny_skia::Stroke {
        width: (half * 2.0) as f32,
        line_join: tiny_skia::LineJoin::Miter,
        miter_limit: SPREAD_MITER_LIMIT as f32,
        line_cap: tiny_skia::LineCap::Butt,
        ..Default::default()
    };
    let made = if shrink {
        ts_path(simplified.as_ref().unwrap_or(path)).and_then(|p| p.stroke(&stroke, res))
    } else {
        // A hole grows shut from its edge: its corners don't reach out through what is round it.
        let (rest, holes) = without_round_holes(path, rule);
        let round = tiny_skia::Stroke { line_join: tiny_skia::LineJoin::Round, ..stroke.clone() };
        let bands = [(rest, stroke), (holes, round)].map(|(p, stroke)| ts_path(&p).and_then(|p| p.stroke(&stroke, res)));
        let mut both = tiny_skia::PathBuilder::new();
        bands.iter().flatten().for_each(|b| both.push_path(b));
        both.finish()
    };
    let made = made.map(Arc::new);
    let mut c = band_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if c.len() > 1024 {
        c.clear();
    }
    c.insert(key, made.clone());
    made
}

/// `path` in two: what isn't, and what is, the outline of a hole whose corners turn one way only, as a counter in a letter's do.
fn without_round_holes(path: &BezPath, rule: FillRule) -> (BezPath, BezPath) {
    let contours = figcraft_geom::split_subpaths(path);
    let (mut rest, mut holes) = (BezPath::new(), BezPath::new());
    if contours.len() < 2 {
        return (path.clone(), holes);
    }
    for c in contours {
        let to = if is_round_hole(path, rule, &c) { &mut holes } else { &mut rest };
        to.extend(c);
    }
    (rest, holes)
}

/// The least turn (radians) that is a corner, not a part of a curve.
const CORNER: f64 = 0.3;

/// Whether contour `c` of `path` is the outline of a hole in it and its corners turn one way only.
fn is_round_hole(path: &BezPath, rule: FillRule, c: &BezPath) -> bool {
    use figcraft_geom::kurbo::PathEl;
    let mut points: Vec<figcraft_geom::Point> = Vec::new();
    figcraft_geom::kurbo::flatten(c.iter(), 0.05, |el| {
        if let PathEl::MoveTo(p) | PathEl::LineTo(p) = el
            && points.last().is_none_or(|q| q.distance(p) > 1e-6)
        {
            points.push(p);
        }
    });
    if points.len() > 1 && points.first().zip(points.last()).is_some_and(|(a, b)| a.distance(*b) <= 1e-6) {
        points.pop();
    }
    let turn = figcraft_geom::kurbo::Shape::area(c).signum();
    let next = |i: usize| points.get(i % points.len()).copied().unwrap_or_default();
    // How far it turns the other way: a curve does, a little at a time.
    let bends = |i: usize| {
        let (a, b) = (next(i + 1) - next(i), next(i + 2) - next(i + 1));
        -(a.cross(b).atan2(a.dot(b)) * turn)
    };
    let one_way = points.len() > 2 && (0..points.len()).all(|i| bends(i) < CORNER);
    // Just inside it, beside the middle of its longest side.
    let longest = (0..points.len()).max_by(|a, b| next(*a).distance(next(a + 1)).total_cmp(&next(*b).distance(next(b + 1))));
    let inside = longest.map(|i| {
        let (a, b) = (next(i), next(i + 1));
        let along = (b - a) / a.distance(b).max(1e-9);
        a.midpoint(b) + figcraft_geom::kurbo::Vec2::new(-along.y, along.x) * (turn * 1e-3)
    });
    one_way
        && inside.is_some_and(|p| {
            let winds = figcraft_geom::kurbo::Shape::winding(path, p);
            figcraft_geom::kurbo::Shape::winding(c, p) != 0 && if rule == FillRule::EvenOdd { winds % 2 == 0 } else { winds == 0 }
        })
}

fn white(blend: tiny_skia::BlendMode) -> tiny_skia::Paint<'static> {
    tiny_skia::Paint { shader: tiny_skia::Shader::SolidColor(tiny_skia::Color::WHITE), anti_alias: true, blend_mode: blend, ..Default::default() }
}

/// Whether shadows are drawn as the system's graphics draw them ([`Document::system_drawing`]), and where the
/// pixmap they are drawn for lies on the image, where that is known.
#[derive(Clone, Copy)]
pub struct System {
    drawing: bool,
    on: Option<Image>,
    half: bool,
    /// It is in a frame that clips (see [`inner_shadow`]).
    framed: bool,
    /// Where the larger pixels of a wide shadow count from, on the image: the corner of the shape that casts it, and for
    /// a group's that of the layer that is exported.
    corner: (i64, i64),
}

impl From<bool> for System {
    fn from(drawing: bool) -> Self {
        System { drawing, on: None, half: false, framed: false, corner: (0, 0) }
    }
}

impl System {
    pub(crate) fn on(drawing: bool, on: Image) -> Self {
        System { drawing, on: Some(on), half: false, framed: false, corner: (0, 0) }
    }

    /// For what is drawn again at half the size ([`crate::system_backdrop`]), or not.
    pub(crate) fn halved(self, half: bool) -> Self {
        System { half, ..self }
    }

    /// For the shadows of a frame that clips what is in it, or not.
    pub(crate) fn framed(self, framed: bool) -> Self {
        System { framed, ..self }
    }

    /// With the larger pixels of a wide shadow counted from `corner` of the image.
    pub(crate) fn starting_at(self, corner: (i64, i64)) -> Self {
        System { corner, ..self }
    }

    /// How a shadow of `radius` pixels cast from `xf` is moved to where it lies: one that is blurred is made on whole pixels.
    fn step(self, xf: Affine, radius: f64) -> Step {
        let place = if self.drawing && !self.half && radius > 0.0 { xf * figcraft_geom::Point::ORIGIN } else { figcraft_geom::Point::ORIGIN };
        Step::at(place)
    }

    /// How wide the box is that softens a shadow of `radius` pixels. At half the size it is half the one for the
    /// whole size, not that for half the radius.
    fn box_of(self, radius: f64) -> f64 {
        let radius = radius.min(2.0 * fx::MAX_SIGMA);
        if self.half { fx::shadow_box(radius * 2.0) / 2.0 } else { fx::shadow_box(radius) }
    }

    /// Blurs the coverage `p` of a shadow of `radius` pixels.
    fn soften(self, p: &mut Pixmap, radius: f64) {
        if self.drawing && radius.is_finite() && radius > SHADOW_HALVED_PAST && !self.half {
            let on = self.on.map_or((0, 0), |on| on.at);
            let start = |corner: i64, at: i32| (corner - i64::from(at)).rem_euclid(2) as usize;
            soften_at_half(p, radius, (start(self.corner.0, on.0), start(self.corner.1, on.1)));
        } else if self.drawing && radius.is_finite() && radius > 0.0 {
            fx::part_box_blur(p, self.box_of(radius));
        } else {
            fx::blur(p, radius / 2.0);
        }
    }

    /// For a pixmap whose top-left lies at `at` on this one.
    fn at_pixel(self, at: (i32, i32)) -> Self {
        System { on: self.on.map(|i| i.at_pixel(at)), ..self }
    }
}

/// The radius (pixels) past which the system blurs a shadow at half the size. (Measured: 63 isn't, 64 is.)
const SHADOW_HALVED_PAST: f64 = 63.5;

/// Blurs the coverage `p` of a shadow of `radius` pixels at half the size, in pixels twice as large, the first of which starts
/// `before` this many of the pixmap's.
fn soften_at_half(p: &mut Pixmap, radius: f64, before: (usize, usize)) {
    let (w, h) = (p.width() as usize, p.height() as usize);
    let size = ((w + before.0).div_ceil(2), (h + before.1).div_ceil(2));
    let Some(mut half) = Pixmap::new(size.0 as u32, size.1 as u32) else { return };
    let from = p.data().as_chunks::<4>().0;
    let at = |x: usize, y: usize| {
        let near = |v: usize, before: usize, n: usize| v.saturating_sub(before).min(n - 1);
        from.get(near(y, before.1, h) * w + near(x, before.0, w)).copied().unwrap_or_default()
    };
    for (i, to) in half.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % size.0 * 2, i / size.0 * 2);
        let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
        *to = std::array::from_fn(|c| ((four.iter().map(|v| u32::from(v[c])).sum::<u32>() + 2) / 4) as u8);
    }
    fx::part_box_blur(&mut half, fx::shadow_box((radius / 2.0).min(2.0 * fx::MAX_SIGMA)));
    let small = crate::system_backdrop::Smaller { pix: half, by: 2, at: (-(before.0 as i64), -(before.1 as i64)) };
    if let Some(whole) = crate::system_backdrop::enlarged(&small, (p.width(), p.height())) {
        *p = whole;
    }
}

/// The coverage of `outlines` grown (`spread > 0`) or shrunk (`spread < 0`) by `spread` local
/// units, drawn through `xf` (local → pixels) into a `w` × `h` pixmap (white, premultiplied).
/// `system`: as the system's graphics draw it ([`Document::system_drawing`]), a rounded box as one
/// larger or smaller one and curves as straight pieces.
pub fn spread_alpha(outlines: &[Outline], spread: f64, xf: Affine, w: u32, h: u32, system: bool) -> Option<Pixmap> {
    spread_by(outlines, spread, xf, (w, h), system.into(), |p, e, paint, rule, t, s| crate::fine_edges::fill(p, e, paint, rule, t, s))
}

/// [`spread_alpha`] of what casts a shadow, as the system draws that: `blurred`, for the blur
/// ([`crate::fine_edges::cast`]), else as any fill.
fn cast_alpha(outlines: &[Outline], spread: f64, xf: Affine, w: u32, h: u32, system: System, blurred: bool) -> Option<Pixmap> {
    if !blurred {
        return spread_by(outlines, spread, xf, (w, h), system, |p, e, paint, rule, t, s| crate::fine_edges::fill(p, e, paint, rule, t, s));
    }
    spread_by(outlines, spread, xf, (w, h), system, |p, e, paint, rule, t, s| crate::fine_edges::cast(p, e, paint, rule, t, s))
}

type Fill = fn(&mut Pixmap, crate::system_path::Exact, &tiny_skia::Paint, FillRule, Transform, bool);

fn spread_by(outlines: &[Outline], spread: f64, xf: Affine, (w, h): (u32, u32), system: System, draw: Fill) -> Option<Pixmap> {
    let System { drawing: system, on, .. } = system;
    let mut p = Pixmap::new(w, h)?;
    let t = ts_transform(xf);
    let fill = white(tiny_skia::BlendMode::SourceOver);
    if system
        && spread != 0.0
        && let [(path, rule)] = outlines
        && let Some(grown) = crate::system_curves::beside_line(path, spread, true)
        && let Some(tp) = ts_path(&grown)
    {
        draw(&mut p, Exact { on, ..Exact::new(&tp, &grown, xf) }, &fill, *rule, t, true);
        return Some(p);
    }
    // Any other outline, too, is grown or shrunk once, and what comes out covers its own area: a pixel that the shape and
    // the band round it share isn't covered by one over the other.
    let px = xf.determinant().abs().sqrt();
    if system
        && spread != 0.0
        && px.is_finite()
        && spread.abs() * px < MAX_SPREAD_PX
        && let Some(grown) = outlines.iter().map(|o| moved_out(o, spread, px)).collect::<Option<Vec<_>>>()
    {
        for grown in &grown {
            if let Some(tp) = ts_path(grown) {
                draw(&mut p, Exact { on, ..Exact::new(&tp, grown, xf) }, &fill, FillRule::EvenOdd, t, true);
            }
        }
        return Some(p);
    }
    for (path, rule) in outlines {
        if let Some(tp) = ts_path(path) {
            draw(&mut p, Exact { on, ..Exact::new(&tp, path, xf) }, &fill, *rule, t, system);
        }
    }
    // Past a million pixels every spread looks the same, and the rasteriser needs sane coordinates.
    let px = xf.determinant().abs().sqrt();
    let half = if px.is_finite() && px > 0.0 { spread.abs().min(MAX_SPREAD_PX / px) } else { 0.0 };
    if !(half.is_finite() && half > 1e-6) {
        return Some(p);
    }
    // Curves flatten for the pixel size, bucketed to powers of two so zooming reuses bands.
    let res = tiny_skia::PathStroker::compute_resolution_scale(&t);
    let res = if res.is_finite() && res > 0.0 { 2f32.powi(res.log2().ceil().clamp(-8.0, 8.0) as i32) } else { 1.0 };
    let paint = white(if spread > 0.0 { tiny_skia::BlendMode::SourceOver } else { tiny_skia::BlendMode::Clear });
    for (path, rule) in outlines {
        if let Some(b) = band(path, *rule, half, spread < 0.0, res) {
            draw(&mut p, Exact::from(&*b), &paint, FillRule::Winding, t, system);
        }
    }
    Some(p)
}

/// The outline with its edge moved out by `by` local units (in, where that is negative), as one to fill even-odd, fine enough for
/// `px` pixels to a unit. `None` where it is too complex.
fn moved_out((path, rule): &Outline, by: f64, px: f64) -> Option<BezPath> {
    /// How much finer than for a stroke its curves are cut up.
    const FINER: f32 = 16.0;
    let res = 2f32.powi((px as f32).log2().ceil().clamp(-8.0, 8.0) as i32) * FINER;
    let band = band(path, *rule, by.abs(), by < 0.0, res)?;
    let round = figcraft_pathops::simplify(&bez(&band)).ok()?;
    let own = figcraft_pathops::simplify_with_rule(path, *rule == FillRule::EvenOdd).ok()?;
    let op = if by < 0.0 { BoolOp::Subtract } else { BoolOp::Union };
    crate::boolean::fold_cached(&[(own, BoolOp::Union), (round, op)])
}

/// `path` as a path of the geometry's own.
fn bez(path: &tiny_skia::Path) -> BezPath {
    use tiny_skia::PathSegment;
    let at = |p: tiny_skia::Point| figcraft_geom::Point::new(p.x.into(), p.y.into());
    let mut out = BezPath::new();
    for s in path.segments() {
        match s {
            PathSegment::MoveTo(p) => out.move_to(at(p)),
            PathSegment::LineTo(p) => out.line_to(at(p)),
            PathSegment::QuadTo(c, p) => out.quad_to(at(c), at(p)),
            PathSegment::CubicTo(a, b, p) => out.curve_to(at(a), at(b), at(p)),
            PathSegment::Close => out.close_path(),
        }
    }
    out
}

/// A device distance as a whole pixel offset (non-finite → 0, capped).
pub(crate) fn whole_px(v: f64) -> i32 {
    if v.is_finite() { v.round().clamp(-100_000.0, 100_000.0) as i32 } else { 0 }
}

fn color4(c: figcraft_color::Color) -> [f32; 4] {
    let c = c.sanitized();
    [c.r, c.g, c.b, c.a]
}

/// What casts a node's shadows.
pub struct Caster<'a> {
    /// The node's pixels (content and inner shadows, with the effects drawn on top of them).
    pub layer: &'a Pixmap,
    /// Local → layer pixels.
    pub xf: Affine,
    /// Device pixels per document unit.
    pub scale: f64,
    /// See [`silhouette`]; only when a shadow spreads.
    pub silhouette: Option<Vec<Outline>>,
    /// The node's [`hiding_cover`] in the layer's pixels: what hides the shadows cast from its
    /// pixels, and those cast from its outline.
    pub cover: Option<Pixmap>,
    pub solid_cover: Option<Pixmap>,
    /// What the node paints drawn on whole pixels, where `layer` isn't and that casts its soft shadows.
    pub(crate) whole: Option<&'a Pixmap>,
    /// Whether a sharp shadow is `layer` itself, moved.
    pub(crate) inked: bool,
    /// See [`System::starting_at`].
    pub(crate) corner: (i64, i64),
    /// See [`solid_outline`].
    pub solid: Option<Vec<Outline>>,
    /// The same with a text's letters as high as designed, where they are drawn fitted to the pixels: the system casts soft
    /// shadows from those.
    pub(crate) designed: Option<Vec<Outline>>,
    /// The node's opacity, which the layer is drawn over its shadows at.
    pub opacity: f32,
    /// See [`translucent_cover`].
    pub translucent: Option<BezPath>,
    /// Whether it is a symbol's instance without the symbol's fills: it hides its shadows wherever it is (see [`cut`]).
    pub(crate) unfilled: bool,
    /// See [`blends_alone`].
    blends: bool,
    /// Its shadows blur as the system's do ([`Document::system_drawing`], [`System::soften`]).
    pub system: bool,
    /// Where its layer lies on the image, where that is known.
    pub(crate) on: Option<Image>,
    /// It is drawn again at half the size ([`crate::system_backdrop`]).
    pub(crate) half: bool,
    /// It is a group on a page the system draws: what it holds lies over its shadows, which show through it.
    group: bool,
}

fn drop_shadows(n: &Node) -> impl Iterator<Item = &Shadow> {
    n.effects.iter().filter(|e| e.visible).filter_map(|e| if let EffectKind::DropShadow(s) = &e.kind { Some(s) } else { None })
}

/// What hides node `n`'s drop shadows that don't show behind transparent areas: its [`cover`],
/// or `None` when its pixels do that (layers that aren't one outline; effects that move the
/// pixels past the paints) or no shadow hides. A frame hides those cast `from_outline`
/// ([`Shadow::from_outline`]) behind its outline, whatever its children paint. A shape that paints
/// nothing hides none of them.
pub fn hiding_cover(doc: &Document, n: &Node, from_outline: bool) -> Option<Vec<Outline>> {
    let moved = n.effects.iter().any(|e| matches!(e.kind, EffectKind::LayerBlur(_) | EffectKind::Texture(_)) && e.reach() > 0.0);
    if moved || bare(n) || !drop_shadows(n).any(|s| !s.show_behind && s.from_outline == from_outline) {
        return None;
    }
    // The system cuts a shadow by what a shape fills: it shows through a translucent border around that.
    let filled =
        || n.fills.iter().any(|f| f.visible && f.opacity > 0.0) && n.has_visible_stroke() && !matches!(n.kind, NodeKind::Text(_) | NodeKind::Group);
    if doc.system_drawing(n.id)
        && filled()
        && let Some(own) = node_outline(doc, n)
    {
        return Some(vec![own]);
    }
    cover(doc, n).or_else(|| from_outline.then(|| solid_outline(doc, n)).flatten())
}

impl<'a> Caster<'a> {
    /// Whether the shadows are cast from an outline, not from what the layer paints.
    pub(crate) fn has_outline(&self) -> bool {
        self.solid.is_some()
    }

    /// What casts node `n`'s drop shadows from its `layer` (local → pixels through `xf`).
    /// `letters`: its outline as drawn, where that isn't the designed one (text on whole pixels).
    pub fn new(doc: &Document, n: &Node, layer: &'a Pixmap, xf: Affine, scale: f64, letters: Option<&Outline>) -> Self {
        let drawn = |designed: Vec<Outline>| letters.map_or(designed, |l| vec![l.clone()]);
        let silhouette = if drop_shadows(n).any(|s| s.spread != 0.0) { silhouette(doc, n).map(drawn) } else { None };
        let system = doc.system_drawing(n.id);
        let draw = |c: Vec<Outline>| spread_alpha(&c, 0.0, xf, layer.width(), layer.height(), system);
        let cover = hiding_cover(doc, n, false).map(drawn).and_then(draw);
        let solid_cover = hiding_cover(doc, n, true).map(drawn).and_then(draw);
        let solid = solid_outline(doc, n);
        let solid = solid.map(drawn);
        let translucent = translucent_cover(doc, n);
        Caster {
            layer,
            xf,
            scale,
            silhouette,
            cover,
            solid_cover,
            whole: None,
            inked: false,
            corner: (0, 0),
            solid,
            designed: None,
            opacity: n.opacity.clamp(0.0, 1.0),
            translucent,
            unfilled: system && unfilled(n),
            blends: blends_alone(n),
            group: system && holds_only(n),
            system,
            on: None,
            half: false,
        }
    }
}

/// Whether `n` paints nothing of its own round what it holds: a group, or a frame without fills and strokes (a symbol and
/// its instances aren't: they hide their shadows as a shape does, and so does a frame with a fill at 0%).
pub(crate) fn holds_only(n: &Node) -> bool {
    matches!(n.kind, NodeKind::Group) || matches!(n.kind, NodeKind::Frame) && !n.fills.iter().any(|f| f.visible) && !n.has_visible_stroke()
}

/// Whether `n` is a symbol's instance without the symbol's fills.
pub(crate) fn unfilled(n: &Node) -> bool {
    matches!(n.kind, NodeKind::Instance { .. }) && n.fills.iter().all(|f| !f.visible || f.opacity <= 0.0)
}

/// Whether a fill of `n` blends by a mode of its own, and `n` is no glass: the system then colours its shadows whole
/// and cuts that.
fn blends_alone(n: &Node) -> bool {
    n.fills.iter().any(|f| f.visible && f.blend != figcraft_color::BlendMode::Normal)
        && !n.effects.iter().any(|e| e.visible && matches!(e.kind, EffectKind::Glass(_)))
}

/// What covers the shadows node `n` casts from its outline and hides (see [`hiding_cover`]), as one
/// even-odd path, when its fills are all translucent: [`cut`] then shows them.
pub fn translucent_cover(doc: &Document, n: &Node) -> Option<BezPath> {
    solid_outline(doc, n)?;
    let cover = hiding_cover(doc, n, true)?;
    let translucent = n.fills.iter().any(|f| f.visible) && !n.fills.iter().any(|f| fills_opaque(doc, n, f));
    translucent.then(|| union(&cover)).flatten().map(|(p, _)| p)
}

/// What shows of the shadow `s` that `solid` casts through `xf`, moved by `offset`, round a layer whose
/// translucent fills cover `cover`: one path, of the box the shadow can reach and the cover, filled
/// even-odd. A pixel both cover in part keeps what only one of them covers.
///
/// `whole`: the layer hides all it covers, also where the box doesn't reach (a symbol's instance without the symbol's
/// fills, as the system has it).
pub fn cut(cover: &BezPath, solid: &[Outline], s: &Shadow, xf: Affine, offset: (f64, f64), whole: bool) -> Option<BezPath> {
    let reach = |(path, rule): &Outline| {
        let own = Shape::bounding_box(path);
        // Grown, corners reach past the spread: as far as their mitres do.
        let grown = (s.spread > 0.0).then(|| band(path, *rule, s.spread, false, 1.0)).flatten().and_then(|b| b.compute_tight_bounds());
        match grown {
            Some(b) => own.union(Rect::new(b.left().into(), b.top().into(), b.right().into(), b.bottom().into())),
            None => own.inflate(s.spread.min(0.0), s.spread.min(0.0)),
        }
    };
    // Measured: blurred, it ends its radius out, short of the blur's faint tail.
    let blur = if s.radius.is_finite() { s.radius.max(0.0) } else { 0.0 };
    let area = solid.iter().map(reach).reduce(|a, b| a.union(b))?.inflate(blur, blur);
    let mut path = xf * cover.clone();
    if whole {
        let area = figcraft_geom::transform_rect_bbox(Affine::translate(offset) * xf, area);
        let all = area.union(Shape::bounding_box(&path));
        path.extend(all.to_path(0.1));
    } else {
        path.extend((Affine::translate(offset) * xf) * area.to_path(0.1));
    }
    Some(path)
}

/// A drop shadow in the layer's pixels: offset, spread, blurred, tinted and (unless it shows
/// behind the layer) hidden behind the layer: behind what its paints cover, translucent parts
/// included, or (layers that aren't one outline) behind its pixels.
pub fn drop_shadow(c: &Caster, s: &Shadow) -> Option<Pixmap> {
    let (w, h) = (c.layer.width(), c.layer.height());
    let system = System { drawing: c.system, on: c.on, half: c.half, framed: false, corner: c.corner };
    let (dx, dy) = (s.offset.0 * c.scale, s.offset.1 * c.scale);
    let spread = if s.spread.is_finite() { s.spread } else { 0.0 };
    let soft = s.radius * c.scale > 0.0;
    let whole = |v: f64| (v - v.round()).abs() < 1e-6;
    let itself = c.inked && !soft && spread == 0.0 && whole(dx) && whole(dy);
    let solid = c.designed.as_deref().filter(|_| soft).or(c.solid.as_deref()).filter(|_| s.from_outline && !itself);
    let step = system.step(Affine::translate((dx, dy)) * c.xf, s.radius * c.scale);
    let mut step_back = Step::at(figcraft_geom::Point::ORIGIN);
    let mut sh = match solid.or_else(|| c.silhouette.as_deref().filter(|_| spread != 0.0)) {
        Some(sil) if dx.is_finite() && dy.is_finite() => {
            step_back = step;
            cast_alpha(sil, spread, step.whole(Affine::translate((dx, dy)) * c.xf), w, h, system, s.radius * c.scale > 0.0)?
        }
        _ => {
            let whole = c.whole.filter(|_| s.radius * c.scale > 0.0);
            let mut base = whole.unwrap_or(c.layer).clone();
            fx::morph(&mut base, whole_px(spread * c.scale));
            let mut out = Pixmap::new(w, h)?;
            let by = if whole.is_some() {
                step_back = step;
                let place = c.xf * figcraft_geom::Point::ORIGIN;
                let from = |v: f64, by: f64| (crate::system_steps::whole(v + by) - crate::system_steps::whole(v)) as i32;
                (from(place.x, dx), from(place.y, dy))
            } else {
                (whole_px(dx), whole_px(dy))
            };
            out.draw_pixmap(by.0, by.1, base.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            out
        }
    };
    system.soften(&mut sh, s.radius * c.scale);
    step_back.mix(&mut sh);
    let shown = match (s.show_behind, solid, &c.translucent) {
        (false, Some(outline), Some(cover)) => {
            let shown = cut(cover, outline, s, c.xf, (dx, dy), c.unfilled)?;
            Some(cast_alpha(&[(shown, FillRule::EvenOdd)], 0.0, Affine::IDENTITY, w, h, system, false)?)
        }
        _ => None,
    };
    cut_and_tint(&mut sh, s, shade(s, c.scale, system, Shade::Drop), !c.blends, |sh| {
        match (&shown, if s.from_outline { &c.solid_cover } else { &c.cover }) {
            _ if s.show_behind || c.group => {}
            (Some(shown), _) => fx::mask_by(sh, shown, false),
            (_, Some(cover)) => fx::hide_behind(sh, cover, c.layer, c.opacity),
            _ => fx::mask_by(sh, c.layer, true),
        }
    });
    Some(sh)
}

/// How the `system` rounds the colour of `s`, blurred as `soft` says; `None` where it isn't what draws it. A radius of
/// less than half a pixel (measured at 0.25 and 0.3) counts as none here, though it blurs.
fn shade(s: &Shadow, scale: f64, system: System, soft: Shade) -> Option<Shade> {
    system.drawing.then_some(if s.radius * scale >= if system.half { 0.25 } else { 0.5 } { soft } else { Shade::Sharp })
}

/// Gives the coverage `sh` of the shadow `s` its colour, and `cut`s it: the system cuts it first, so that what is
/// left takes its share of the colour once, where it is to be cut `first`.
fn cut_and_tint(sh: &mut Pixmap, s: &Shadow, shade: Option<Shade>, first: bool, cut: impl FnOnce(&mut Pixmap)) {
    let tint = |sh: &mut Pixmap| fx::tint(sh, color4(s.color), shade);
    if shade.is_some() && first {
        cut(sh);
        tint(sh);
    } else {
        tint(sh);
        cut(sh);
    }
}

/// An inner shadow in a `w` × `h` layer whose `shape` maps through `xf`: everything outside the
/// shape (shrunk by the spread) at the offset, blurred, tinted and clipped to the shape.
pub fn inner_shadow(shape: &Outline, w: u32, h: u32, xf: Affine, scale: f64, system: impl Into<System>, s: &Shadow) -> Option<Pixmap> {
    let system = system.into();
    let edge = cast_alpha(std::slice::from_ref(shape), 0.0, xf, w, h, system, false)?;
    inner_shadow_cut(shape, w, h, xf, scale, system, s, Some(&edge))
}

/// [`inner_shadow`] before the shape cuts it: at full strength where the shape's edge crosses a
/// pixel (and past it), for a layer that is cut as a whole.
pub(crate) fn inner_shadow_uncut(shape: &Outline, w: u32, h: u32, xf: Affine, scale: f64, system: System, s: &Shadow) -> Option<Pixmap> {
    inner_shadow_cut(shape, w, h, xf, scale, system, s, None)
}

/// [`inner_shadow`], cut to `edge`.
fn inner_shadow_cut(shape: &Outline, w: u32, h: u32, xf: Affine, scale: f64, system: System, s: &Shadow, edge: Option<&Pixmap>) -> Option<Pixmap> {
    let (dx, dy) = (s.offset.0 * scale, s.offset.1 * scale);
    let spread = if s.spread.is_finite() { s.spread } else { 0.0 };
    if !(dx.is_finite() && dy.is_finite()) {
        return None;
    }
    if system.drawing && s.radius * scale == 0.0 && spread == 0.0 {
        return sharp_inner(shape, (w, h), xf, scale, system, s, edge);
    }
    // A buffer padded by the shadow's reach, with the shape drawn at its offset: everything outside
    // the shape casts shadow inwards, from every edge. The shape itself (not the layer's box)
    // decides what is outside: the layer can be cropped (to a render band or the view) where the
    // shape carries on.
    let reach = s.radius.abs() / 2.0 * scale * 3.0 + spread.abs() * scale * SPREAD_MITER_LIMIT + dx.abs().max(dy.abs());
    let pad = if reach.is_finite() { reach.ceil().clamp(0.0, 2048.0) as u32 + 2 } else { 2 };
    let at = Affine::translate((f64::from(pad) + dx, f64::from(pad) + dy)) * xf;
    let back = -i32::try_from(pad).ok()?;
    let around = system.at_pixel((back, back));
    let step = system.step(at, s.radius * scale);
    let big = cast_alpha(std::slice::from_ref(shape), -spread, step.whole(at), w + pad * 2, h + pad * 2, around, s.radius * scale > 0.0)?;
    // The system casts it from a frame round the shape, which ends the blur's radius outside of its box however far
    // the shadow moves: it falls a little short at the edge it comes from. One that grows the shape leaves no end.
    let frame = (system.drawing && spread >= 0.0).then(|| {
        let shift = step.whole(Affine::translate((f64::from(pad), f64::from(pad))) * xf);
        let own = figcraft_geom::transform_rect_bbox(shift, Shape::bounding_box(&shape.0));
        let round = s.radius.abs() * scale;
        // Without a blur it is as wide as the shadow needs.
        let area = if round > 0.0 { own.inflate(round, round) } else { own.inflate(spread * scale + dx.abs(), spread * scale + dy.abs()) };
        // To whole pixels, but for a frame that clips: there one that is only half in it isn't.
        const HAIR: f64 = 1e-6;
        if system.framed { area } else { area.inflate(-HAIR, -HAIR).expand() }
    });
    inner_from(big, pad, (w, h), scale, (around, step), s, frame, edge)
}

/// An inner shadow without a blur or a spread as the system draws it: what lies in only one of the shape's box and the shape
/// at the shadow's offset, the box as large as whole pixels are. So one a pixel down shows at both ends of a shape that
/// starts within a pixel, not of one that only ends within one. Where the
/// offset isn't in whole pixels the box is half a pixel larger all round, no more than to whole pixels.
fn sharp_inner(shape: &Outline, (w, h): (u32, u32), xf: Affine, scale: f64, system: System, s: &Shadow, edge: Option<&Pixmap>) -> Option<Pixmap> {
    let by = (s.offset.0 * scale, s.offset.1 * scale);
    let whole = (by.0 - by.0.round()).abs().max((by.1 - by.1.round()).abs()) < 1e-6;
    let own = figcraft_geom::transform_rect_bbox(xf, Shape::bounding_box(&shape.0));
    let up = |v: f64| (v - 1e-3).ceil().max(0.0);
    let own = Rect::from_origin_size(own.origin(), (up(own.width()), up(own.height())));
    let area = if whole { own } else { own.inflate(0.5, 0.5).intersect(own.expand()) };
    let cover = |path: BezPath, rule: FillRule| cast_alpha(&[(path, rule)], 0.0, Affine::IDENTITY, w, h, system, false);
    let moved = Affine::translate(by) * xf * shape.0.clone();
    let one = moved.elements().iter().filter(|e| matches!(e, figcraft_geom::kurbo::PathEl::MoveTo(_))).count() == 1;
    let mut out = if one {
        // One fill of both outlines.
        let mut both = area.to_path(0.1);
        both.extend(moved.elements().iter().copied());
        cover(both, FillRule::EvenOdd)?
    } else {
        let (mut out, inner) = (cover(area.to_path(0.1), FillRule::Winding)?, cover(moved, shape.1)?);
        for (a, b) in out.data_mut().iter_mut().zip(inner.data()) {
            *a = a.abs_diff(*b);
        }
        out
    };
    cut_and_tint(&mut out, s, shade(s, scale, system, Shade::Inner), true, |out| {
        if let Some(edge) = edge {
            fx::mask_by(out, edge, false);
        }
    });
    Some(out)
}

/// An inner shadow for a layer that isn't one outline (a group): cast inwards from everything
/// around what its pixels `cover` (the layers it draws, together), over them. Offsets and spreads
/// go by whole pixels.
pub fn inner_shadow_of(cover: &Pixmap, scale: f64, system: impl Into<System>, s: &Shadow) -> Option<Pixmap> {
    let system = system.into();
    let (dx, dy) = (s.offset.0 * scale, s.offset.1 * scale);
    let spread = if s.spread.is_finite() { s.spread * scale } else { 0.0 };
    if !(dx.is_finite() && dy.is_finite()) {
        return None;
    }
    let reach = s.radius.abs() / 2.0 * scale * 3.0 + spread.abs() + dx.abs().max(dy.abs());
    let pad = if reach.is_finite() { reach.ceil().clamp(0.0, 2048.0) as u32 + 2 } else { 2 };
    let at = i32::try_from(pad).ok()?;
    let mut big = Pixmap::new(cover.width() + pad * 2, cover.height() + pad * 2)?;
    big.draw_pixmap(at + whole_px(dx), at + whole_px(dy), cover.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    fx::morph(&mut big, -whole_px(spread));
    inner_from(
        big,
        pad,
        (cover.width(), cover.height()),
        scale,
        (system.at_pixel((-at, -at)), Step::at(figcraft_geom::Point::ORIGIN)),
        s,
        None,
        Some(cover),
    )
}

/// The inner shadow `s` from `big`: what casts it (the shape at the shadow's offset, less its
/// spread), `pad` pixels larger each way than the layer, whose pixels `cover` the shape. Nothing
/// outside `frame` casts it, and `edge` cuts it.
fn inner_from(
    mut big: Pixmap,
    pad: u32,
    (w, h): (u32, u32),
    scale: f64,
    (system, step): (System, Step),
    s: &Shadow,
    frame: Option<Rect>,
    edge: Option<&Pixmap>,
) -> Option<Pixmap> {
    fx::invert_alpha(&mut big);
    if let Some(f) = frame {
        fx::keep_within(&mut big, f);
    }
    system.soften(&mut big, s.radius * scale);
    step.mix(&mut big);
    let mut out = Pixmap::new(w, h)?;
    let pad = i32::try_from(pad).ok()?;
    out.draw_pixmap(
        -pad,
        -pad,
        big.as_ref(),
        &PixmapPaint { blend_mode: tiny_skia::BlendMode::Source, ..Default::default() },
        Transform::identity(),
        None,
    );
    cut_and_tint(&mut out, s, shade(s, scale, system, Shade::Inner), true, |out| {
        if let Some(edge) = edge {
            fx::mask_by(out, edge, false);
        }
    });
    Some(out)
}

/// Whether `p` paints every pixel it covers at full alpha: a visible, opaque solid colour or a
/// gradient of opaque colours.
pub(crate) fn opaque(p: &Paint) -> bool {
    p.visible
        && p.opacity >= 1.0
        && p.blend == figcraft_color::BlendMode::Normal
        && match &p.kind {
            PaintKind::Solid { color } => color.a >= 1.0,
            PaintKind::Gradient(g) => !g.stops.is_empty() && g.stops.iter().all(|s| s.color.a >= 1.0) && spans(g),
            _ => false,
        }
}

/// Whether gradient `g`'s handles span an area: with all three on one line it draws nothing
/// ([`crate::paint::prepare`] gets no shader), so its layer isn't its outline.
fn spans(g: &figcraft_color::Gradient) -> bool {
    let (a, b) = ((g.to.0 - g.from.0, g.to.1 - g.from.1), (g.width.0 - g.from.0, g.width.1 - g.from.1));
    (a.0 * b.1 - a.1 * b.0).abs() > 1e-9
}

/// Whether fill `p` paints node `n`'s whole box at full alpha: [`opaque`], or a still image without
/// transparent pixels that covers the box ([`crate::paint::fills_box_opaque`]). GIFs and videos
/// don't count: only their first frame is looked at, and a later one can be transparent.
pub(crate) fn fills_opaque(doc: &Document, n: &Node, p: &Paint) -> bool {
    opaque(p)
        || (p.visible
            && p.opacity >= 1.0
            && p.blend == figcraft_color::BlendMode::Normal
            && matches!(&p.kind, PaintKind::Image(img)
                if !crate::images::may_move(&img.image, doc.images.get(&img.image))
                    && crate::paint::fills_box_opaque(doc, img, n.width, n.height)))
}

/// The outlines node `n`'s drop shadows are cast from when its pixels are those outlines, filled:
/// a shape or a clipping frame with a fill that is an opaque colour, a gradient of them or an
/// opaque image covering its box, and that has no effect that moves
/// its pixels. Such a shadow needs none of the layer's pixels, so it is drawn only where it
/// shows and blurred at the resolution its radius needs ([`outline_drop_shadow`]), not from a
/// copy of the layer reaching past the view. `None`: the shadows come from the layer's pixels.
pub fn outline_caster(doc: &Document, n: &Node) -> Option<Vec<Outline>> {
    outline_caster_at(doc, n, 1.0)
}

/// [`outline_caster`] in a render at `scale`, which tells how far on the page the small shadows of
/// `n`'s children reach.
pub(crate) fn outline_caster_at(doc: &Document, n: &Node, scale: f64) -> Option<Vec<Outline>> {
    #[cfg(test)]
    if FROM_PIXELS.with(std::cell::Cell::get) {
        return None;
    }
    let shape =
        n.kind.is_frame_like() || matches!(n.kind, NodeKind::Rectangle | NodeKind::Ellipse { .. } | NodeKind::Polygon { .. } | NodeKind::Star { .. });
    let plain = n.effects.iter().filter(|e| e.shows()).all(|e| matches!(e.kind, EffectKind::DropShadow(_) | EffectKind::InnerShadow(_)));
    // Colours first: an image is only looked at (in full, once) when nothing else fills the box
    // and a drop shadow is there to cast.
    let fills = || n.fills.iter().any(opaque) || (drop_shadows(n).next().is_some() && n.fills.iter().any(|f| fills_opaque(doc, n, f)));
    let strokes = !n.has_visible_stroke() || n.strokes.iter().filter(|s| s.visible).all(opaque);
    if !(shape && plain && strokes && figcraft_doc::geometry::is_closed(n) && fills()) {
        return None;
    }
    // A frame that doesn't clip is its outline too while its children stay inside it (its
    // shadows ignore their spread).
    let within = n.kind.is_frame_like() && !n.clip && children_within(doc, n, scale);
    outlines_with(doc, n, |f| f.visible && f.opacity > 0.0, within)
}

/// Whether everything the children of frame `n` paint (effects and all) lies inside its box, its
/// rounded corners cut off: they then add nothing to the pixels its fill covers. In a render at
/// `scale`, where the system draws the page: small shadows show further than bounds count them.
fn children_within(doc: &Document, n: &Node, scale: f64) -> bool {
    let world = doc.world_transform(n.id);
    let det = world.determinant();
    if !(det.is_finite() && det.abs() > 1e-12) {
        return false;
    }
    let to_local = world.inverse();
    let tail = if doc.system_drawing(n.id) { fx::SMALL_SHADOW_TAIL / scale } else { 0.0 };
    let small = |s: &Shadow| s.radius > 0.0 && fx::small_shadow(s.radius * scale);
    let casts_small = |c: &Node| c.visible && c.effects.iter().any(|e| e.shows() && matches!(&e.kind, EffectKind::DropShadow(s) if small(s)));
    let reach = |c| if tail > 0.0 && doc.subtree(c).into_iter().filter_map(|c| doc.node(c)).any(casts_small) { tail } else { 0.0 };
    n.children.iter().filter(|c| doc.node(**c).is_some_and(|c| c.visible)).all(|c| {
        crate::draw::paint_bounds(doc, *c).is_some_and(|b| {
            let b = b.inflate(reach(*c), reach(*c));
            [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1)]
                .into_iter()
                .all(|p| crate::draw::in_box(n, to_local * figcraft_geom::Point::new(p.0, p.1)))
        })
    })
}

#[cfg(test)]
thread_local! {
    /// Tests: every drop shadow is cast from its layer's pixels, as before [`outline_caster`].
    pub(crate) static FROM_PIXELS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Shadows blurred by less than this many device pixels (standard deviation) are drawn at full
/// resolution, as they always were.
const FULL_RES_SIGMA: f64 = 8.0;
/// The same for a shadow the system's own graphics blur ([`System::soften`]).
const SYSTEM_FULL_RES_SIGMA: f64 = 64.0;
/// The most a shadow is drawn smaller by before its blur: a blur of 4 to 8 small pixels.
const MAX_SMALLER: u32 = 256;

/// The longest side of a pixmap.
const MAX_SIDE: u32 = 16_384;
/// What the pixmap a shadow is blurred in may have more than [`MAX_SIDE`] a side: the blur's
/// reach both ways at full resolution (under [`FULL_RES_SIGMA`]: 34 pixels) and a pixel's slack.
/// Drawn smaller, it is far under the limit.
const BLUR_ROOM: u32 = 640;

/// A whole pixel range `[lo, hi)` as `(start, length)`; `None` when empty or longer than `most`.
fn span(lo: f64, hi: f64, most: u32) -> Option<(i32, u32)> {
    if !(lo.is_finite() && hi.is_finite() && hi > lo && lo.abs() < 1e9 && hi.abs() < 1e9) {
        return None;
    }
    let len = (hi - lo) as u32;
    (1..=most).contains(&len).then_some((lo as i32, len))
}

/// The most `xf` stretches a length, in any direction (its largest singular value): how far a
/// distance in local units can reach on the pixmap.
fn stretch(xf: Affine) -> f64 {
    let c = xf.as_coeffs();
    let sum = c[0] * c[0] + c[1] * c[1] + c[2] * c[2] + c[3] * c[3];
    let det = c[0] * c[3] - c[1] * c[2];
    ((sum + (sum * sum - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt()
}

/// The drop shadow `s` cast by `outlines` (local space, drawn at `xf` into a `size` pixmap), where
/// it shows on that pixmap: the shadow's pixels and where their top-left goes. Unless it shows
/// behind the layer, it is hidden behind `cover`, which the layer paints opaque at `opacity`.
///
/// A shadow blurred widely is drawn `k` times smaller, blurred there and scaled back up: a wide
/// blur has no detail a pixel across. The small pixels line up with the shape, not with the
/// pixmap, so every render of a view (a band, a patch, the whole of it) draws the same shadow.
pub fn outline_drop_shadow(
    outlines: &[Outline],
    cover: &[Outline],
    s: &Shadow,
    xf: Affine,
    scale: f64,
    own: impl Into<System>,
    size: (u32, u32),
    opacity: f32,
) -> Option<(Pixmap, (i32, i32))> {
    let own = own.into();
    let system = own.drawing;
    let spread = if s.spread.is_finite() { s.spread } else { 0.0 };
    let sigma = (s.radius / 2.0 * scale).min(fx::MAX_SIGMA);
    let sigma = if sigma.is_finite() && sigma > 0.3 { sigma } else { 0.0 };
    // As from the layer's pixels: without a spread the offset is whole pixels (or it is marked as
    // cast from the outline: exact).
    let (dx, dy) = (s.offset.0 * scale, s.offset.1 * scale);
    let (dx, dy) = if (spread != 0.0 || s.from_outline) && dx.is_finite() && dy.is_finite() {
        (dx, dy)
    } else {
        (f64::from(whole_px(dx)), f64::from(whole_px(dy)))
    };
    let cast = Affine::translate((dx, dy)) * xf;
    // Where the shadow can show: its outlines, spread and blurred, on the pixmap (six pixels
    // round the system's softer small ones).
    let reach = (sigma * 4.0).ceil() + 2.0;
    let reach = if system { reach.max(6.0) } else { reach };
    // A spread grows the outline in local units: on the pixmap, as far as the transform
    // stretches them the most (it need not scale both ways alike).
    let px = stretch(xf);
    let grown = if px.is_finite() { (spread.abs() * px * SPREAD_MITER_LIMIT).min(MAX_SPREAD_PX) } else { 0.0 };
    let shape =
        outlines.iter().map(|(p, _)| figcraft_geom::transform_rect_bbox(cast, figcraft_geom::Shape::bounding_box(p))).reduce(|a, b| a.union(b))?;
    let shows = shape.inflate(grown + reach, grown + reach).intersect(figcraft_geom::Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1)));
    let (x0, w) = span(shows.x0.floor(), shows.x1.ceil(), MAX_SIDE)?;
    let (y0, h) = span(shows.y0.floor(), shows.y1.ceil(), MAX_SIDE)?;
    // The system's shadows are only drawn smaller where they are too wide for it to show at all.
    let full = if system { SYSTEM_FULL_RES_SIGMA } else { FULL_RES_SIGMA };
    let smaller = if sigma >= full { (2f64.powi((2.0 * sigma / full).log2().floor() as i32) as u32).clamp(1, MAX_SMALLER) } else { 1 };
    let k = f64::from(smaller);
    // The small pixmap's pixels are `k` device pixels a side, counted from the shape's origin
    // (the pixmap's own pixels when nothing is drawn smaller): those the shadow's area and
    // what blurs into it take in.
    let c = cast.as_coeffs();
    let (ax, ay) = if smaller > 1 { (c[4], c[5]) } else { (0.0, 0.0) };
    let (i0, lw) =
        span(((f64::from(x0) - reach - ax) / k).floor() - 1.0, ((f64::from(x0) + f64::from(w) + reach - ax) / k).ceil() + 1.0, MAX_SIDE + BLUR_ROOM)?;
    let (j0, lh) =
        span(((f64::from(y0) - reach - ay) / k).floor() - 1.0, ((f64::from(y0) + f64::from(h) + reach - ay) / k).ceil() + 1.0, MAX_SIDE + BLUR_ROOM)?;
    let small = Affine::new([c[0] / k, c[1] / k, c[2] / k, c[3] / k, (c[4] - ax) / k - f64::from(i0), (c[5] - ay) / k - f64::from(j0)]);
    let place = if smaller == 1 { own.at_pixel((i0, j0)) } else { system.into() };
    let step = if smaller == 1 { place.step(small, s.radius * scale) } else { Step::at(figcraft_geom::Point::ORIGIN) };
    let small = step.whole(small);
    let mut low = cast_alpha(outlines, spread, small, lw, lh, place, s.radius * scale > 0.0)?;
    let radius = (s.radius * scale).min(2.0 * fx::MAX_SIGMA);
    if system && smaller > 1 {
        fx::part_box_blur(&mut low, own.box_of(radius) / k);
    } else {
        // The larger pixels of a wide one count from the shape's own corner.
        let own = outlines.iter().map(|(p, _)| figcraft_geom::transform_rect_bbox(small, Shape::bounding_box(p))).reduce(|a, b| a.union(b))?;
        let on = place.on.map_or((0, 0), |on| on.at);
        let at = |v: f64, on: i32| (v + 1e-3).floor() as i64 + i64::from(on);
        place.starting_at((at(own.x0, on.0), at(own.y0, on.1))).soften(&mut low, radius / k);
        step.mix(&mut low);
    }
    let mut out = Pixmap::new(w, h)?;
    // The system cuts it before it takes its colour ([`cut_and_tint`]).
    let tints = fx::tints(if system { [1.0; 4] } else { color4(s.color) }, None);
    if smaller > 1 {
        // Device pixel centre → small pixel centres.
        let at = |v: i32, a: f64, first: i32| (f64::from(v) + 0.5 - a) / k - 0.5 - f64::from(first);
        fx::enlarge_alpha(&low, &mut out, (at(x0, ax, i0), at(y0, ay, j0)), 1.0 / k, &tints);
    } else {
        fx::copy_alpha(&low, &mut out, (x0 - i0, y0 - j0), &tints);
    }
    if !s.show_behind {
        let hides = cast_alpha(cover, 0.0, Affine::translate((-f64::from(x0), -f64::from(y0))) * xf, w, h, own.at_pixel((x0, y0)), false)?;
        fx::hide_behind(&mut out, &hides, &hides, opacity);
    }
    if let Some(shade) = shade(s, scale, own, Shade::Drop) {
        fx::tint(&mut out, color4(s.color), Some(shade));
    }
    Some((out, (x0, y0)))
}

#[cfg(test)]
mod hole_tests {
    use super::*;

    /// Any outline is grown once where the system draws it: no pixel along its own edge, now inside, is left short of whole, and
    /// one at the new edge has the share that covers.
    #[test]
    fn a_grown_outline_has_no_seam() {
        // An L, its sides three tenths into a pixel, grown by a half.
        let path = BezPath::from_svg("M10.3 10.3 H20.3 V20.3 H30.3 V30.3 H10.3 Z").unwrap();
        let of = |by: f64| cast_alpha(&[(path.clone(), FillRule::Winding)], by, Affine::IDENTITY, 40, 40, System::from(true), false).unwrap();
        let alpha = |p: &Pixmap, x, y| p.pixel(x, y).unwrap().alpha();
        let grown = of(0.5);
        assert!((10..30).all(|y| alpha(&grown, 10, y) == 255 && alpha(&grown, 11, y) == 255), "{}", alpha(&grown, 10, 15));
        // It ends at 9.8 and 20.8.
        assert!(alpha(&grown, 9, 15).abs_diff(51) <= 2 && alpha(&grown, 20, 15).abs_diff(204) <= 2);
        let shrunk = of(-0.5);
        assert!(alpha(&shrunk, 10, 15).abs_diff(51) <= 2 && alpha(&shrunk, 19, 15).abs_diff(204) <= 2);
    }

    /// A shape with a pointed hole grows by as much over it as beside it: the hole's point doesn't come out at the top.
    #[test]
    fn a_pointed_hole_does_not_grow_through_the_shape() {
        // A box from 40 to 160, with a triangle in it that points up, its tip 16 under the top.
        let path = BezPath::from_svg("M40 40 H160 V160 H40 Z M100 56 L77 120 L123 120 Z").unwrap();
        for rule in [FillRule::EvenOdd, FillRule::Winding] {
            let p = cast_alpha(&[(path.clone(), rule)], 20.0, Affine::IDENTITY, 200, 200, System::from(false), false).unwrap();
            let top = |x: u32| (0..200).find(|y| p.pixel(x, *y).unwrap().alpha() > 0);
            assert_eq!([60, 100, 140].map(top), [Some(20); 3], "{rule:?}");
        }
        // One of its corners the other way stays pointed: it grows into the hole.
        assert!(!is_round_hole(
            &BezPath::from_svg("M0 0 H90 V90 H0 Z M20 20 L45 40 L70 20 V70 H20 Z").unwrap(),
            FillRule::EvenOdd,
            &BezPath::from_svg("M20 20 L45 40 L70 20 V70 H20 Z").unwrap()
        ));
    }
}
