//! Background blurs on pages the system draws ([`crate::system_backdrop`]). What they should give comes from exports of
//! synthetic files of our own by an app that draws with the system's graphics.

use figcraft_color::{Color, Paint};
use figcraft_doc::{Blur, Document, Effect, EffectKind, NodeId, NodeKind, Shadow};
use tiny_skia::Pixmap;

use crate::system_backdrop::{Half, doubled, soften};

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
            soften(&mut p, sigma, |px| px);
            assert!(p.data().as_chunks::<4>().0.iter().all(|px| *px == [v, v, v, 255]), "{v}, {sigma}");
        }
    }
}

/// Eight pixels to a level: the blur leaves such a ramp as it is but for what its numbers lose on the way.
#[test]
fn a_ramp_loses_a_part_of_a_level() {
    let ramp: Vec<u8> = (0..2048).map(|x| (x / 8) as u8).collect();
    let mut p = row(&ramp);
    soften(&mut p, 8.0, |px| px);
    assert_eq!(
        reds(&p, 1)[1100..1124],
        [137, 137, 137, 137, 137, 137, 138, 138, 138, 138, 138, 138, 138, 138, 139, 139, 139, 139, 139, 139, 139, 139, 140, 140]
    );
}

/// Each pixel takes an eighth of the nearest beside it; next to a level that is a multiple of eight this turns round.
#[test]
fn a_picture_twice_as_large() {
    let wide = |greys: &[u8]| reds(&doubled(&Half { pix: row(greys), at: (0, 0) }, (greys.len() as u32 * 2, 2)).unwrap(), 0);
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
