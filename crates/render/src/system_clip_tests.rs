//! What a clipping frame's edge does to the layers inside it, on a page drawn as the system draws
//! ([`Document::system_drawing`]).

use figcraft_color::{Color, Paint};
use figcraft_doc::{Blur, Document, Effect, EffectKind, NodeId, NodeKind};

use crate::{Options, View, render_view};

/// The coverage of a pixel that the left side of a frame without fills crosses in the middle, with
/// `fill` in the frame.
fn at_the_side(system: bool, fill: impl Fn(&mut Document, NodeId)) -> f64 {
    let mut d = Document::new("clip");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = system;
    }
    let frame = d.create(page, NodeKind::Frame, "Frame", 4.5, 4.0, 20.0, 16.0).unwrap();
    let n = d.get_mut(frame).unwrap();
    (n.fills, n.clip) = (vec![], true);
    fill(&mut d, frame);
    let opts = Options { background: Some(Color::TRANSPARENT), lod: false, ..Default::default() };
    let pix = render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 32, height: 24 }, &opts).unwrap();
    f64::from(pix.pixel(4, 12).unwrap().alpha()) / 255.0
}

/// A black box in `parent` that reaches past it on every side.
fn black(d: &mut Document, parent: NodeId) -> NodeId {
    let id = d.create(parent, NodeKind::Rectangle, "Box", -8.0, -8.0, 48.0, 48.0).unwrap();
    d.get_mut(id).unwrap().fills = vec![Paint::solid(Color::BLACK)];
    id
}

/// The edge takes its share of each layer on its own: after two that cover all of a pixel it lets
/// half through, a quarter of what was there is left. On other pages the frame's contents are cut once.
#[test]
fn each_layer_in_a_clip_is_cut_on_its_own() {
    let two = |d: &mut Document, f| {
        black(d, f);
        black(d, f);
    };
    for (system, want) in [(true, 0.75), (false, 0.5)] {
        let got = at_the_side(system, two);
        assert!((got - want).abs() < 0.01, "{system}: {got}, not {want}");
    }
}

/// A frame inside a frame, each with its side on the same half of a pixel: both edges cut what is in
/// the inner one, and each layer there on its own.
#[test]
fn clips_in_clips_cut_each_layer_too() {
    let nested = |d: &mut Document, f| {
        let inner = d.create(f, NodeKind::Frame, "Inner", 0.0, 0.0, 20.0, 16.0).unwrap();
        let n = d.get_mut(inner).unwrap();
        (n.fills, n.clip) = (vec![], true);
        black(d, inner);
        black(d, inner);
    };
    let got = at_the_side(true, nested);
    // A quarter of each.
    assert!((got - 0.4375).abs() < 0.01, "{got}");
}

/// A layer with a blur of its own is one step: its fills aren't cut before the blur takes them in.
#[test]
fn a_blurred_layer_in_a_clip_is_cut_once() {
    let blurred = |d: &mut Document, f| {
        let id = black(d, f);
        let n = d.get_mut(id).unwrap();
        n.fills.push(Paint::solid(Color::BLACK));
        n.effects = vec![Effect { kind: EffectKind::LayerBlur(Blur::uniform(1.0)), visible: true }];
    };
    let got = at_the_side(true, blurred);
    assert!((got - 0.5).abs() < 0.01, "{got}");
}

/// A group's inner shadow is cast from its layers and drawn over them: the edge cuts both together.
#[test]
fn a_group_with_an_inner_shadow_in_a_clip_is_cut_once() {
    let shaded = |d: &mut Document, f| {
        let g = d.create(f, NodeKind::Group, "Group", 0.0, 0.0, 1.0, 1.0).unwrap();
        black(d, g);
        let s = figcraft_doc::Shadow { color: Color::BLACK, offset: (200.0, 0.0), radius: 0.0, ..Default::default() };
        d.get_mut(g).unwrap().effects = vec![Effect { kind: EffectKind::InnerShadow(s), visible: true }];
    };
    let got = at_the_side(true, shaded);
    assert!((got - 0.5).abs() < 0.01, "{got}");
}

/// The box of an instance of a symbol that is a frame cuts what is in it for the symbol and for the instance; one of a
/// symbol without a frame's corners once.
#[test]
fn an_instance_of_a_frame_cuts_twice() {
    for (frame, want) in [(true, 0.25), (false, 0.5)] {
        let got = at_the_side(true, |d, f| {
            let n = d.get_mut(f).unwrap();
            n.kind = NodeKind::Instance { component: f, props: Default::default() };
            n.corners.smooth_by_side = frame;
            black(d, f);
        });
        assert!((got - want).abs() < 0.01, "{frame}: {got}, not {want}");
    }
}

/// Two shares of a pixel, the clip's and the layer's, come to a whole level: the one below.
#[test]
fn a_share_of_a_share_rounds_down() {
    let got = at_the_side(true, |d, f| {
        d.get_mut(f).unwrap().transform = figcraft_geom::Affine::translate((4.7, 4.0));
        let id = d.create(f, NodeKind::Rectangle, "Box", 0.0, 0.0, 10.0, 16.0).unwrap();
        d.get_mut(id).unwrap().fills = vec![Paint::solid(Color::BLACK)];
    });
    // 76 of 255 twice: 22.65.
    assert_eq!((got * 255.0).round() as u8, 22);
}

/// Fills of a frame that clips meet its edge each on its own where one of them blends and the lowest lets light through;
/// over an opaque one they are cut together, with what is in the frame.
#[test]
fn fills_of_a_clipping_frame_meet_its_edge() {
    use figcraft_color::BlendMode;
    let drawn = |lowest: f32| {
        at_the_side(true, |d, f| {
            let blends = Paint { blend: BlendMode::PlusLighter, opacity: 0.8, ..Paint::solid(Color::WHITE) };
            d.get_mut(f).unwrap().fills = vec![Paint { opacity: lowest, ..Paint::solid(Color::BLACK) }, blends];
            let id = d.create(f, NodeKind::Rectangle, "Box", 8.0, 8.0, 4.0, 4.0).unwrap();
            d.get_mut(id).unwrap().fills = vec![Paint::solid(Color::BLACK)];
        })
    };
    let (sheer, opaque) = (drawn(0.8), drawn(1.0));
    assert!((sheer - 0.8).abs() < 0.02, "each half of 0.8: {sheer}");
    assert!((opaque - 0.5).abs() < 0.02, "half of what they come to: {opaque}");
}

/// A frame in the clip that has a fill and layers over it is cut once by the clip's edge, also where it takes in all of what
/// the clip shows.
#[test]
fn a_filled_frame_in_a_clip_is_cut_once() {
    let got = at_the_side(true, |d, f| {
        let inner = d.create(f, NodeKind::Frame, "Inner", 0.0, 0.0, 20.0, 16.0).unwrap();
        let n = d.get_mut(inner).unwrap();
        (n.fills, n.clip) = (vec![Paint::solid(Color::WHITE)], true);
        black(d, inner);
    });
    // Its own edge, there too, and the clip's.
    assert!((got - 0.25).abs() < 0.01, "{got}");
}

/// What a background blur takes in ends where a frame round it clips: past that lies more of what is at the clip's edge.
#[test]
fn a_blur_takes_in_what_a_clip_shows() {
    let across = |clip: bool| {
        let mut d = Document::new("blur");
        let page = d.first_page().unwrap();
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        let board = d.create(page, NodeKind::Frame, "Board", 0.0, 0.0, 60.0, 20.0).unwrap();
        d.get_mut(board).unwrap().fills = vec![Paint::solid(Color::BLACK)];
        let frame = d.create(board, NodeKind::Frame, "Frame", 0.0, 0.0, 30.0, 20.0).unwrap();
        let n = d.get_mut(frame).unwrap();
        (n.fills, n.clip) = (vec![Paint::solid(Color::WHITE)], clip);
        let pane = d.create(frame, NodeKind::Rectangle, "Pane", 0.0, 0.0, 60.0, 20.0).unwrap();
        let n = d.get_mut(pane).unwrap();
        (n.fills, n.effects) = (vec![], vec![Effect { kind: EffectKind::BackgroundBlur(Blur::uniform(8.0)), visible: true }]);
        let opts = Options { lod: false, ..Default::default() };
        render_view(&d, page, &View { origin: (0.0, 0.0), scale: 1.0, width: 60, height: 20 }, &opts).unwrap().pixel(28, 10).unwrap().red()
    };
    assert_eq!(across(true), 255);
    assert!(across(false) < 200, "{}", across(false));
}

/// What adds up to more than white takes the clip's share before it does, not after.
#[test]
fn a_clip_cuts_what_adds_up_first() {
    let got = at_the_side(true, |d, f| {
        black(d, f);
        let id = d.create(f, NodeKind::Rectangle, "Light", -4.0, 0.0, 28.0, 16.0).unwrap();
        d.get_mut(id).unwrap().fills = vec![Paint { blend: figcraft_color::BlendMode::PlusLighter, opacity: 0.7, ..Paint::solid(Color::WHITE) }];
    });
    // Half white under half of 0.7: 0.85. White cut after that would leave 0.75.
    assert!((got - 0.85).abs() < 0.01, "{got}");
}
