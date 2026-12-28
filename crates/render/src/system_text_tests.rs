//! Text that came from an app drawing with the system's own text drawing
//! ([`figcraft_doc::TextData::system_text`]) has its letters on whole pixels, in what is drawn.

use super::paint_behaviour_tests::page;
use super::*;
use figcraft_doc::{NodeKind, TextData};

/// A black `H` of `size` at `y` on a grey page, changed by `edit`.
fn letter(size: f64, y: f64, edit: impl FnOnce(&mut figcraft_doc::Node, &mut TextData)) -> Pixmap {
    let (d, p, _) = scene(size, y, edit);
    whole(&d, p)
}

const VIEW: View = View { origin: (0.0, 0.0), scale: 1.0, width: 100, height: 100 };

fn whole(d: &Document, p: NodeId) -> Pixmap {
    render_view(d, p, &VIEW, &Options::default()).unwrap()
}

/// [`letter`]'s document, page and text.
fn scene(size: f64, y: f64, edit: impl FnOnce(&mut figcraft_doc::Node, &mut TextData)) -> (Document, NodeId, NodeId) {
    figcraft_text::scan_system_fonts();
    let (mut d, p) = page();
    let id = d.create(p, NodeKind::Text(TextData::new("H").into()), "T", 20.0, y, 1.0, 1.0).unwrap();
    let mut t = TextData::new("H");
    t.style.font_size = size;
    let n = d.get_mut(id).unwrap();
    edit(n, &mut t);
    n.kind = NodeKind::Text(t.into());
    if let Some(size) = figcraft_text::auto_size(n) {
        (n.width, n.height) = size;
    }
    (d, p, id)
}

/// The rows of a black `H` (of `size`) at `y` that are neither all background nor as dark as its
/// stems; `None` when nothing dark is drawn.
fn soft_rows(system_text: bool, size: f64, y: f64) -> Option<usize> {
    let pix = letter(size, y, |_, t| t.system_text = system_text);
    let darkest = |y: u32| (0..100).map(|x| pix.pixel(x, y).unwrap().red()).min().unwrap_or(255);
    let rows: Vec<u8> = (0..100).map(darkest).collect();
    let page = rows[0].saturating_sub(4);
    let stems = *rows.iter().min()?;
    (stems <= 128).then(|| rows.iter().filter(|r| **r < page && **r > stems.saturating_add(8)).count())
}

#[test]
fn letters_drawn_as_the_system_draws_them_stand_on_a_whole_pixel() {
    // A baseline can't be on a whole pixel at both of two places half a pixel apart.
    let rows = |system| [20.1, 20.6].map(|y| soft_rows(system, 40.0, y));
    let [Some(c), Some(d)] = rows(false) else { return }; // No font.
    let [Some(a), Some(b)] = rows(true) else { panic!("the letter isn't drawn") };
    assert_eq!(a, b, "the same letter wherever its box falls between pixels");
    assert!(a.max(b) <= 1, "only the top may fall within a pixel: {a} soft rows");
    assert!(c.max(d) == 2, "as designed, the baseline falls within a pixel too: {c}, {d}");
}

/// An inner shadow lies on the letters as they are drawn: a black one all over a white letter
/// leaves none of it white where the letter covers whole pixels.
#[test]
fn an_inner_shadow_lies_on_the_letters_as_drawn() {
    use figcraft_color::{Color, Paint};
    use figcraft_doc::{Effect, EffectKind, Shadow};
    for y in [20.1, 20.3, 20.6, 20.8] {
        let plain = letter(40.0, y, |_, t| t.system_text = true);
        let shaded = letter(40.0, y, |n, t| {
            t.system_text = true;
            n.fills = vec![Paint::solid(Color::WHITE)];
            let far = Shadow { color: Color::BLACK, offset: (100.0, 0.0), radius: 0.0, ..Shadow::default() };
            n.effects = vec![Effect { kind: EffectKind::InnerShadow(far), visible: true }];
        });
        for (i, (p, s)) in plain.pixels().iter().zip(shaded.pixels()).enumerate() {
            assert!(p.red() > 2 || s.red() < 8, "at {y}, ({}, {}): {}", i % 100, i / 100, s.red());
        }
    }
}

/// Drop shadows hide behind the letters, and spread from them, as they are drawn: letters on the
/// same pixels have the same shadow wherever their box falls between pixels.
#[test]
fn a_drop_shadow_goes_by_the_letters_as_drawn() {
    use figcraft_color::{Color, Paint};
    use figcraft_doc::{Effect, EffectKind, Shadow};
    let shaded = |y: f64, spread: f64| {
        letter(40.0, y, |n, t| {
            t.system_text = true;
            n.fills = vec![Paint::solid(Color::WHITE)];
            let s = Shadow { color: Color::BLACK, offset: (0.0, 0.0), radius: 0.0, spread, show_behind: false, ..Shadow::default() };
            n.effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: true }];
        })
    };
    let plain = |y: f64| letter(40.0, y, |_, t| t.system_text = true);
    let off = |a: &Pixmap, b: &Pixmap| a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b)).max();
    let ys: Vec<f64> = (0..10).map(|i| 20.0 + f64::from(i) / 10.0).collect();
    let mut pairs = 0;
    for w in ys.windows(2).filter(|w| off(&plain(w[0]), &plain(w[1])) == Some(0)) {
        pairs += 1;
        for spread in [0.0, 3.0] {
            assert!(off(&shaded(w[0], spread), &shaded(w[1], spread)) <= Some(1), "spread {spread} at {w:?}");
        }
    }
    assert!(pairs > 5, "{pairs}");
}

/// Text on a path is drawn as designed, even where a level path runs along its own baseline.
#[test]
fn letters_on_a_path_are_as_designed() {
    figcraft_text::scan_system_fonts();
    let mut own = TextData::new("H");
    (own.style.font_size, own.system_text) = (40.0, true);
    let level = figcraft_text::layout(&own, None, None).lines[0].baseline;
    let mut line = figcraft_geom::BezPath::new();
    line.move_to((0.0, level));
    line.line_to((60.0, level));
    let draw = |system| {
        letter(40.0, 20.3, |_, t| {
            (t.system_text, t.auto_resize) = (system, figcraft_doc::TextAutoResize::None);
            t.path = Some(Box::new(figcraft_doc::TextPath::new(&line)));
        })
    };
    let off = draw(true).data().iter().zip(draw(false).data()).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(off <= Some(2), "{off:?}");
}

/// A blurred backdrop shows through the letters as they are drawn: letters on the same pixels
/// have the same behind them wherever their box falls between pixels.
#[test]
fn a_blurred_backdrop_shows_through_the_letters_as_drawn() {
    use figcraft_color::{Color, Paint};
    use figcraft_doc::{Blur, Effect, EffectKind};
    let pane = |y: f64, blurred: bool| {
        let (mut d, p, id) = scene(40.0, y, |n, t| {
            t.system_text = true;
            if blurred {
                n.fills = vec![Paint { opacity: 0.1, ..Paint::solid(Color::WHITE) }];
                n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(Blur::uniform(8.0)), visible: true }];
            }
        });
        for x in 0..25 {
            let s = d.create(p, NodeKind::Rectangle, "Stripe", f64::from(x) * 4.0, 0.0, 2.0, 100.0).unwrap();
            d.get_mut(s).unwrap().fills = vec![Paint::solid(Color::from_hex("#ff0000").unwrap())];
        }
        d.reorder(id, 25).unwrap();
        whole(&d, p)
    };
    let off = |a: &Pixmap, b: &Pixmap| a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b)).max();
    let ys: Vec<f64> = (0..10).map(|i| 20.0 + f64::from(i) / 10.0).collect();
    let mut pairs = 0;
    for w in ys.windows(2).filter(|w| off(&pane(w[0], false), &pane(w[1], false)) == Some(0)) {
        pairs += 1;
        let worst = off(&pane(w[0], true), &pane(w[1], true));
        assert!(worst <= Some(1), "at {w:?}: {worst:?}");
    }
    assert!(pairs > 5, "{pairs}");
}

/// What a text casts in an export that has it as vectors is drawn from its letters as designed.
#[test]
fn text_drawn_for_a_vector_export_has_its_letters_as_designed() {
    let (d, _, id) = scene(40.0, 20.3, |_, t| t.system_text = true);
    let n = d.node(id).unwrap();
    let mut want = Pixmap::new(100, 100).unwrap();
    let (path, rule) = node_outline(&d, n).unwrap();
    if figcraft_text::db().write().unwrap().default_face().is_none() {
        return;
    }
    let path = draw::ts_path(&path).expect("letters");
    let xf = tiny_skia::Transform::from_translate(20.0, 20.3);
    want.fill_path(&path, &tiny_skia::Paint { anti_alias: true, ..Default::default() }, rule, xf, None);
    let off = |how| {
        let got = render_alone(&d, id, &VIEW, how, false).unwrap();
        want.pixels().iter().zip(got.pixels()).map(|(a, b)| a.alpha().abs_diff(b.alpha())).max().unwrap()
    };
    assert!(off(Alone::Plain) <= 2 && off(Alone::WithEffects) > 20, "{} {}", off(Alone::Plain), off(Alone::WithEffects));
}

/// In an export of a page the system draws, an emoji of system text is a picture its font holds,
/// scaled as the system scales images, from its own place between the pixels.
#[test]
fn an_emoji_is_scaled_from_the_picture_its_font_holds() {
    let (mut d, p, id) = scene(20.0, 20.3, |_, t| t.system_text = true);
    if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
        *system_drawing = true;
    }
    let n = d.get_mut(id).unwrap();
    let NodeKind::Text(t) = &mut n.kind else { panic!("not a text") };
    t.characters = "\u{1F600}".into();
    let n = n.clone();
    let (layout, dy) = figcraft_text::layout_node(&n).unwrap();
    let Some((held, place)) = layout.glyphs.first().and_then(|g| g.pixel_picture(n.transform * Affine::translate((0.0, dy)))) else {
        return; // No emoji font with pictures.
    };
    let picture = tiny_skia::PixmapRef::from_bytes(&held.rgba, held.width, held.height).unwrap().to_owned();
    let area = tiny_skia::IntRect::from_xywh(0, 0, 100, 100).unwrap();
    let want = crate::resample::system(&picture, draw::ts_transform(place), area, area.to_rect(), crate::resample::Edge::Shared).unwrap();
    let opts = Options { lod: false, background: Some(Color::TRANSPARENT), ..Options::default() };
    let got = render_view(&d, p, &VIEW, &opts).unwrap();
    assert!(want.pixels().iter().any(|c| c.alpha() == 255));
    let far = got.data().iter().zip(want.data()).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(far.is_some_and(|f| f <= 1), "{far:?}");
}

/// The system fills each letter by itself: where two cover the same part of a pixel, the second takes
/// its share of what the first left. Drawn as one outline, two in one place are as dark as one. So they are in the system's own
/// drawing of a font that isn't variable, which shows the larger cover of two neighbours.
#[test]
fn each_letter_is_filled_by_itself_on_a_page_the_system_draws() {
    let ink = |text: &str, system: bool| {
        let (mut d, p, id) = scene(41.0, 20.0, |_, t| t.system_text = true);
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
            *system_drawing = system;
        }
        let n = d.get_mut(id).unwrap();
        // The system's text has a whole width; the letter's own isn't.
        let (layout, _) = figcraft_text::layout_node(n).unwrap();
        let advance = layout.lines[0].width;
        let NodeKind::Text(t) = &mut n.kind else { panic!("not a text") };
        t.characters = text.into();
        // Each letter on the one before.
        t.style.letter_spacing = figcraft_doc::LetterSpacing::Pixels(-advance);
        let pix = render_view(&d, p, &VIEW, &Options { lod: false, ..Options::default() }).unwrap();
        pix.pixels().iter().map(|c| 255 - u64::from(c.red())).sum::<u64>()
    };
    let (d, _, id) = scene(41.0, 20.0, |_, _| {});
    let Some((layout, _)) = figcraft_text::layout_node(d.node(id).unwrap()).filter(|(l, _)| !l.to_path().elements().is_empty()) else {
        return; // No font.
    };
    let larger = figcraft_text::system_ink() && layout.glyphs.iter().all(|g| g.face.axes.is_empty());
    assert!(ink("H", true) > ink("", true), "it is drawn");
    if larger {
        assert_eq!(ink("HH", true), ink("H", true), "the larger cover");
    } else {
        assert!(ink("HH", true) > ink("H", true), "the edges are drawn twice");
    }
    assert_eq!(ink("HH", false), ink("H", false), "one outline");
}

/// Letters drawn as shapes stay as designed: both their ends fall between pixels.
#[test]
fn letters_drawn_as_shapes_keep_their_place() {
    let soft = |outlined: figcraft_doc::TextOutlined| {
        let pix = letter(40.0, 20.1, |_, t| (t.system_text, t.outlined) = (true, outlined));
        pix.data().to_vec()
    };
    use figcraft_doc::TextOutlined::{Letters, No, Shape};
    let (on_pixels, letters) = (soft(No), soft(Letters));
    if on_pixels.iter().all(|v| *v == on_pixels[0]) {
        return; // No font.
    }
    assert_eq!(letters, soft(Shape));
    assert_ne!(letters, on_pixels);
}

/// What a text counts for in an export of a page the system draws: by itself, the pixels its letters
/// are in; in a frame, its box from its first line down, wider where a letter leaves it at a side.
/// On other pages it is the box either way.
#[test]
fn a_text_counts_for_its_letters_in_an_export() {
    let bounds = |system: bool, alone: bool, edit: &dyn Fn(&mut figcraft_doc::Node)| {
        let (mut d, p, id) = scene(40.0, 20.0, |_, t| t.system_text = true);
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
            *system_drawing = system;
        }
        edit(d.get_mut(id).unwrap());
        let n = d.node(id).unwrap();
        let (layout, dy) = figcraft_text::layout_node(n)?;
        let ink = figcraft_geom::Shape::bounding_box(&layout.to_path());
        // (Room to the left of the text's box, for a letter that leaves it there.)
        let frame = d.create(p, NodeKind::Group, "Group", 0.0, 0.0, 1.0, 1.0).unwrap();
        if !alone {
            d.reparent(id, frame, None).unwrap();
        }
        let of = if alone { id } else { frame };
        let n = d.node(id).unwrap();
        (ink.width() > 0.0).then(|| (export_bounds(&d, of).unwrap(), Rect::new(ink.x0, ink.y0 + dy, ink.x1, ink.y1 + dy), (n.width, n.height)))
    };
    let Some((b, ink, _)) = bounds(true, true, &|_| {}) else { return }; // No font.
    // The capital's height, not the line's.
    assert!((b.height() - ink.height()).abs() < 2.0, "{b:?} for {ink:?}");
    let (b, _, size) = bounds(false, true, &|_| {}).unwrap();
    assert_eq!((b.width(), b.height()), size, "elsewhere, the box");
    // In a frame: all of the box, and no more above where the lines start lower.
    let (b, _, size) = bounds(true, false, &|_| {}).unwrap();
    assert_eq!((b.width(), b.height()), size);
    let low = |n: &mut figcraft_doc::Node| {
        n.height += 30.0;
        if let NodeKind::Text(t) = &mut n.kind {
            (t.auto_resize, t.align_v) = (figcraft_doc::TextAutoResize::None, figcraft_doc::TextAlignV::Bottom);
        }
    };
    let (b, _, (_, h)) = bounds(true, false, &low).unwrap();
    assert_eq!(b.y1, 20.0 + h);
    assert!((b.y0 - 50.0).abs() <= 1.0, "from the first line down: {b:?}");
}

/// Turned text, and text with an emoji, which has no outline, count with their boxes in an export.
#[test]
fn text_without_plain_letters_counts_with_its_box() {
    let bounds = |system: bool, characters: &str, turn: f64| {
        let (mut d, p, id) = scene(40.0, 20.0, |_, t| (t.system_text, t.characters) = (true, characters.into()));
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
            *system_drawing = system;
        }
        d.get_mut(id).unwrap().transform *= Affine::rotate(turn);
        export_bounds(&d, id).unwrap()
    };
    for (characters, turn) in [("H\u{1F600}", 0.0), ("H", 0.3)] {
        let (system, other) = (bounds(true, characters, turn), bounds(false, characters, turn));
        // Whole pixels round the same box.
        assert!(
            (system.width() - other.width()).abs() < 2.0 && (system.height() - other.height()).abs() < 2.0,
            "{characters}: {system:?}, {other:?}"
        );
    }
}

/// Under an opaque fill a text's others don't show, at the edges of its letters neither.
#[test]
fn opaque_fills_of_a_text_dont_add_up() {
    let drawn = |fills: usize| {
        let (mut d, page, _) = scene(40.0, 20.0, |n, t| {
            t.system_text = true;
            n.fills = vec![figcraft_color::Paint::solid(figcraft_color::Color::BLACK); fills];
        });
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(page).unwrap().kind {
            *system_drawing = true;
        }
        render_view(&d, page, &VIEW, &Options::default()).unwrap()
    };
    // More than one are drawn as a shape: two are as heavy as three.
    assert!(drawn(2).data() == drawn(3).data());
}

/// On a page the system draws, a blurred backdrop is cut by the letters as designed, and those of a text with more than
/// one fill are drawn so: they move with their box. With one fill they stand on whole pixels.
#[test]
fn letters_drawn_as_shapes_move_with_their_box() {
    use figcraft_color::{Color, Paint};
    use figcraft_doc::{Blur, Effect, EffectKind};
    let drawn = |y: f64, fills: usize, blurred: bool| {
        let (mut d, p, id) = scene(40.0, y, |n, t| {
            t.system_text = true;
            n.fills = vec![Paint { opacity: if blurred { 0.1 } else { 0.5 }, ..Paint::solid(Color::WHITE) }; fills];
            if blurred {
                n.effects = vec![Effect { kind: EffectKind::BackgroundBlur(Blur::uniform(8.0)), visible: true }];
            }
        });
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
            *system_drawing = true;
        }
        for x in 0..25 {
            let s = d.create(p, NodeKind::Rectangle, "Stripe", f64::from(x) * 4.0, 0.0, 2.0, 100.0).unwrap();
            d.get_mut(s).unwrap().fills = vec![Paint::solid(Color::BLACK)];
        }
        d.reorder(id, 25).unwrap();
        render_view(&d, p, &VIEW, &Options { lod: false, ..Options::default() }).unwrap()
    };
    let off = |fills, blurred| {
        let (a, b) = (drawn(20.1, fills, blurred), drawn(20.3, fills, blurred));
        a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    };
    if drawn(20.0, 1, false).data() == drawn(20.0, 0, false).data() {
        return; // No font.
    }
    assert_eq!(off(1, false), 0);
    assert!(off(2, false) > 10 && off(1, true) > 10);
}

/// An emoji's picture starts on a whole pixel from the top.
#[test]
fn an_emoji_starts_on_a_whole_pixel() {
    let (d, _, id) = scene(21.0, 20.0, |_, t| t.system_text = true);
    let mut n = d.node(id).unwrap().clone();
    let NodeKind::Text(t) = &mut n.kind else { panic!("not a text") };
    t.characters = "\u{1F600}".into();
    let (layout, _) = figcraft_text::layout_node(&n).unwrap();
    for y in [0.0, 0.3, 0.6] {
        let Some((_, place)) = layout.glyphs.first().and_then(|g| g.pixel_picture(Affine::translate((0.0, y)))) else { return };
        let top = place.as_coeffs()[5];
        assert!((top - top.round()).abs() < 1e-9, "{y}: {top}");
    }
}

/// What of a text's letters lies past its box isn't drawn where its lines don't fit that, and none of them where they start
/// more than the box's height above it. In a file its app saved, a pixel at either side of the box shows too.
#[test]
fn letters_past_their_box_are_cut() {
    use figcraft_color::{Color, Paint};
    let drawn = |(width, height): (f64, f64), bottom: bool, ink: Option<[f64; 4]>| {
        let (mut d, p, id) = scene(40.0, 20.0, |n, t| {
            t.system_text = true;
            t.auto_resize = figcraft_doc::TextAutoResize::None;
            t.saved_ink = ink;
            if bottom {
                t.align_v = figcraft_doc::TextAlignV::Bottom;
            }
            n.fills = vec![Paint::solid(Color::BLACK)];
        });
        if let NodeKind::Page { system_drawing, .. } = &mut d.get_mut(p).unwrap().kind {
            *system_drawing = true;
        }
        let n = d.get_mut(id).unwrap();
        (n.width, n.height) = (width, height);
        render_view(&d, p, &VIEW, &Options { lod: false, background: Some(Color::TRANSPARENT), ..Options::default() }).unwrap()
    };
    let rows = |height: f64, bottom: bool, ink: Option<[f64; 4]>| {
        let pix = drawn((60.0, height), bottom, ink);
        let inked = |y: &u32| (0..100).any(|x| pix.pixel(x, *y).unwrap().alpha() > 0);
        ((0..100).find(inked), (0..100).rev().find(inked))
    };
    let (Some(top), Some(end)) = rows(60.0, false, None) else { return }; // No font.
    let half = f64::from(top - 20 + (end - top) / 2);
    assert_eq!(rows(half, false, None), (Some(top), Some(19 + half as u32)));
    assert_eq!(rows(half, false, Some([0.0; 4])).1, Some(19 + half as u32));
    let last_column = |ink: Option<[f64; 4]>| {
        let pix = drawn((10.0, 60.0), false, ink);
        (0..100).rev().find(|x| (0..100).any(|y| pix.pixel(*x, y).unwrap().alpha() > 0))
    };
    assert_eq!([last_column(None), last_column(Some([0.0; 4]))], [Some(29), Some(30)]);
    // The end of the letters is at the end of the box then; far enough up, nothing is.
    assert_eq!(rows(30.0, true, None).0, Some(20));
    assert_eq!(rows(6.0, true, None), (None, None));
}

/// Letters fitted to whole pixels cast a soft shadow as if they weren't.
#[test]
fn fitted_letters_cast_the_shadow_of_the_designed() {
    use figcraft_doc::{Effect, EffectKind, Shadow};
    // How much ink there is on the letters' rows and on the shadow's, 40 below.
    let ink = |system: bool| {
        let pix = letter(11.0, 20.0, |n, t| {
            t.characters = "oxen".into();
            t.system_text = system;
            let s = Shadow { color: Color::BLACK, offset: (0.0, 40.0), radius: 10.0, spread: 0.0, from_outline: true, ..Shadow::default() };
            n.effects = vec![Effect { kind: EffectKind::DropShadow(s), visible: true }];
        });
        let page = f64::from(pix.pixel(0, 0).unwrap().red());
        let sum = |rows: std::ops::Range<u32>| {
            rows.flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| page - f64::from(pix.pixel(x, y).unwrap().red())).sum::<f64>()
        };
        [sum(10..40), sum(40..100)]
    };
    let ([letters, shadow], [fitted, cast]) = (ink(false), ink(true));
    // No font, or none it fits.
    if letters < 100.0 || (fitted / letters - 1.0).abs() < 0.02 {
        return;
    }
    assert!((cast / shadow - 1.0).abs() < 0.015, "{letters}, {fitted}: {shadow}, {cast}");
}
