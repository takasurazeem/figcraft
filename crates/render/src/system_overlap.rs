//! What a blur or glass takes in on a page the system draws ([`figcraft_doc::Document::system_drawing`]): each layer painted
//! below it counts by itself, if its box overlaps the blurred layer's by however little, not if the two only touch. With none
//! that does, neither blur nor glass shows anything. Measured on what an app that draws with the system's graphics exports.

use figcraft_doc::{Document, EffectKind, Node, NodeId, NodeKind};
use figcraft_geom::Rect;

use crate::draw::Ctx;

/// What boxes may overlap by from rounding alone, in document units.
const HAIR: f64 = 1e-6;

/// What of an export is painted below a layer that blurs, as far as its blur or glass is concerned.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Below {
    /// Something overlaps the layer.
    pub overlaps: bool,
    /// Something doesn't, but shows in one of the pixels the layer does.
    pub beside: bool,
}

/// What an export of `ctx` paints below layer `n`. `None` where that isn't known.
pub(crate) fn below(ctx: &Ctx, n: &Node) -> Option<Below> {
    let export = ctx.export?;
    let own = figcraft_geom::transform_rect_bbox(ctx.doc.world_transform(n.id), n.local_rect());
    let (s, at) = (export.view.scale, export.view.origin);
    if !(s.is_finite() && s > 0.0 && own.is_finite()) {
        return None;
    }
    // The pixels it shows in, on the page.
    let on = |v: f64, from: f64, up: bool| {
        let v = (v - from) * s;
        (if up { (v - HAIR).ceil() } else { (v + HAIR).floor() }) / s + from
    };
    let pixels = Rect::new(on(own.x0, at.0, false), on(own.y0, at.1, false), on(own.x1, at.0, true), on(own.y1, at.1, true));
    let all = Rect::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY);
    let mut walk = Walk { doc: ctx.doc, own, pixels, until: n.id, found: Below::default() };
    export.ids.iter().any(|id| walk.ends_in(*id, all, 0)).then_some(walk.found)
}

struct Walk<'a> {
    doc: &'a Document,
    /// The box of the layer that blurs, on the page, and the pixels it shows in.
    own: Rect,
    pixels: Rect,
    until: NodeId,
    found: Below,
}

impl Walk<'_> {
    /// Takes in what layer `id` and those in it paint, as far as `clip` lets it show. Whether the layer that blurs was come to.
    fn ends_in(&mut self, id: NodeId, clip: Rect, depth: usize) -> bool {
        if id == self.until {
            return true;
        }
        let Some(n) = self.doc.node(id).filter(|n| n.visible && !(n.is_mask && !n.show_mask) && depth <= crate::MAX_EXPORT_DEPTH) else {
            return false;
        };
        let world = self.doc.world_transform(id);
        // A group casts its shadow from all in it, before any of that is drawn.
        let casts = || n.effects.iter().any(|e| e.visible && matches!(&e.kind, EffectKind::DropShadow(s) if s.color.a > 0.0));
        if paints(n) || !n.children.is_empty() && casts() {
            let shown = figcraft_geom::transform_rect_bbox(world, reach(n)).intersect(clip);
            if meets(shown, self.own) {
                self.found.overlaps = true;
            } else if meets(shown, self.pixels) {
                self.found.beside = true;
            }
        }
        if n.hides_contents() || matches!(n.kind, NodeKind::BooleanOp { .. }) {
            return false;
        }
        let clips = n.clip && n.kind.is_frame_like();
        let clip = if clips { clip.intersect(figcraft_geom::transform_rect_bbox(world, n.local_rect())) } else { clip };
        n.paint_order().any(|c| self.ends_in(c, clip, depth + 1))
    }
}

/// Whether boxes `a` and `b` overlap, by however little.
pub(crate) fn meets(a: Rect, b: Rect) -> bool {
    let shared = a.intersect(b);
    shared.width() > HAIR && shared.height() > HAIR
}

/// Whether `n` paints something of its own, if only at an opacity of 0.
fn paints(n: &Node) -> bool {
    matches!(n.kind, NodeKind::Text(_)) || n.fills.iter().any(|f| f.visible && f.show_in_export) || n.has_visible_stroke()
}

/// How far what `n` paints itself reaches, its shadows and its blur too, in its own coordinates.
fn reach(n: &Node) -> Rect {
    let edge = n.outline_reach();
    let own = n.local_rect().inflate(edge, edge);
    n.effects.iter().filter(|e| e.visible).fold(own, |r, e| match &e.kind {
        EffectKind::DropShadow(s) => {
            let by = (s.spread + s.radius).max(0.0);
            r.union(n.local_rect().inflate(by, by) + figcraft_geom::kurbo::Vec2::new(s.offset.0, s.offset.1))
        }
        EffectKind::LayerBlur(b) => r.union(own.inflate(b.max_radius(), b.max_radius())),
        _ => r,
    })
}
