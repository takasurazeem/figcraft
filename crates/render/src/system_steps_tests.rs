//! What lies between two pixels on a page drawn as the system draws ([`Document::system_drawing`]): soft shadows, blurs and
//! pictures are made on whole pixels and moved from there by steps ([`crate::system_steps`]).

use figcraft_color::{BlendMode, Color, Paint};
use figcraft_doc::{Blur, Document, Effect, EffectKind, NodeId, NodeKind, Shadow, TextAutoResize, TextData};
use figcraft_geom::Point;
use tiny_skia::Pixmap;

use crate::system_steps::Step;
use crate::{Options, View, render_view};

fn page() -> (Document, NodeId) {
    let mut d = Document::new("steps");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    (d, page)
}

fn boxed(d: &mut Document, parent: NodeId, [x, y, w, h]: [f64; 4], color: Color) -> NodeId {
    let id = d.create(parent, NodeKind::Rectangle, "Box", x, y, w, h).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint::solid(color)];
    id
}

fn drawn(d: &Document, page: NodeId) -> Pixmap {
    let view = View { origin: (0.0, 0.0), scale: 1.0, width: 80, height: 80 };
    render_view(d, page, &view, &Options { background: Some(Color::TRANSPARENT), ..Default::default() }).unwrap()
}

fn effect(kind: EffectKind) -> Vec<Effect> {
    vec![Effect { kind, visible: true }]
}

fn shadow(offset: (f64, f64), radius: f64) -> Shadow {
    Shadow { color: Color::BLACK, offset, radius, spread: 0.0, ..Shadow::default() }
}

/// The alphas of row `y`.
fn row(p: &Pixmap, y: u32) -> Vec<u8> {
    (0..p.width()).map(|x| p.pixel(x, y).unwrap().alpha()).collect()
}

fn column(p: &Pixmap, x: u32) -> Vec<u8> {
    (0..p.height()).map(|y| p.pixel(x, y).unwrap().alpha()).collect()
}

/// Whether `moved` is `share` of the pixel before each of `line` and the rest of that, to a level.
fn is_moved(line: &[u8], moved: &[u8], share: f64) -> bool {
    line.windows(2).zip(&moved[1..]).all(|(two, to)| {
        let want = f64::from(two[1]) * (1.0 - share) + f64::from(two[0]) * share;
        (want - f64::from(*to)).abs() <= 1.0
    })
}

#[test]
fn a_part_of_a_pixel_goes_by_steps() {
    let across = |part: f64| Step::at(Point::new(7.0 + part, -3.0)).shares.0;
    let down = |part: f64| Step::at(Point::new(7.0, -3.0 + part)).shares.1;
    let parts = [0.0, 0.125, 0.24, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 0.99];
    assert_eq!(parts.map(across), [0.0, 0.0, 0.0, 0.125, 0.25, 0.5, 0.75, 0.875, 1.0, 1.0]);
    // Down, the steps are read from the other end.
    assert_eq!(parts.map(down), [0.0, 0.0, 0.125, 0.125, 0.25, 0.5, 0.75, 0.875, 1.0, 1.0]);
    assert_eq!((across(0.45), down(0.45)), (0.25, 0.5));
}

/// A soft shadow of a shape, of a group and a blurred layer at a part of a pixel are those on whole pixels, moved by the step.
#[test]
fn soft_things_are_moved_by_steps() {
    let at = |x: f64, y: f64, how: usize| {
        let (mut d, page) = page();
        match how {
            0 => {
                let id = boxed(&mut d, page, [x, y, 20.0, 20.0], Color::WHITE);
                d.get_mut(id).unwrap().effects = effect(EffectKind::DropShadow(shadow((0.0, 30.0), 4.0)));
            }
            1 => {
                let group = d.create(page, NodeKind::Group, "Group", x, y, 20.0, 20.0).unwrap();
                boxed(&mut d, group, [0.0, 0.0, 20.0, 9.0], Color::WHITE);
                boxed(&mut d, group, [0.0, 9.0, 20.0, 11.0], Color::WHITE);
                d.get_mut(group).unwrap().effects = effect(EffectKind::DropShadow(shadow((0.0, 30.0), 4.0)));
            }
            _ => {
                let id = boxed(&mut d, page, [x, y + 30.0, 20.0, 20.0], Color::BLACK);
                d.get_mut(id).unwrap().effects = effect(EffectKind::LayerBlur(Blur { radius: 4.0, ..Blur::default() }));
            }
        }
        let p = drawn(&d, page);
        (row(&p, 54), column(&p, 30))
    };
    for how in 0..3 {
        let whole = at(20.0, 14.0, how);
        assert!(whole.0.iter().any(|a| *a > 200), "{how}: it is drawn");
        for (part, share) in [(0.125, 0.0), (0.25, 0.125), (0.4, 0.25), (0.5, 0.5), (0.7, 0.75), (0.9, 1.0)] {
            assert!(is_moved(&whole.0, &at(20.0 + part, 14.0, how).0, share), "{how}: {part} across");
        }
        for (part, share) in [(0.1, 0.0), (0.25, 0.125), (0.5, 0.5), (0.75, 0.875), (0.9, 1.0)] {
            let (whole, moved) = (&whole.1[40..], &at(20.0, 14.0 + part, how).1[40..]);
            assert!(is_moved(whole, moved, share), "{how}: {part} down");
        }
    }
}

/// So is the field of a soft inner shadow, while the shape goes on cutting it where it lies.
#[test]
fn an_inner_shadow_is_moved_by_steps() {
    let at = |x: f64| {
        let (mut d, page) = page();
        let id = boxed(&mut d, page, [x, 10.0, 40.0, 40.0], Color::WHITE);
        d.get_mut(id).unwrap().effects = effect(EffectKind::InnerShadow(shadow((8.0, 0.0), 4.0)));
        let p = drawn(&d, page);
        (0..80).map(|x| p.pixel(x, 30).unwrap().red()).collect::<Vec<_>>()
    };
    let whole = at(20.0);
    assert!(whole[22..36].iter().any(|v| (20..230).contains(v)), "{:?}", &whole[18..40]);
    for (part, share) in [(0.125, 0.0), (0.25, 0.125), (0.5, 0.5), (0.9, 1.0)] {
        assert!(is_moved(&whole[22..58], &at(20.0 + part)[22..58], share), "{part}");
    }
}

/// A blurred backdrop: what lies under the layer is moved onto its pixels by the true part, and back by the step.
#[test]
fn a_backdrop_is_blurred_on_the_layers_own_pixels() {
    let at = |x: f64| {
        let (mut d, page) = page();
        boxed(&mut d, page, [0.0, 0.0, 80.0, 80.0], Color::WHITE);
        boxed(&mut d, page, [0.0, 0.0, 40.0, 80.0], Color::BLACK);
        let id = d.create(page, NodeKind::Rectangle, "Glass", x, 20.0, 40.0, 40.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills.clear();
        n.effects = effect(EffectKind::BackgroundBlur(Blur { radius: 8.0, ..Blur::default() }));
        let p = drawn(&d, page);
        // Where the edge under it comes to lie: the darkness left of its middle and right of it.
        (24..56).map(|x| 255.0 - f64::from(p.pixel(x, 40).unwrap().red())).sum::<f64>() / 255.0
    };
    let whole = at(20.0);
    for (part, off) in [(0.25, -0.125), (0.375, -0.125), (0.5, 0.0), (0.625, 0.125), (0.75, 0.125)] {
        let moved = at(20.0 + part) - whole;
        assert!((moved - off).abs() < 0.04, "{part}: {moved} for {off}");
    }
}

/// What glass that pulls shows goes on past its box: only the share of the shape ends it in a row it covers a part of, not
/// the move back as well.
#[test]
fn moved_glass_goes_on_past_its_edge() {
    let at = |y: f64| {
        let (mut d, page) = page();
        boxed(&mut d, page, [0.0, 0.0, 80.0, 80.0], Color::BLACK);
        boxed(&mut d, page, [38.0, 0.0, 4.0, 80.0], Color::WHITE);
        let id = d.create(page, NodeKind::Rectangle, "Glass", 20.0, y, 40.0, 40.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills.clear();
        let glass =
            figcraft_doc::Glass { pull: true, depth: 2.0, refraction: 0.2, frost: 8.0, light_intensity: 0.0, ..figcraft_doc::Glass::default() };
        n.effects = effect(EffectKind::Glass(glass));
        let p = drawn(&d, page);
        [20, 40].map(|y| f64::from(p.pixel(40, y).unwrap().red()))
    };
    for part in [0.25, 0.5, 0.75] {
        let [edge, inside] = at(20.0 + part);
        assert!(inside < 200.0, "it is soft: {inside}");
        let want = 255.0 + (inside - 255.0) * (1.0 - part);
        assert!((edge - want).abs() < 4.0, "{part}: {edge} for {want}");
    }
}

/// A frame that clips and has a fill is finished before it is laid down: what adds up in it doesn't reach the page.
#[test]
fn a_filled_frame_that_clips_is_finished_on_its_own() {
    let half = |v: f32| Color { r: v, g: v, b: v, a: 1.0 };
    let red = |clip: bool, filled: bool, blends: BlendMode| {
        let (mut d, page) = page();
        boxed(&mut d, page, [0.0, 0.0, 80.0, 80.0], half(0.4));
        let frame = d.create(page, NodeKind::Frame, "Frame", 10.0, 10.0, 40.0, 40.0).unwrap();
        let n = d.get_mut(frame).unwrap();
        n.clip = clip;
        n.fills = if filled { vec![Paint::solid(half(0.0))] } else { Vec::new() };
        n.fills.iter_mut().for_each(|f| (f.opacity, f.blend) = (0.5, blends));
        let id = boxed(&mut d, frame, [5.0, 5.0, 20.0, 20.0], half(0.8));
        let n = d.get_mut(id).unwrap();
        n.blend = BlendMode::PlusDarker;
        n.opacity = 0.5;
        drawn(&d, page).pixel(25, 25).unwrap().red()
    };
    let reached = red(false, true, BlendMode::Normal);
    let closed = red(true, true, BlendMode::Normal);
    assert_ne!(closed, reached, "finished on its own");
    assert_eq!(red(true, true, BlendMode::Multiply), red(false, true, BlendMode::Multiply), "a fill that blends keeps it open");
    assert_eq!(red(true, false, BlendMode::Normal), red(false, false, BlendMode::Normal), "and so does no fill");
}

/// What adds up inside a clip on a fill that does is cut by its edge first: two halves of a pixel make a whole one.
#[test]
fn what_adds_up_at_a_clips_edge_is_cut_first() {
    let (mut d, page) = page();
    let frame = d.create(page, NodeKind::Frame, "Frame", 10.3, 10.0, 40.0, 40.0).unwrap();
    let n = d.get_mut(frame).unwrap();
    n.clip = true;
    n.fills = vec![Paint::solid(Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 })];
    n.fills[0].blend = BlendMode::PlusLighter;
    let soft = effect(EffectKind::BackgroundBlur(Blur { radius: 8.0, ..Blur::default() }));
    n.effects = soft.clone();
    let id = boxed(&mut d, frame, [0.0, 0.0, 40.0, 40.0], Color { r: 0.3, g: 0.3, b: 0.3, a: 1.0 });
    let n = d.get_mut(id).unwrap();
    (n.blend, n.effects) = (BlendMode::PlusLighter, soft);
    // 0.7 of the pixel, and 0.7 of that.
    assert_eq!(drawn(&d, page).pixel(10, 30).unwrap().alpha(), 255);
}

/// A text's box cuts its shadow off, unless it grows with the lines.
#[test]
fn a_fixed_text_box_cuts_the_shadow() {
    figcraft_text::scan_system_fonts();
    let under = |fixed: bool| {
        let (mut d, page) = page();
        let mut t = TextData::new("H");
        (t.system_text, t.style.font_size) = (true, 20.0);
        t.auto_resize = if fixed { TextAutoResize::None } else { TextAutoResize::Height };
        let id = d.create(page, NodeKind::Text(t.into()), "T", 10.0, 10.0, 40.0, 26.0).unwrap();
        let n = d.get_mut(id).unwrap();
        n.fills = vec![Paint::solid(Color::BLACK)];
        n.effects = effect(EffectKind::DropShadow(shadow((0.0, 26.0), 3.0)));
        let p = drawn(&d, page);
        (37..80).map(|y| row(&p, y).iter().map(|a| u32::from(*a)).sum::<u32>()).sum::<u32>()
    };
    if under(false) == 0 {
        return; // No font.
    }
    assert_eq!(under(true), 0);
}

/// A sharp shadow of a text in one opaque colour is its letters as they are drawn, pixel for pixel.
#[test]
fn a_sharp_text_shadow_is_the_letters() {
    figcraft_text::scan_system_fonts();
    let (mut d, page) = page();
    let mut t = TextData::new("Ha");
    (t.system_text, t.style.font_size) = (true, 13.0);
    let id = d.create(page, NodeKind::Text(t.into()), "T", 10.0, 10.0, 40.0, 20.0).unwrap();
    let n = d.get_mut(id).unwrap();
    n.fills = vec![Paint::solid(Color::BLACK)];
    n.effects = effect(EffectKind::DropShadow(Shadow { from_outline: true, ..shadow((0.0, 30.0), 0.0) }));
    let p = drawn(&d, page);
    for y in 8..32 {
        assert_eq!(row(&p, y), row(&p, y + 30), "row {y}");
    }
}

/// A picture at its own size shows whole pixels of it wherever it lies with the shape it fills, the nearest ones; only its edges go
/// by the true part. One that starts between two pixels of that shape blends them.
#[test]
fn a_picture_at_its_own_size_is_not_softened() {
    let mut img = Pixmap::new(12, 12).unwrap();
    for (i, px) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = (i * 97 % 251) as u8;
        *px = [v, v, v, 255];
    }
    let shown = |x: f32, left: f32| {
        let (area, clip) = (tiny_skia::IntRect::from_xywh(0, 0, 14, 12).unwrap(), tiny_skia::Rect::from_xywh(left, 0.0, 12.0, 12.0).unwrap());
        crate::resample::system(&img, tiny_skia::Transform::from_translate(x, 0.0), area, clip, crate::resample::Edge::Shared).unwrap()
    };
    for (x, first) in [(0.25, 0), (0.5, 0), (0.625, 1), (0.9, 1)] {
        let p = shown(x, x);
        // A tenth of a pixel off is as good as whole to the system.
        assert!(x > 0.8 || (2..10).any(|i| shown(x, 0.0).pixel(i + first, 5) != img.pixel(i, 5)), "{x}");
        for i in 2..10 {
            assert_eq!(p.pixel(i + first, 5), img.pixel(i, 5), "{x}: pixel {i}");
        }
    }
}
