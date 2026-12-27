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

/// What is blurred behind a layer in a group with a blend mode of its own is only what the group holds: at the edge of a
/// covered blur nothing of the page is added to the page.
#[test]
fn a_blur_in_a_blended_group_does_not_see_the_page() {
    let shown = |radius: f64, below: bool| {
        let (mut d, page) = page();
        let blue = Color { r: 0.1, g: 0.1, b: 0.5, a: 1.0 };
        shape(&mut d, page, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], blue);
        let group = d.create(page, NodeKind::Group, "Group", 0.0, 0.0, 60.0, 60.0).unwrap();
        d.get_mut(group).unwrap().blend = figcraft_color::BlendMode::PlusLighter;
        if below {
            shape(&mut d, group, NodeKind::Rectangle, [0.0, 0.0, 60.0, 60.0], blue);
        }
        let id = d.create(group, NodeKind::Rectangle, "Blur", 10.0, 10.0, 40.0, 40.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills.clear();
        n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(figcraft_doc::Blur::uniform(radius)), visible: true }];
        let px = crate::render_node(&d, page, 1.0).unwrap().pixel(30, 30).unwrap();
        (px.red(), px.blue())
    };
    // At full size and at half.
    for radius in [8.0, 24.0] {
        assert_eq!(shown(radius, false), (26, 128), "{radius}");
        assert!(shown(radius, true).1 > 250, "{radius}: what the group holds is seen");
    }
}
