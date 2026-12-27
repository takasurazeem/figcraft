//! Shadows of a small blur radius on a page drawn as the system draws
//! ([`Document::system_drawing`]): softer than half the radius.

use figcraft_color::{Color, Paint};
use figcraft_doc::{Document, Effect, EffectKind, NodeKind, Shadow};

use crate::{Options, View, render_view, render_view_single};

/// The alpha a black shadow of `radius` leaves on the six pixels across the edge of a big white
/// box, from inside to outside of what casts it. `inner`: an inner shadow along its left side (the
/// box is outside then); otherwise a drop shadow past its right side.
fn across_edge(system: bool, radius: f64, inner: bool, fill: f32) -> [f64; 6] {
    let mut d = Document::new("small shadows");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = system;
    }
    // Wide enough that the shadow of one side ends before the other.
    let side = 30.0_f64.max(radius * 5.0);
    let id = d.create(page, NodeKind::Rectangle, "Box", 10.0, 10.0, side, side).unwrap();
    let n = d.get_mut(id).unwrap();
    n.fills = vec![Paint::solid(Color::WHITE)];
    n.fills[0].opacity = fill;
    // Its edge lies ten pixels from the box's.
    let s = Shadow { color: Color::BLACK, offset: (10.0, 0.0), radius, spread: 0.0, ..Shadow::default() };
    let kind = if inner { EffectKind::InnerShadow(s) } else { EffectKind::DropShadow(s) };
    n.effects = vec![Effect { kind, visible: true }];
    let opts = Options { background: Some(Color::WHITE), ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: side as u32 + 30, height: side as u32 + 20 }, &opts).unwrap();
    let edge = if inner { 20 } else { side as u32 + 20 };
    std::array::from_fn(|i| 1.0 - f64::from(pix.pixel(edge - 3 + i as u32, 10 + side as u32 / 2).unwrap().red()) / 255.0)
}

/// A step averaged three times over a box `width` pixels wide, whose end pixels count in part: the
/// six pixels round it.
fn step(width: f64) -> [f64; 6] {
    let side = (width - 1.0) / 2.0;
    let (whole, part) = (side.floor() as i64, side.fract());
    let mut line: Vec<f64> = (0..400).map(|i| if i < 200 { 1.0 } else { 0.0 }).collect();
    for _ in 0..3 {
        let at = |i: i64| line[i.clamp(0, 399) as usize];
        line =
            (0..400).map(|i| ((-whole..=whole).map(|k| at(i + k)).sum::<f64>() + part * (at(i - whole - 1) + at(i + whole + 1))) / width).collect();
    }
    std::array::from_fn(|i| line[197 + i])
}

/// A shadow softer than its radius shows further out than one that isn't: a shape just past the
/// edge of what is drawn still casts it there, and one cast from a layer's pixels isn't cut.
#[test]
fn the_tail_of_a_small_shadow_is_not_cut() {
    let mut d = Document::new("tail");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let kind = EffectKind::DropShadow(Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius: 0.25, spread: 0.0, ..Shadow::default() });
    let group = d.create(page, NodeKind::Group, "Group", 10.0, 10.0, 30.0, 30.0).unwrap();
    let id = d.create(group, NodeKind::Rectangle, "Box", 0.0, 0.0, 30.0, 30.0).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint::solid(Color::WHITE)];
    let alpha = |d: &Document, x: f64| {
        let v = View { origin: (x, 20.0), scale: 1.0, width: 1, height: 1 };
        render_view(d, page, &v, &Options { background: Some(Color::TRANSPARENT), ..Default::default() }).unwrap().pixel(0, 0).unwrap().alpha()
    };
    for on in [id, group] {
        d.get_mut(on).unwrap().effects = vec![Effect { kind: kind.clone(), visible: true }];
        let whole = View { origin: (0.0, 0.0), scale: 1.0, width: 50, height: 50 };
        let all = render_view(&d, page, &whole, &Options { background: Some(Color::TRANSPARENT), ..Default::default() }).unwrap();
        // The pixels right of the box's right side, at 40.
        let tail: Vec<u8> = (40..43).map(|x| all.pixel(x, 20).unwrap().alpha()).collect();
        assert!(tail[1] >= 5, "{tail:?}");
        for (x, a) in (40..43).zip(&tail) {
            assert_eq!(alpha(&d, f64::from(x)), *a, "drawn by itself, {x} pixels in");
        }
        d.get_mut(on).unwrap().effects.clear();
    }
}

/// A child's small shadow that shows past its frame's edge is in the shadow the frame casts, as
/// it is in one cast from the frame's pixels.
#[test]
fn the_tail_of_a_childs_small_shadow_casts_the_frames_shadow_too() {
    let mut d = Document::new("child");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let card = d.create(page, NodeKind::Frame, "Card", 10.0, 10.0, 30.0, 30.0).unwrap();
    let child = d.create(card, NodeKind::Rectangle, "Child", 5.0, 5.0, 24.5, 10.0).unwrap();
    let shadow = |x: f64, radius: f64| {
        let s = Shadow { color: Color::BLACK, offset: (x, 0.0), radius, spread: 0.0, ..Shadow::default() };
        vec![Effect { kind: EffectKind::DropShadow(s), visible: true }]
    };
    let n = d.get_mut(card).unwrap();
    (n.fills, n.clip, n.effects) = (vec![Paint::solid(Color::WHITE)], false, shadow(30.0, 0.0));
    let n = d.get_mut(child).unwrap();
    // Counted by its bounds, the child's shadow ends a tenth of a unit inside the card.
    (n.fills, n.effects) = (vec![Paint::solid(Color::WHITE)], shadow(0.0, 0.25));
    let v = |scale: f64| View { origin: (0.0, 0.0), scale, width: (90.0 * scale) as u32, height: (50.0 * scale) as u32 };
    let opts = Options { background: Some(Color::TRANSPARENT), ..Default::default() };
    for scale in [1.0, 0.5, 2.0] {
        let new = render_view_single(&d, page, &v(scale), &opts).unwrap();
        crate::shadow::FROM_PIXELS.with(|f| f.set(true));
        let pixels = render_view_single(&d, page, &v(scale), &opts);
        crate::shadow::FROM_PIXELS.with(|f| f.set(false));
        // Past the card's shadow, which ends at 70, on the child's middle.
        let at = |p: &tiny_skia::Pixmap| p.pixel((70.0 * scale) as u32, (20.0 * scale) as u32).unwrap().alpha();
        let pixels = pixels.unwrap();
        let off = new.data().iter().zip(pixels.data()).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(at(&new) > 0 && off <= Some(2), "scale {scale}: {} {off:?}", at(&new));
    }
}

/// A shadow is averaged three times each way over one box. The radii, and the width of the box
/// measured on black shadows in the source app's exports at each.
#[test]
fn shadows_are_as_soft_as_the_systems() {
    for (radius, width) in [(1.0, 1.4), (2.0, 1.6), (4.0, 3.05), (10.0, 9.87), (30.0, 26.62)] {
        let want = step(width);
        // An opaque box's shadow is drawn from its outline, a translucent one's from its pixels.
        for fill in [1.0, 0.999] {
            let got = across_edge(true, radius, false, fill);
            let off = got.iter().zip(want).map(|(g, w)| (g - w).abs()).fold(0.0, f64::max);
            assert!(off < 0.02, "radius {radius}, fill {fill}: {got:.2?}, want {want:.2?}");
        }
    }
    // Without a radius the edge is sharp, and on another page a radius of 1 is hardly soft.
    assert_eq!(across_edge(true, 0.0, false, 1.0), [1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
    let other = across_edge(false, 1.0, false, 1.0);
    assert!(other[1] > 0.99, "{other:?}");
}

/// An inner shadow is cast by a frame round the shape no wider than its radius, so at the shape's
/// edge a soft one is a little fainter than one cast from everything outside.
#[test]
fn an_inner_shadow_is_cast_from_a_narrow_frame() {
    let at_edge = |system| {
        let mut d = Document::new("inner");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = system;
        }
        let id = d.create(page, NodeKind::Rectangle, "Box", 0.0, 0.0, 200.0, 200.0).unwrap();
        let s = Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius: 30.0, spread: 0.0, ..Shadow::default() };
        d.get_mut(id).unwrap().effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: true }];
        d.get_mut(id).unwrap().fills = vec![Paint::solid(Color::WHITE)];
        let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 200, height: 200 }, &Options::default()).unwrap();
        255 - pix.pixel(0, 100).unwrap().red()
    };
    let (system, other) = (at_edge(true), at_edge(false));
    assert!(system < other && other - system < 12, "{system} and {other}");
}

/// A few pixels of a shadow, which an export can be left with at the edge of its page, are as faint as they
/// are on a large picture.
#[test]
fn a_wide_shadow_is_as_faint_on_few_pixels() {
    let middle = |side: u32| {
        let mut p = crate::Pixmap::new(side, side).unwrap();
        let at = side / 2;
        let px = p.data_mut().as_chunks_mut::<4>().0;
        px[(at * side + at) as usize] = [255; 4];
        crate::fx::part_box_blur(&mut p, 5.4);
        p.pixel(at, at).unwrap().alpha()
    };
    assert_eq!(middle(1), middle(41));
}

/// A shadow's colour becomes whole levels before it takes its share: to the nearest where it is sharp, cut where it is
/// blurred, and an inner shadow's comes back from linear light a hair short of some.
#[test]
fn a_shadows_colour_is_in_whole_levels() {
    use crate::fx::{Shade, tints};
    let level = |grey: f32, alpha: f32, shade| tints([grey, grey, grey, alpha], Some(shade))[255];
    assert_eq!([Shade::Sharp, Shade::Drop, Shade::Inner].map(|s| level(0.9, 1.0, s)[0]), [230, 229, 229]);
    assert_eq!([Shade::Sharp, Shade::Drop, Shade::Inner].map(|s| level(0.2, 1.0, s)[0]), [51, 51, 50]);
    assert_eq!([Shade::Sharp, Shade::Drop, Shade::Inner].map(|s| level(64.0 / 255.0, 1.0, s)[0]), [64; 3]);
    // Cut once, with its alpha.
    assert_eq!(level(0.4, 115.0 / 255.0, Shade::Drop), [46, 46, 46, 115]);
}

/// The system cuts a shadow to where it shows before it colours it: half of half a pixel is a quarter, and has a
/// quarter of the colour.
#[test]
fn a_shadow_is_cut_before_it_is_coloured() {
    let mut d = Document::new("cut");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let frame = d.create(page, NodeKind::Frame, "Frame", 0.0, 0.0, 40.0, 40.0).unwrap();
    d.get_mut(frame).unwrap().fills.clear();
    let id = d.create(frame, NodeKind::Rectangle, "Box", 10.0, 10.0, 20.0, 20.0).unwrap();
    let n = d.get_mut(id).unwrap();
    n.fills = vec![Paint::solid(Color::BLACK)];
    n.fills[0].opacity = 0.3;
    let grey = Color::new(0.85, 0.85, 0.85, 1.0);
    let ring = Shadow { color: grey, offset: (0.0, 0.0), radius: 0.0, spread: 0.5, from_outline: true, ..Shadow::default() };
    n.effects = vec![Effect { kind: EffectKind::DropShadow(ring), visible: true }];
    let pix = crate::render_node(&d, frame, 1.0).unwrap();
    // 217 levels at 64/255, not half of the 109 that half a pixel has.
    let px = pix.pixel(20, 9).unwrap();
    assert_eq!((px.red(), px.alpha()), (54, 64));
}

/// With a fill that blends by a mode of its own it colours the shadow first, and cuts that.
#[test]
fn a_shadow_is_coloured_before_it_is_cut_under_a_fill_that_blends() {
    let edge = |blend: figcraft_doc::color::BlendMode| {
        let mut d = Document::new("cut");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let frame = d.create(page, NodeKind::Frame, "Frame", 0.0, 0.0, 60.0, 60.0).unwrap();
        d.get_mut(frame).unwrap().fills.clear();
        let id = d.create(frame, NodeKind::Rectangle, "Box", 20.3, 20.3, 20.4, 20.4).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills = vec![Paint::solid(Color::BLACK)];
        (n.fills[0].opacity, n.fills[0].blend) = (0.0, blend);
        let cast = Shadow { color: Color::new(0.0, 0.0, 0.0, 0.1), offset: (0.0, 2.0), radius: 8.0, from_outline: true, ..Shadow::default() };
        n.effects = vec![Effect { kind: EffectKind::DropShadow(cast), visible: true }];
        let pix = crate::render_node(&d, frame, 1.0).unwrap();
        (0..60).map(|y| pix.pixel(20, y).unwrap().alpha()).collect::<Vec<_>>()
    };
    let (plain, blends) = (edge(figcraft_doc::color::BlendMode::Normal), edge(figcraft_doc::color::BlendMode::PlusLighter));
    // A level apart here and there, each a share cut to a whole one of its own.
    assert!(plain != blends && plain.iter().zip(&blends).all(|(a, b)| a.abs_diff(*b) <= 1), "{plain:?} {blends:?}");
}

/// The green of the pixel that the left side of a white frame crosses in the middle, half way down, with a sharp black
/// inner shadow a pixel down.
fn beside_a_shadow_that_moves_down(clip: bool, shadow: bool) -> u8 {
    let mut d = Document::new("framed");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let id = d.create(page, NodeKind::Frame, "Frame", 4.5, 4.0, 20.0, 16.0).unwrap();
    let n = d.get_mut(id).unwrap();
    (n.fills, n.clip) = (vec![Paint::solid(Color::WHITE)], clip);
    let s = Shadow { color: Color::BLACK, offset: (0.0, 1.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
    n.effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: shadow }];
    let opts = Options { background: Some(Color::WHITE), lod: false, ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 32, height: 24 }, &opts).unwrap();
    pix.pixel(4, 12).unwrap().green()
}

/// A sharp shadow comes from no further out at a side than it moves that way: one that only moves down leaves the upright
/// sides alone, also where they cross a pixel.
#[test]
fn an_inner_shadow_that_moves_down_leaves_a_frames_sides() {
    for clip in [true, false] {
        assert_eq!(beside_a_shadow_that_moves_down(clip, true), beside_a_shadow_that_moves_down(clip, false), "{clip}");
    }
}

/// A shadow that is narrower than what casts it leaves a strip of the shape's edge free, where it shows through a
/// translucent fill. An instance without its symbol's fills hides it there as well.
#[test]
fn an_instance_without_fills_hides_its_shadow() {
    let edge = |instance: bool| {
        let mut d = Document::new("unfilled");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let id = d.create(page, NodeKind::Frame, "Frame", 10.0, 10.0, 30.0, 30.0).unwrap();
        let n = d.get_mut(id).unwrap();
        if instance {
            n.kind = NodeKind::Instance { component: id, props: Default::default() };
        }
        n.fills = vec![Paint { opacity: 0.0, ..Paint::solid(Color::WHITE) }];
        let s = Shadow { color: Color::BLACK, offset: (2.0, 0.0), radius: 0.0, spread: -1.0, from_outline: true, ..Shadow::default() };
        let blur = EffectKind::BackgroundBlur(figcraft_doc::Blur::uniform(2.0));
        n.effects = [EffectKind::DropShadow(s), blur].map(|kind| Effect { kind, visible: true }).to_vec();
        let opts = Options { background: Some(Color::TRANSPARENT), lod: false, ..Default::default() };
        let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 50, height: 50 }, &opts).unwrap();
        // Past the right side, and all the pixels inside.
        let inside = (10..40).flat_map(|y| (10..40).map(move |x| (x, y))).map(|(x, y)| u32::from(pix.pixel(x, y).unwrap().alpha())).sum::<u32>();
        (pix.pixel(40, 25).unwrap().alpha(), inside)
    };
    assert_eq!(edge(true), (255, 0));
    assert_eq!(edge(false).0, 255);
}

/// Inner shadows in blend modes of their own reach what lies under a shape without a fill.
#[test]
fn inner_shadows_of_a_shape_without_a_fill_blend() {
    let at = |blend| {
        let mut d = Document::new("bare");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let grey = Color::new(0.4, 0.4, 0.4, 1.0);
        for (name, fills) in [("Under", vec![Paint::solid(grey)]), ("Shape", vec![])] {
            let id = d.create(page, NodeKind::Rectangle, name, 0.0, 0.0, 30.0, 30.0).unwrap();
            d.get_mut(id).unwrap().fills = fills;
            if name == "Shape" {
                let s = Shadow { color: grey, offset: (0.0, 10.0), radius: 0.0, spread: 0.0, blend, ..Shadow::default() };
                d.get_mut(id).unwrap().effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: true }];
            }
        }
        let opts = Options { lod: false, ..Default::default() };
        render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 30, height: 30 }, &opts).unwrap().pixel(15, 5).unwrap().red()
    };
    assert_eq!((at(figcraft_color::BlendMode::Normal), at(figcraft_color::BlendMode::PlusLighter)), (102, 204));
}

/// An instance without its symbol's fills lies over its shadows as one picture: where its edge covers half a pixel, half of
/// what its glass and inner shadows come to shows, however strong those are.
#[test]
fn an_instance_without_fills_is_cut_once() {
    let mut d = Document::new("once");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let id = d.create(page, NodeKind::Frame, "Frame", 10.5, 10.0, 30.0, 30.0).unwrap();
    let n = d.get_mut(id).unwrap();
    n.kind = NodeKind::Instance { component: id, props: Default::default() };
    n.fills = vec![Paint { opacity: 0.0, ..Paint::solid(Color::WHITE) }];
    let light = |x: f64| Shadow {
        color: Color::WHITE,
        offset: (x, 0.0),
        radius: 0.0,
        spread: 0.0,
        blend: figcraft_color::BlendMode::PlusLighter,
        ..Shadow::default()
    };
    let glass = figcraft_doc::Glass { pull: true, light_intensity: 0.0, ..figcraft_doc::Glass::default() };
    // Far off: only what the layer itself comes to counts at its left side.
    let cast = Shadow { color: Color::BLACK, offset: (25.0, 0.0), radius: 0.0, spread: 0.0, from_outline: true, ..Shadow::default() };
    let effects = [EffectKind::DropShadow(cast), EffectKind::Glass(glass), EffectKind::InnerShadow(light(3.0)), EffectKind::InnerShadow(light(4.0))];
    n.effects = effects.map(|kind| Effect { kind, visible: true }).to_vec();
    let opts = Options { background: Some(Color::TRANSPARENT), lod: false, ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 80, height: 50 }, &opts).unwrap();
    let side = pix.pixel(10, 25).unwrap().alpha();
    assert!(side.abs_diff(128) <= 2 && pix.pixel(12, 25).unwrap().alpha() == 255, "{side}");
}

/// How dark the first and the last row are of a white frame that clips, from `top`, `tall` pixels high, with a sharp black inner shadow
/// a pixel further down.
fn sharp_rows(top: f64, tall: f64) -> [f64; 2] {
    let mut d = Document::new("sharp");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let id = d.create(page, NodeKind::Frame, "Box", 4.0, top, 20.0, tall).unwrap();
    let n = d.get_mut(id).unwrap();
    (n.fills, n.clip) = (vec![Paint::solid(Color::WHITE)], true);
    let s = Shadow { color: Color::BLACK, offset: (0.0, 1.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
    n.effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: true }];
    let opts = Options { background: Some(Color::WHITE), ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 30, height: 40 }, &opts).unwrap();
    let at = |y: f64| 1.0 - f64::from(pix.pixel(14, y as u32).unwrap().red()) / 255.0;
    [at(top.floor()), at((top + tall).ceil() - 1.0)]
}

/// It lies where only one of the box and its copy a pixel further down does: at both ends of one that starts within a
/// pixel, and at the first alone of one that only ends within one.
#[test]
fn a_sharp_inner_shadow_shows_at_both_ends() {
    for (top, tall, want) in [(4.0, 20.0, [1.0, 0.0]), (4.25, 20.0, [0.5625, 0.1875]), (4.0, 20.5, [1.0, 0.0])] {
        let got = sharp_rows(top, tall);
        assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01), "{top}, {tall}: {got:?}, not {want:?}");
    }
}

/// A group's shadow shows through what the group holds.
#[test]
fn a_groups_shadow_shows_through_it() {
    let mut d = Document::new("group");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let group = d.create(page, NodeKind::Group, "Group", 4.0, 4.0, 20.0, 20.0).unwrap();
    let s = Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
    d.get_mut(group).unwrap().effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: true }];
    let id = d.create(group, NodeKind::Rectangle, "Box", 0.0, 0.0, 20.0, 20.0).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint { opacity: 0.4, ..Paint::solid(Color::WHITE) }];
    let opts = Options { background: Some(Color::WHITE), ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 30, height: 30 }, &opts).unwrap();
    let got = 1.0 - f64::from(pix.pixel(14, 14).unwrap().red()) / 255.0;
    // A shadow of 0.4 under white of 0.4.
    assert!((got - 0.24).abs() < 0.01, "{got}");
}

/// The red, green and blue in the middle of a light that adds up over blue, in a frame that casts a shadow and has `fills`.
fn light_in_a_shadowed_frame(shadow: bool, fills: Vec<Paint>) -> [u8; 3] {
    let mut d = Document::new("apart");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    let board = d.create(page, NodeKind::Frame, "Board", 0.0, 0.0, 40.0, 40.0).unwrap();
    d.get_mut(board).unwrap().fills = vec![Paint::solid(Color::new(0.0, 0.0, 0.8, 1.0))];
    let group = d.create(board, NodeKind::Frame, "Group", 10.0, 10.0, 20.0, 20.0).unwrap();
    let n = d.get_mut(group).unwrap();
    // It falls beside the light.
    let s = Shadow { color: Color::BLACK, offset: (0.0, 25.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
    (n.fills, n.clip) = (fills, false);
    n.effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: shadow }];
    let id = d.create(group, NodeKind::Rectangle, "Light", 0.0, 0.0, 20.0, 20.0).unwrap();
    d.get_mut(id).unwrap().fills =
        vec![Paint { opacity: 0.5, blend: figcraft_color::BlendMode::PlusLighter, ..Paint::solid(Color::new(0.0, 0.0, 1.0, 1.0)) }];
    let p = crate::render_node(&d, board, 1.0).unwrap().pixel(20, 20).unwrap();
    [p.red(), p.green(), p.blue()]
}

/// A group with a shadow is finished before it is laid down: what adds up in it doesn't with what is under it. One with a
/// fill, at 0% too, is drawn as any frame.
#[test]
fn a_group_with_a_shadow_is_finished_on_its_own() {
    let near = |got: [u8; 3], blue: u8| got[2].abs_diff(blue) <= 1;
    assert!(near(light_in_a_shadowed_frame(false, vec![]), 255));
    assert!(near(light_in_a_shadowed_frame(true, vec![]), 230), "half of 1 over half of 0.8");
    let clear = vec![Paint { opacity: 0.0, ..Paint::solid(Color::WHITE) }];
    assert!(near(light_in_a_shadowed_frame(true, clear), 255));
}

/// What casts an inner shadow ends the blur's radius outside of the box, however far the shadow moves: at the edge it comes from
/// it is lighter, and past the far end nothing casts it. One that grows the shape has no end.
#[test]
fn what_casts_an_inner_shadow_ends() {
    let rows = |offset: f64, spread: f64| {
        let mut d = Document::new("caster");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let id = d.create(page, NodeKind::Rectangle, "Box", 40.0, 10.0, 80.0, 120.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills = vec![Paint::solid(Color::WHITE)];
        let s = Shadow { color: Color::BLACK, offset: (0.0, offset), radius: 10.0, spread, ..Shadow::default() };
        n.effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: true }];
        let opts = Options { background: Some(Color::WHITE), ..Default::default() };
        let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 160, height: 140 }, &opts).unwrap();
        [10, 129].map(|y| pix.pixel(80, y).unwrap().red())
    };
    let [first, last] = rows(20.0, 0.0);
    assert!((3..=6).contains(&first) && last == 255, "{first}, {last}");
    assert_eq!(rows(40.0, -20.0)[0], 0);
}

/// Past a radius of about sixty pixels a shadow is blurred at half the size: along an edge its levels go down by little within a pair of
/// pixels and by more between two, and the pairs count from the corner of the box.
#[test]
fn a_wide_shadow_is_blurred_at_half_the_size() {
    let steps = |radius: f64, left: f64| {
        let mut d = Document::new("wide");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let board = d.create(page, NodeKind::Frame, "Board", 0.0, 0.0, 280.0, 40.0).unwrap();
        let n = d.get_mut(board).unwrap();
        (n.fills, n.clip) = (vec![Paint::solid(Color::WHITE)], true);
        let id = d.create(board, NodeKind::Rectangle, "Box", left, -300.0, 440.0, 900.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills = vec![Paint::solid(Color::BLACK)];
        let s = Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius, spread: 0.0, ..Shadow::default() };
        n.effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: true }];
        let p = crate::render_node(&d, board, 1.0).unwrap();
        let at = |x: u32| i32::from(p.pixel(x, 20).unwrap().red());
        // Within pairs that start on even pixels, and between them.
        [150, 151].map(|from| (0..15).map(|i| at(from + 2 * i + 1) - at(from + 2 * i)).sum::<i32>())
    };
    let [within, between] = steps(100.0, -300.0);
    assert!(between > 2 * within, "{within}, {between}");
    let [between, within] = steps(100.0, -301.0);
    assert!(between > 2 * within, "from an odd pixel: {within}, {between}");
    let [within, between] = steps(60.0, -300.0);
    assert!((between - within).abs() < 8, "{within}, {between}");
}
