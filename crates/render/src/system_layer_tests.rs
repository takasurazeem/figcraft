//! How layers, masks and shadows add up on a page drawn as the system draws ([`Document::system_drawing`]).

use figcraft_color::{Color, Paint};
use figcraft_doc::{Document, Effect, EffectKind, MaskType, NodeId, NodeKind, Shadow};
use tiny_skia::Pixmap;

use crate::{Options, View, render_view};

fn page() -> (Document, NodeId) {
    let mut d = Document::new("layers");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    (d, page)
}

fn shape(d: &mut Document, parent: NodeId, kind: NodeKind, [x, y, w, h]: [f64; 4], color: Color) -> NodeId {
    let id = d.create(parent, kind, "Shape", x, y, w, h).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint::solid(color)];
    id
}

fn drawn(d: &Document, page: NodeId) -> Pixmap {
    let view = View { origin: (0.0, 0.0), scale: 1.0, width: 60, height: 60 };
    render_view(d, page, &view, &Options { background: Some(Color::TRANSPARENT), ..Default::default() }).unwrap()
}

const PLUM: Color = Color { r: 103.0 / 255.0, g: 80.0 / 255.0, b: 164.0 / 255.0, a: 1.0 };

fn oval() -> NodeKind {
    NodeKind::Ellipse { start: 0.0, sweep: std::f64::consts::TAU, inner: 0.0 }
}

/// A faded group that shows one layer comes out as that layer faded by itself, though it also holds one that
/// paints nothing and an outline that masks. With two layers it is a group.
#[test]
fn a_faded_group_of_one_layer_fades_the_layer() {
    let (mut d, page) = page();
    let own = shape(&mut d, page, oval(), [7.0, 9.0, 40.0, 40.0], PLUM);
    d.get_mut(own).unwrap().opacity = 0.16;
    let alone = drawn(&d, page);

    let grouped = |more: bool| {
        let (mut d, page) = self::page();
        let group = d.create(page, NodeKind::Group, "Group", 7.0, 9.0, 40.0, 40.0).unwrap();
        d.get_mut(group).unwrap().opacity = 0.16;
        let spacer = shape(&mut d, group, NodeKind::Rectangle, [0.0, 0.0, 40.0, 40.0], Color::BLACK);
        d.get_mut(spacer).unwrap().fills[0].visible = more;
        let mask = shape(&mut d, group, NodeKind::Rectangle, [-5.0, -5.0, 50.0, 50.0], Color::BLACK);
        let mask = d.get_mut(mask).unwrap();
        (mask.is_mask, mask.mask_type) = (true, MaskType::Vector);
        mask.fills[0].visible = false;
        shape(&mut d, group, oval(), [0.0, 0.0, 40.0, 40.0], PLUM);
        drawn(&d, page)
    };
    assert!(alone.pixel(27, 29).unwrap().alpha() == 41);
    assert!(grouped(false).data() == alone.data());
    assert!(grouped(true).data() != alone.data());
}

/// A layer drawn on its own fades by a whole level: 0.12 is 31 of 255.
#[test]
fn a_layer_fades_by_whole_levels() {
    let (mut d, page) = page();
    let grey = Color { r: 79.0 / 255.0, g: 79.0 / 255.0, b: 79.0 / 255.0, a: 1.0 };
    let id = shape(&mut d, page, NodeKind::Rectangle, [10.0, 10.0, 30.0, 30.0], grey);
    let n = d.get_mut(id).unwrap();
    n.opacity = 0.12;
    n.strokes = vec![Paint::solid(Color::WHITE)];
    n.stroke.weight = 2.0;
    let px = drawn(&d, page).pixel(25, 25).unwrap();
    assert_eq!((px.alpha(), px.red()), (31, 10)); // 79 × 31 / 255, where 79 × 0.12 is 9.5.
}

/// A mask that also shows, and what it masks, are cut by its outline once: along it no more shows than of the
/// mask alone.
#[test]
fn a_shown_mask_is_cut_together_with_what_it_masks() {
    let corners = |with: bool| {
        let (mut d, page) = page();
        let group = d.create(page, NodeKind::Group, "Group", 0.0, 0.0, 60.0, 60.0).unwrap();
        for mask in [false, true] {
            let id = shape(&mut d, group, NodeKind::Rectangle, [5.0, 5.0, 50.0, 50.0], Color::WHITE);
            let n = d.get_mut(id).unwrap();
            n.corners.radii = [12.0; 4];
            (n.is_mask, n.mask_type) = (mask, MaskType::Vector);
        }
        if with {
            shape(&mut d, group, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], PLUM);
        }
        drawn(&d, page)
    };
    let (plain, over) = (corners(false), corners(true));
    let alpha = |p: &Pixmap| p.pixels().iter().map(|p| p.alpha()).collect::<Vec<_>>();
    assert!(alpha(&plain).iter().any(|a| (1..255).contains(a)));
    let off: Vec<_> = alpha(&plain).into_iter().zip(alpha(&over)).enumerate().filter(|(_, (a, b))| a != b).collect();
    assert!(off.is_empty(), "{:?}", off.iter().take(8).collect::<Vec<_>>());
    assert_eq!(over.pixel(30, 30).unwrap().red(), 103);
}

/// A shadow blurs in whole levels, to the nearest at each pass: a black one of radius 2 crosses a straight edge in
/// these (as measured on such an export).
#[test]
fn a_shadow_crosses_an_edge_in_whole_levels() {
    let (mut d, page) = page();
    let id = shape(&mut d, page, NodeKind::Rectangle, [-80.0, 0.0, 60.0, 60.0], Color::WHITE);
    let s = Shadow { color: Color::BLACK, offset: (50.0, 0.0), radius: 2.0, spread: 0.0, from_outline: true, ..Shadow::default() };
    d.get_mut(id).unwrap().effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: true }];
    let p = drawn(&d, page);
    let across: Vec<u8> = (26..36).map(|x| p.pixel(x, 30).unwrap().alpha()).collect();
    assert_eq!(across, [255, 253, 236, 175, 80, 19, 2, 0, 0, 0]);
}

/// A blur in a group with a blend mode of its own sees the page as one outside does. Covered by an opaque fill, nothing of it
/// shows, not even where the edge cuts a pixel.
#[test]
fn a_blur_in_a_blended_group_shows_the_page_unless_it_is_covered() {
    let shown = |radius: f64, covered: bool| {
        let (mut d, page) = page();
        let blue = Color { r: 0.1, g: 0.1, b: 0.4, a: 1.0 };
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], blue);
        let group = d.create(page, NodeKind::Group, "Group", 0.0, 0.0, 60.0, 60.0).unwrap();
        d.get_mut(group).unwrap().blend = figcraft_color::BlendMode::PlusLighter;
        let id = shape(&mut d, group, NodeKind::Rectangle, [10.5, 10.0, 40.0, 40.0], Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 });
        let n = d.get_mut(id).unwrap();
        if !covered {
            n.fills.clear();
        }
        n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(figcraft_doc::Blur::uniform(radius)), visible: true }];
        let pix = crate::render_node(&d, page, 1.0).unwrap();
        [10, 30].map(|x| pix.pixel(x, 30).map(|p| (p.red(), p.blue())).unwrap())
    };
    // At full size and at half.
    for radius in [8.0, 24.0] {
        assert_eq!(shown(radius, false)[1], (52, 204), "{radius}: the page twice");
        // Half of the fill's grey on the page, and no more blue than that.
        let [(red, blue), inside] = shown(radius, true);
        assert_eq!(inside, (77, 153), "{radius}");
        assert_eq!(blue - 102, red - 26, "{radius}: only grey is added");
    }
}

/// A border that adds up no further than white takes its share of a pixel before it does: over half a pixel's worth of
/// alpha, half a pixel of it makes a whole one.
#[test]
fn a_border_that_adds_up_is_cut_first() {
    let (mut d, page) = page();
    let half = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.5 };
    shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], half);
    let id = shape(&mut d, page, NodeKind::Rectangle, [10.5, 10.0, 40.0, 40.0], half);
    let n = d.get_mut(id).unwrap();
    n.fills.clear();
    n.strokes = vec![Paint::solid(Color::WHITE)];
    n.strokes[0].blend = figcraft_color::BlendMode::PlusDarker;
    (n.stroke.weight, n.stroke.align) = (2.0, figcraft_doc::StrokeAlign::Inside);
    let alpha = drawn(&d, page).pixel(10, 30).unwrap().alpha();
    assert!(alpha >= 254, "{alpha}, where covering half of it with the whole would leave 191");
}

/// A frame that clips is finished on its own if only its inner shadows blend, unless a fill of its own does, even one that
/// isn't exported: a shadow that adds light then lies on nothing, and shows as it is.
#[test]
fn a_clipping_frame_with_a_blended_inner_shadow_is_finished_on_its_own() {
    let shown = |fill: Option<bool>| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 });
        let id = d.create(page, NodeKind::Frame, "Frame", 10.0, 10.0, 40.0, 40.0).unwrap();
        let grey = Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 };
        let light =
            Shadow { color: grey, offset: (0.0, 4.0), radius: 0.0, spread: 0.0, blend: figcraft_color::BlendMode::PlusLighter, ..Shadow::default() };
        let n = d.get_mut(id).unwrap();
        n.clip = true;
        n.fills.clear();
        if let Some(exported) = fill {
            n.fills = vec![Paint { blend: figcraft_color::BlendMode::Screen, show_in_export: exported, opacity: 0.0, ..Paint::solid(Color::BLACK) }];
        }
        n.effects = vec![Effect { kind: EffectKind::InnerShadow(light), visible: true }];
        shape(&mut d, id, NodeKind::Rectangle, [10.0, 20.0, 10.0, 10.0], Color::BLACK);
        crate::render_node(&d, page, 1.0).unwrap().pixel(30, 12).unwrap().red()
    };
    assert_eq!(shown(None), 51);
    assert_eq!(shown(Some(false)), 179, "a fill that blends keeps it open");
}

/// On a glass with light, the inner shadows of a frame come to one layer first, whose edge cuts it once; a shape's go on the glass
/// one by one, and a black one that screens leaves it as it is.
#[test]
fn a_lit_glass_frame_puts_its_inner_shadows_together() {
    let shown = |kind: NodeKind| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 });
        let id = d.create(page, kind, "Glass", 10.0, 10.0, 40.0, 40.0).unwrap();
        let black = Shadow { color: Color::BLACK, offset: (0.0, 6.0), radius: 0.0, blend: figcraft_color::BlendMode::Screen, ..Shadow::default() };
        let glass = figcraft_doc::Glass { pull: true, frost: 0.0, refraction: 0.0, ..figcraft_doc::Glass::default() };
        let n = d.get_mut(id).unwrap();
        n.fills.clear();
        n.effects = [EffectKind::InnerShadow(black), EffectKind::Glass(glass)].map(|kind| Effect { kind, visible: true }).into();
        drawn(&d, page).pixel(30, 13).unwrap().red()
    };
    assert!(shown(NodeKind::Rectangle) > 100, "{}", shown(NodeKind::Rectangle));
    assert_eq!(shown(NodeKind::Frame), 0);
}

/// In a clipping frame whose fill blends, what a layer adds up is cut by the edge before that, with a blurred backdrop under it
/// and inner shadows on the frame as without: two thirds of a pixel of white on it make it white.
#[test]
fn what_adds_up_over_a_fill_that_blends_is_cut_first() {
    let shown = |blurs: bool, shadowed: bool| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color { r: 0.6, g: 0.6, b: 0.6, a: 1.0 });
        let frame = d.create(page, NodeKind::Frame, "Frame", 10.0 + 1.0 / 3.0, 10.0, 40.0, 40.0).unwrap();
        let n = d.get_mut(frame).unwrap();
        n.clip = true;
        n.fills = vec![Paint { blend: figcraft_color::BlendMode::Luminosity, opacity: 0.1, ..Paint::solid(Color::WHITE) }];
        if shadowed {
            // One that doesn't reach the left side.
            let light =
                Shadow { color: Color::BLACK, offset: (0.0, 4.0), radius: 0.0, blend: figcraft_color::BlendMode::PlusLighter, ..Shadow::default() };
            n.effects = vec![Effect { kind: EffectKind::InnerShadow(light), visible: true }];
        }
        let id = shape(&mut d, frame, NodeKind::Rectangle, [0.0, 0.0, 40.0, 40.0], Color::WHITE);
        let n = d.get_mut(id).unwrap();
        n.fills[0].blend = figcraft_color::BlendMode::PlusLighter;
        if blurs {
            n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(figcraft_doc::Blur::uniform(8.0)), visible: true }];
        }
        crate::render_node(&d, page, 1.0).unwrap().pixel(10, 30).unwrap().red()
    };
    // Cut last, it would be 153 and two thirds of the way to 255: 221.
    for (blurs, shadowed) in [(false, false), (true, false), (false, true), (true, true)] {
        assert_eq!(shown(blurs, shadowed), 255, "a blur: {blurs}, an inner shadow: {shadowed}");
    }
}

/// So they do in a frame without a fill: one that takes away from white all over and one that adds light lie on nothing, and
/// what they come to covers the page. With a fill they reach it.
#[test]
fn a_frame_without_a_fill_puts_its_inner_shadows_together() {
    let shown = |filled: bool| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color { r: 0.4, g: 0.4, b: 0.4, a: 1.0 });
        let id = d.create(page, NodeKind::Frame, "Frame", 10.0, 10.0, 40.0, 40.0).unwrap();
        let light = Shadow {
            color: Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 },
            offset: (0.0, 6.0),
            radius: 0.0,
            blend: figcraft_color::BlendMode::PlusLighter,
            ..Shadow::default()
        };
        let n = d.get_mut(id).unwrap();
        n.clip = false;
        n.fills = if filled { vec![Paint { opacity: 0.0, ..Paint::solid(Color::WHITE) }] } else { Vec::new() };
        n.effects = vec![Effect { kind: EffectKind::InnerShadow(light), visible: true }];
        crate::render_node(&d, page, 1.0).unwrap().pixel(30, 13).unwrap().red()
    };
    assert_eq!((shown(false), shown(true)), (51, 153));
}

/// Glass in a clip that ends on whole pixels sees what lies past the clip, not nothing: on a plain page it shows that.
#[test]
fn glass_at_a_clip_on_whole_pixels_sees_past_it() {
    let (mut d, page) = page();
    let grey = Color { r: 0.4, g: 0.4, b: 0.4, a: 1.0 };
    shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], grey);
    let clip = d.create(page, NodeKind::Frame, "Clip", 0.0, 40.0, 60.0, 8.0).unwrap();
    let n = d.get_mut(clip).unwrap();
    n.clip = true;
    n.fills.clear();
    let id = shape(&mut d, clip, NodeKind::Rectangle, [5.0, -30.0, 50.0, 38.0], grey);
    let n = d.get_mut(id).unwrap();
    n.fills.clear();
    let glass = figcraft_doc::Glass { pull: true, depth: 4.0, refraction: 0.4, frost: 3.0, light_intensity: 0.0, ..figcraft_doc::Glass::default() };
    n.effects = vec![Effect { kind: EffectKind::Glass(glass), visible: true }];
    let pix = drawn(&d, page);
    for y in 40..48 {
        let px = pix.pixel(30, y).unwrap();
        assert_eq!((px.red(), px.alpha()), (102, 255), "row {y}");
    }
}

/// So does glass at the round end of a clip: it takes in all of what lies under it, not what the clip leaves of that.
#[test]
fn glass_in_a_round_clip_sees_what_that_cuts_off() {
    let shown = |under: f64| {
        let (mut d, page) = page();
        let grey = Color { r: 0.4, g: 0.4, b: 0.4, a: 1.0 };
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color::WHITE);
        let clip = d.create(page, NodeKind::Frame, "Clip", 10.0, 10.0, 40.0, 40.0).unwrap();
        let n = d.get_mut(clip).unwrap();
        (n.clip, n.corners.radii) = (true, [under; 4]);
        n.fills.clear();
        shape(&mut d, clip, NodeKind::Rectangle, [0.0, 0.0, 40.0, 40.0], grey);
        let id = shape(&mut d, clip, NodeKind::Rectangle, [0.0, 0.0, 40.0, 40.0], grey);
        let n = d.get_mut(id).unwrap();
        n.fills.clear();
        let glass =
            figcraft_doc::Glass { pull: true, depth: 2.0, refraction: 0.0, frost: 12.0, light_intensity: 0.0, ..figcraft_doc::Glass::default() };
        n.effects = vec![Effect { kind: EffectKind::Glass(glass), visible: true }];
        let p = crate::render_node(&d, page, 1.0).unwrap();
        [18, 20, 24, 30].map(|at| p.pixel(at, at).unwrap().red())
    };
    assert_eq!(shown(0.0), [102; 4]);
    assert_eq!(shown(20.0), [102; 4]);
}

/// A frame's inner shadows blend with its own fill alone where none of its fills blends, whether it clips or not.
#[test]
fn inner_shadows_blend_with_the_frames_own_fill_only() {
    let shown = |blends: bool| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 });
        let id = d.create(page, NodeKind::Frame, "Frame", 10.0, 10.0, 40.0, 40.0).unwrap();
        let light = Shadow {
            color: Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 },
            offset: (0.0, 6.0),
            radius: 0.0,
            blend: figcraft_color::BlendMode::PlusLighter,
            ..Shadow::default()
        };
        let n = d.get_mut(id).unwrap();
        n.clip = false;
        n.fills = vec![Paint { opacity: 0.5, ..Paint::solid(Color::WHITE) }];
        if blends {
            n.fills[0].blend = figcraft_color::BlendMode::Screen;
        }
        n.effects = vec![Effect { kind: EffectKind::InnerShadow(light), visible: true }];
        // With a layer in it that reaches the page.
        let id = shape(&mut d, id, NodeKind::Rectangle, [5.0, 25.0, 10.0, 10.0], Color::BLACK);
        d.get_mut(id).unwrap().blend = figcraft_color::BlendMode::PlusLighter;
        crate::render_node(&d, page, 1.0).unwrap().pixel(30, 13).unwrap().red()
    };
    // A half of white and the light, whatever the page is; over a fill that blends, the page as well.
    assert!(shown(false).abs_diff(179) <= 1, "{}", shown(false));
    assert!(shown(true).abs_diff(204) <= 1, "{}", shown(true));
}

/// Two fills of a shape meet its edge one by one: half a pixel of each covers three quarters of it.
#[test]
fn stacked_fills_are_cut_one_by_one() {
    let (mut d, page) = page();
    let id = shape(&mut d, page, NodeKind::Rectangle, [10.5, 10.0, 40.0, 40.0], Color::BLACK);
    let n = d.get_mut(id).unwrap();
    n.fills.push(Paint::solid(Color::BLACK));
    n.fills[1].opacity = 0.996;
    let alpha = drawn(&d, page).pixel(10, 30).unwrap().alpha();
    assert!(alpha.abs_diff(191) <= 1, "{alpha}");
    // Under an opaque one there is no other.
    d.get_mut(id).unwrap().fills[1].opacity = 1.0;
    let alpha = drawn(&d, page).pixel(10, 30).unwrap().alpha();
    assert!(alpha.abs_diff(128) <= 1, "{alpha}");
}

/// Under an opaque fill a blur is left out: it doesn't show along the edge either.
#[test]
fn a_blur_under_an_opaque_fill_is_left_out() {
    let shown = |blurs: bool| {
        let (mut d, page) = page();
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], Color::WHITE);
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 12.0, 60.0], Color::BLACK);
        let id = shape(&mut d, page, oval(), [10.5, 10.0, 40.0, 40.0], Color { r: 0.6, g: 0.6, b: 0.6, a: 1.0 });
        if blurs {
            d.get_mut(id).unwrap().effects = vec![Effect { kind: EffectKind::BackgroundBlur(figcraft_doc::Blur::uniform(12.0)), visible: true }];
        }
        drawn(&d, page)
    };
    assert!(shown(true).data() == shown(false).data());
}

/// A layer that fades by a half of a level more than a whole one fades by the next: 0.7 is 179 of 255.
#[test]
fn a_half_level_rounds_up() {
    let (mut d, page) = page();
    let id = shape(&mut d, page, NodeKind::Rectangle, [10.0, 10.0, 30.0, 30.0], Color::BLACK);
    let n = d.get_mut(id).unwrap();
    n.fills.push(Paint::solid(Color::BLACK));
    n.opacity = 0.7;
    assert_eq!(drawn(&d, page).pixel(25, 25).unwrap().alpha(), 179);
}
