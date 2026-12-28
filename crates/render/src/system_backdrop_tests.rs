//! Background blurs on pages the system draws ([`crate::system_backdrop`]). What they should give comes from exports of
//! synthetic files of our own by an app that draws with the system's graphics.

use figcraft_color::{Color, Paint};
use figcraft_doc::{Blur, Document, Effect, EffectKind, NodeId, NodeKind, Shadow};
use tiny_skia::Pixmap;

use crate::system_backdrop::{Smaller, enlarged, soften};

fn document() -> (Document, NodeId) {
    let mut d = Document::new("backdrop");
    let page = d.first_page().unwrap();
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
        *system_drawing = true;
    }
    (d, page)
}

fn grey(v: u8) -> Vec<Paint> {
    let v = f32::from(v) / 255.0;
    vec![Paint::solid(Color::new(v, v, v, 1.0))]
}

fn boxed(d: &mut Document, parent: NodeId, (x, y, w, h): (f64, f64, f64, f64), v: u8) -> NodeId {
    let id = d.create(parent, NodeKind::Rectangle, "Box", x, y, w, h).unwrap();
    d.get_mut(id).unwrap().fills = grey(v);
    id
}

/// A layer of nothing but a background blur of deviation `sigma`.
fn blurred(d: &mut Document, parent: NodeId, (x, y, w, h): (f64, f64, f64, f64), sigma: f64) -> NodeId {
    let id = d.create(parent, NodeKind::Rectangle, "Blur", x, y, w, h).unwrap();
    let n = d.get_mut(id).unwrap();
    n.fills.clear();
    n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(Blur::uniform(sigma * 2.0)), visible: true }];
    id
}

/// A row of `greys`, three pixels high.
fn row(greys: &[u8]) -> Pixmap {
    let mut p = Pixmap::new(greys.len() as u32, 3).unwrap();
    for (i, px) in p.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = greys[i % greys.len()];
        *px = [v, v, v, 255];
    }
    p
}

fn reds(p: &Pixmap, y: u32) -> Vec<u8> {
    (0..p.width()).map(|x| p.pixel(x, y).unwrap().red()).collect()
}

#[test]
fn a_plain_colour_stays_as_it_is() {
    for sigma in [1.0, 3.0, 8.0, 15.0, 30.0] {
        for v in 0..=255 {
            let mut p = row(&[v; 9]);
            let all = figcraft_geom::Rect::new(0.0, 0.0, p.width().into(), p.height().into());
            soften(&mut p, sigma, all, |px| px);
            // Core Image itself makes 223 of 224 at a deviation of 3.
            let lost = u8::from(figcraft_text::system_ink());
            let same = |px: &[u8; 4]| px[3] == 255 && px[..3].iter().all(|c| c.abs_diff(v) <= lost);
            assert!(p.data().as_chunks::<4>().0.iter().all(same), "{v}, {sigma}");
        }
    }
}

/// Eight pixels to a level: the blur leaves such a ramp as it is but for what its numbers lose on the way.
#[test]
fn a_ramp_loses_a_part_of_a_level() {
    let ramp: Vec<u8> = (0..2048).map(|x| (x / 8) as u8).collect();
    let mut p = row(&ramp);
    let all = figcraft_geom::Rect::new(0.0, 0.0, p.width().into(), p.height().into());
    soften(&mut p, 8.0, all, |px| px);
    assert_eq!(
        reds(&p, 1)[1100..1124],
        [137, 137, 137, 137, 137, 137, 138, 138, 138, 138, 138, 138, 138, 138, 139, 139, 139, 139, 139, 139, 139, 139, 140, 140]
    );
}

/// Each pixel takes an eighth of the nearest beside it; next to a level that is a multiple of eight this turns round.
#[test]
fn a_picture_twice_as_large() {
    let wide = |greys: &[u8]| reds(&enlarged(&Smaller { pix: row(greys), by: 2, at: (0, 0) }, (greys.len() as u32 * 2, 2)).unwrap(), 0);
    assert_eq!(wide(&[2, 64]), [2, 10, 56, 64]);
    assert_eq!(wide(&[195, 29]), [195, 174, 50, 29]);
    assert_eq!(wide(&[126, 126, 127, 127]), [126, 126, 126, 126, 127, 127, 127, 127]);
    assert_eq!(wide(&[127, 127, 128, 128]), [127, 127, 127, 128, 127, 128, 128, 128]);
}

/// A wide blur takes in what lies under it drawn again at half the size, not its pixels made smaller: each layer of a
/// pattern of single pixels covers a part of what is there.
#[test]
fn a_wide_blur_draws_what_is_under_it_again() {
    for ([a, b, c, e], want) in [([243, 212, 99, 248], 184), ([219, 98, 7, 64], 77), ([10, 26, 12, 48], 22)] {
        let (mut d, page) = document();
        let frame = d.create(page, NodeKind::Frame, "Frame", 0.0, 0.0, 16.0, 16.0).unwrap();
        d.get_mut(frame).unwrap().fills = grey(a);
        let odd = || (0..8).map(|i| f64::from(i) * 2.0 + 1.0);
        for x in odd() {
            boxed(&mut d, frame, (x, 0.0, 1.0, 16.0), b);
        }
        for y in odd() {
            boxed(&mut d, frame, (0.0, y, 16.0, 1.0), c);
        }
        for y in odd() {
            for x in odd() {
                boxed(&mut d, frame, (x, y, 1.0, 1.0), e);
            }
        }
        blurred(&mut d, frame, (0.0, 0.0, 16.0, 16.0), 30.0);
        let p = crate::render_node(&d, frame, 1.0).unwrap();
        // The mean of the four is 16, 20 and 2 levels off.
        let got = p.pixel(8, 8).unwrap().red();
        assert!(got.abs_diff(want) <= 1, "{got}, not {want}: {a}, {b}, {c}, {e}");
    }
}

/// What is drawn again takes in a blur under it with what lies round that, and a layer that is drawn twice for its shadows.
#[test]
fn what_is_under_a_wide_blur_is_whole() {
    let (mut d, page) = document();
    let frame = d.create(page, NodeKind::Frame, "Frame", 0.0, 0.0, 64.0, 64.0).unwrap();
    d.get_mut(frame).unwrap().fills = grey(200);
    boxed(&mut d, frame, (0.0, 0.0, 32.0, 64.0), 30);
    blurred(&mut d, frame, (12.0, 12.0, 40.0, 40.0), 5.0);
    let card = d.create(frame, NodeKind::Frame, "Card", 12.0, 12.0, 40.0, 8.0).unwrap();
    let n = d.get_mut(card).unwrap();
    n.fills = grey(120);
    let shadow = Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
    n.effects = vec![Effect { kind: EffectKind::DropShadow(shadow), visible: true }];
    let inner = blurred(&mut d, card, (10.0, 2.0, 4.0, 4.0), 30.0);
    let tile = blurred(&mut d, frame, (28.0, 30.0, 2.0, 2.0), 30.0);
    let p = crate::render_node(&d, frame, 1.0).unwrap();
    assert_eq!(p.pixel(24, 16).unwrap().red(), 120, "the card under {inner:?}");
    // The step from 30 to 200, three pixels in on its dark side.
    let soft = p.pixel(28, 30).unwrap().red();
    assert!((74..=79).contains(&soft), "{soft} under {tile:?}");
}

/// Four times as large, a pixel takes a quarter of the one it is next to, and a sixteenth of it past that.
#[test]
fn a_picture_four_times_as_large() {
    let small = Smaller { pix: row(&[0, 255, 255, 0, 128]), by: 4, at: (0, 0) };
    let large = reds(&enlarged(&small, (20, 2)).unwrap(), 0);
    assert_eq!(large, [0, 0, 15, 63, 192, 240, 255, 255, 255, 255, 240, 192, 63, 15, 8, 32, 96, 120, 128, 128]);
}

/// The greys right of the middle of a white box `wide` pixels wide on black, blurred as widely as it is by `sigma`.
fn at_the_end(wide: f64, sigma: f64, beside: bool) -> u8 {
    let (mut d, page) = document();
    let board = d.create(page, NodeKind::Frame, "Board", 0.0, 0.0, 80.0, 40.0).unwrap();
    d.get_mut(board).unwrap().fills = grey(if beside { 255 } else { 0 });
    if beside {
        boxed(&mut d, board, (wide, 0.0, 20.0, 40.0), 0);
    } else {
        boxed(&mut d, board, (0.0, 0.0, wide, 40.0), 255);
    }
    blurred(&mut d, board, (0.0, 0.0, wide, 40.0), sigma);
    crate::render_node(&d, board, 1.0).unwrap().pixel(wide as u32 - 1, 20).unwrap().red()
}

/// From a deviation of a hundred pixels the picture is a quarter of the size, and its last pixel takes in some of what lies past the box.
#[test]
fn the_widest_blurs_work_at_a_quarter() {
    // On half the pixels one that is half white goes on past the end; on a quarter one that is an eighth white, or three.
    let ends = [at_the_end(33.0, 99.0, false), at_the_end(33.0, 100.0, false), at_the_end(34.0, 100.0, false), at_the_end(36.0, 100.0, false)];
    let near = |(got, want): (&u8, u8)| got.abs_diff(want) <= 2;
    assert!(ends.iter().zip([190, 142, 174, 255]).all(near), "{ends:?}");
}

/// A layer that starts where the box ends isn't drawn again, though a larger pixel reaches over it.
#[test]
fn a_layer_beside_a_wide_blur_is_not_in_it() {
    assert_eq!([at_the_end(33.0, 20.0, true), at_the_end(33.0, 100.0, true)], [255; 2]);
}

/// The grey a wide blur in a group leaves in the middle of a box 13 pixels wide with a black one right before or `after` it, on
/// white. `turned`: its layer is turned over sideways; `shadow`: the group casts one, which nothing shows of.
fn beside_in_a_group(after: bool, turned: bool, shadow: bool) -> u8 {
    let (mut d, page) = document();
    let board = d.create(page, NodeKind::Frame, "Board", 0.0, 0.0, 80.0, 40.0).unwrap();
    d.get_mut(board).unwrap().fills = grey(255);
    let group = d.create(board, NodeKind::Group, "Group", 0.0, 0.0, 80.0, 40.0).unwrap();
    if shadow {
        let clear = Shadow { color: Color::new(0.0, 0.0, 0.0, 0.0), offset: (0.0, 0.0), radius: 0.0, spread: 0.0, ..Shadow::default() };
        d.get_mut(group).unwrap().effects = vec![Effect { kind: EffectKind::DropShadow(clear), visible: true }];
    }
    boxed(&mut d, group, (if after { 43.0 } else { 10.0 }, 0.0, 20.0, 40.0), 0);
    let id = blurred(&mut d, group, (30.0, 0.0, 13.0, 40.0), 20.0);
    if turned {
        d.get_mut(id).unwrap().transform = figcraft_geom::Affine::new([-1.0, 0.0, 0.0, 1.0, 43.0, 0.0]);
    }
    crate::render_node(&d, board, 1.0).unwrap().pixel(36, 20).unwrap().red()
}

/// The larger pixels of a box count from its corner, for a layer that is turned over from the other: an odd one out reaches past
/// the far end. What lies there is taken in only in a group that casts a shadow.
#[test]
fn an_odd_box_reaches_past_its_far_end() {
    for (after, turned, taken) in [(true, false, true), (true, true, false), (false, false, false), (false, true, true)] {
        let got = beside_in_a_group(after, turned, true);
        assert_eq!(got < 240, taken, "after {after}, turned {turned}: {got}");
        assert!(beside_in_a_group(after, turned, false) >= 254);
    }
}
