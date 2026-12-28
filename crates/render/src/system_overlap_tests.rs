//! What blurs, glass and the borders of masks do at the edges of layers that only touch, on a page drawn as the system
//! draws ([`Document::system_drawing`]).

use figcraft_color::{Color, Paint};
use figcraft_doc::{Blur, Document, Effect, EffectKind, Glass, MaskType, NodeId, NodeKind, StrokeAlign};
use tiny_skia::Pixmap;

const RED: Color = Color { r: 0.8, g: 0.2, b: 0.0, a: 1.0 };

fn page() -> (Document, NodeId) {
    let mut d = Document::new("overlap");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    (d, page)
}

/// A frame of 80 by 80 to export, without a fill.
fn frame(d: &mut Document, page: NodeId) -> NodeId {
    let id = d.create(page, NodeKind::Frame, "Frame", 0.0, 0.0, 80.0, 80.0).unwrap();
    d.get_mut(id).unwrap().fills.clear();
    id
}

fn shape(d: &mut Document, parent: NodeId, [x, y, w, h]: [f64; 4], color: Color) -> NodeId {
    let id = d.create(parent, NodeKind::Rectangle, "Shape", x, y, w, h).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint::solid(color)];
    id
}

fn blur() -> EffectKind {
    EffectKind::BackgroundBlur(Blur::uniform(8.0))
}

/// A layer 60 wide that ends a third into row 40, with `effect`, over a red one that starts `gap` under it and,
/// `backed`, a white one under both.
fn over(effect: Option<EffectKind>, gap: f64, backed: bool) -> Pixmap {
    let (mut d, page) = page();
    let f = frame(&mut d, page);
    if backed {
        shape(&mut d, f, [0.0, 0.0, 80.0, 80.0], Color::WHITE);
    }
    let end = 10.0 + 91.0 / 3.0;
    shape(&mut d, f, [20.0, end + gap, 40.0, 30.0], RED);
    let id = shape(&mut d, f, [10.0, 10.0, 60.0, end - 10.0], Color { a: 0.1, ..Color::WHITE });
    d.get_mut(id).unwrap().effects = effect.into_iter().map(|kind| Effect { kind, visible: true }).collect();
    crate::render_node(&d, f, 1.0).unwrap()
}

/// A blur or glass over nothing but a layer it only touches isn't drawn; with the least overlap it is.
#[test]
fn a_blur_takes_in_no_layer_it_only_touches() {
    let glass = || EffectKind::Glass(Glass { light_intensity: 0.0, frost: 4.0, ..Glass::default() });
    let plain = over(None, 0.0, false);
    assert!(over(Some(blur()), 0.0, false).data() == plain.data(), "blur");
    assert!(over(Some(glass()), 0.0, false).data() == plain.data(), "glass");
    let red = |p: &Pixmap| p.pixel(40, 38).unwrap().demultiply();
    assert_eq!(red(&plain).green(), 255);
    assert!(red(&over(Some(blur()), -0.001, false)).green() < 120, "{:?}", red(&over(Some(blur()), -0.001, false)));
}

/// The shadow of the group it lies in is below it: the blur takes that in, also where it only touches the layer beside it.
#[test]
fn a_blur_takes_in_the_shadow_of_its_group() {
    let shown = |blurs: bool, shadow: bool| {
        let (mut d, page) = page();
        let f = frame(&mut d, page);
        let group = d.create(f, NodeKind::Group, "Group", 0.0, 0.0, 80.0, 80.0).unwrap();
        for area in [[15.0, 10.0, 50.0, 40.0], [30.0, 50.0, 20.0, 12.0]] {
            let id = shape(&mut d, group, area, Color { a: 0.4, ..Color::BLACK });
            let kind = EffectKind::BackgroundBlur(Blur::uniform(40.0));
            d.get_mut(id).unwrap().effects = blurs.then_some(Effect { kind, visible: true }).into_iter().collect();
        }
        let s = figcraft_doc::Shadow { color: Color::BLACK, radius: 10.0, from_outline: true, ..Default::default() };
        d.get_mut(group).unwrap().effects = shadow.then_some(Effect { kind: EffectKind::DropShadow(s), visible: true }).into_iter().collect();
        let p = crate::render_node(&d, f, 1.0).unwrap();
        [30, 56].map(|y| p.pixel(40, y).unwrap().alpha())
    };
    // Under the lower box it is evener, and so denser there, than where it lies sharp.
    let ([_, soft], [_, sharp]) = (shown(true, true), shown(false, true));
    assert!(soft >= sharp + 15, "{soft}, not more than {sharp}");
    assert_eq!(shown(true, false), shown(false, false));
}

/// Over a layer that does overlap it, the blur shows that without the one beside it.
#[test]
fn a_blur_over_a_page_leaves_out_the_layer_beside_it() {
    let green = |gap: f64, y: u32| over(Some(blur()), gap, true).pixel(40, y).unwrap().green();
    assert_eq!((30..40).map(|y| green(0.0, y)).collect::<Vec<_>>(), vec![255; 10]);
    assert!(green(-0.001, 39) < 250);
    // Red covers two thirds of the last row, and the blur puts white in a third of that.
    assert!((163..=169).contains(&green(0.0, 40)), "{}", green(0.0, 40));
}

/// The border of a filled mask takes its share of a pixel at the edge, beside what the mask clips, not over it: under an
/// inside border nothing of that shows there, and past an outside one it shows no more than the mask covers.
#[test]
fn a_masks_border_shares_the_edge_with_what_it_clips() {
    let drawn = |align: StrokeAlign, content: Option<Color>| {
        let (mut d, page) = page();
        let f = frame(&mut d, page);
        shape(&mut d, f, [0.0, 0.0, 80.0, 80.0], Color::WHITE);
        let group = d.create(f, NodeKind::Group, "Group", 0.0, 0.0, 80.0, 80.0).unwrap();
        let round = |d: &mut Document, parent, mask: bool| {
            let id = shape(d, parent, [10.0, 10.0, 60.0, 60.0], Color::WHITE);
            let n = d.get_mut(id).unwrap();
            n.corners.radii = [20.0; 4];
            (n.is_mask, n.mask_type) = (mask, MaskType::Vector);
            id
        };
        round(&mut d, group, false);
        round(&mut d, group, true);
        if let Some(color) = content {
            shape(&mut d, group, [0.0, 0.0, 80.0, 80.0], color);
        }
        let border = round(&mut d, f, false);
        let n = d.get_mut(border).unwrap();
        n.fills.clear();
        n.strokes = vec![Paint::solid(Color::WHITE)];
        n.stroke.weight = 2.0;
        n.stroke.align = align;
        crate::render_node(&d, f, 1.0).unwrap()
    };
    // White on white: any black at the edge is what the mask clips.
    let inside = drawn(StrokeAlign::Inside, Some(Color::BLACK));
    let outline: Vec<(u32, u32)> = {
        let alone = drawn(StrokeAlign::Outside, Some(Color::BLACK));
        (10..70).flat_map(|y| (10..70).map(move |x| (x, y))).filter(|(x, y)| (1..255).contains(&alone.pixel(*x, *y).unwrap().red())).collect()
    };
    assert!(outline.len() > 20, "{outline:?}");
    for (x, y) in &outline {
        let red = inside.pixel(*x, *y).unwrap().red();
        assert!(red >= 253, "{x}, {y}: {red}");
    }
    assert_eq!(inside.pixel(40, 40).unwrap().red(), 0);
    // Past an outside border: as much black as the mask covers, without the border over it.
    let outside = drawn(StrokeAlign::Outside, Some(Color::BLACK));
    let bare = drawn(StrokeAlign::Center, None);
    assert!(bare.pixels().iter().all(|p| p.red() == 255));
    let (mut d, page) = page();
    let f = frame(&mut d, page);
    shape(&mut d, f, [0.0, 0.0, 80.0, 80.0], Color::WHITE);
    let id = shape(&mut d, f, [10.0, 10.0, 60.0, 60.0], Color::BLACK);
    d.get_mut(id).unwrap().corners.radii = [20.0; 4];
    let alone = crate::render_node(&d, f, 1.0).unwrap();
    for (x, y) in outline {
        let (a, b) = (outside.pixel(x, y).unwrap().red(), alone.pixel(x, y).unwrap().red());
        assert!(a.abs_diff(b) <= 2, "{x}, {y}: {a}, not {b}");
    }
}
