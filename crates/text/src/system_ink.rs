//! Letters drawn by the system itself (Core Text and Core Graphics, macOS), for text whose app
//! draws with them ([`TextData::system_text`](figcraft_doc::TextData::system_text)). Elsewhere, and
//! where this is off ([`set_system_ink`]), [`Glyph::pixel_path`] stands in for it.

use std::sync::atomic::{AtomicU8, Ordering};

use figcraft_geom::Affine;

use crate::layout::Glyph;

/// 0: as `FIGCRAFT_SYSTEM_TEXT` says (on unless it is `0` or `off`); 1: on; 2: off.
static INK: AtomicU8 = AtomicU8::new(0);

/// Let the system draw the letters of text whose app draws with it, or not. Has no effect but on macOS.
pub fn set_system_ink(on: bool) {
    INK.store(if on { 1 } else { 2 }, Ordering::Relaxed);
}

/// Whether [`glyph_cover`] draws.
pub fn system_ink() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    match INK.load(Ordering::Relaxed) {
        0 => {
            let on = !std::env::var("FIGCRAFT_SYSTEM_TEXT").is_ok_and(|v| matches!(v.as_str(), "0" | "off"));
            set_system_ink(on);
            on
        }
        v => v == 1,
    }
}

/// How much of each pixel of a `width` × `height` image `glyphs` cover, placed by `xf` (layout to
/// pixels), row by row, as the system draws them. The image is a part of one with `corner.0` more columns
/// before it and `corner.1` more rows after it: how the system rounds goes by the place on that. `None` where
/// it can't: another system, a font it can't read, or text that is flattened or on a path. Text that is `turned`, if only
/// all the way round, is drawn right where it lies.
pub fn glyph_cover(glyphs: &[&Glyph], (xf, turned): (Affine, bool), (width, height): (usize, usize), corner: (usize, usize)) -> Option<Vec<u8>> {
    if !system_ink() || width == 0 || height == 0 || glyphs.is_empty() {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::cover(glyphs, (xf, turned), (width, height), corner);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (xf, turned, corner);
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_graphics::base::kCGImageAlphaNone;
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::CGContext;
    use core_graphics::data_provider::CGDataProvider;
    use core_graphics::font::CGFont;
    use core_graphics::geometry::{CGAffineTransform, CGPoint};
    use figcraft_geom::{Affine, Point};

    use crate::fontdb::{Coords, Face};
    use crate::layout::Glyph;

    /// The bytes of a face, as the system reads them.
    struct Bytes(Arc<Face>);

    impl AsRef<[u8]> for Bytes {
        fn as_ref(&self) -> &[u8] {
            self.0.bytes.data()
        }
    }

    type Fonts = HashMap<(u32, Coords), Option<CGFont>>;

    /// The system puts a baseline up to a thousandth of a pixel below a whole one on that; files hold places in
    /// thousandths, and sums of them end a hair past it.
    const NOISE: f64 = 1e-8;

    /// The sine of a turn all the way round, as numbers of this kind have it.
    const HAIR_OF_A_TURN: f64 = 2.45e-16;

    /// The most fonts kept open.
    const MAX_FONTS: usize = 256;

    /// `face` at `coords` as the system's font.
    fn font(face: &Arc<Face>, coords: &Coords) -> Option<CGFont> {
        static FONTS: OnceLock<Mutex<Fonts>> = OnceLock::new();
        let mut fonts = FONTS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner);
        if fonts.len() >= MAX_FONTS {
            fonts.clear();
        }
        fonts.entry((face.id, coords.clone())).or_insert_with(|| open(face, coords)).clone()
    }

    fn open(face: &Arc<Face>, coords: &Coords) -> Option<CGFont> {
        // Core Graphics opens a collection's first face only.
        if face.index != 0 {
            return None;
        }
        let font = CGFont::from_data_provider(CGDataProvider::from_buffer(Arc::new(Bytes(face.clone())))).ok()?;
        if coords.is_empty() {
            return Some(font);
        }
        let values = values_at(face, coords)?;
        let axes = font.copy_variation_axes()?;
        if axes.len() as usize != values.len() {
            return None;
        }
        let name = CFString::from_static_string("kCGFontVariationAxisName");
        let pairs = axes
            .iter()
            .zip(values)
            .map(|(axis, v)| Some((axis.find(&name)?.downcast::<CFString>()?, CFNumber::from(v))))
            .collect::<Option<Vec<_>>>()?;
        CGFont::create_copy_from_variations(&font, &CFDictionary::from_CFType_pairs(&pairs)).ok()
    }

    /// The axis values that give `face` the normalized `coords`: those of one of its styles, or found by halving the range.
    pub(super) fn values_at(face: &Face, coords: &Coords) -> Option<Vec<f64>> {
        let mut values: Vec<f64> = face.axes.iter().map(|a| a.default).collect();
        for (i, axis) in face.axes.iter().enumerate() {
            let want = coords.get(i)?.to_f32();
            let mut at = |v: f64| {
                *values.get_mut(i)? = v;
                Some(face.coords(&values).get(i).map_or(0.0, |c| c.to_f32()))
            };
            // One that a style of the font has is meant exactly: the system counts finer than `coords` do.
            let named = face.instances.iter().filter_map(|n| n.coords.get(i).copied()).find(|v| at(*v) == Some(want));
            if let Some(v) = named {
                *values.get_mut(i)? = v;
                continue;
            }
            // The lowest and the highest value that give it: the middle of them.
            let mut edge = |past: fn(f32, f32) -> bool| {
                let (mut low, mut high) = (axis.min, axis.max);
                for _ in 0..40 {
                    let mid = (low + high) / 2.0;
                    if past(at(mid)?, want) { high = mid } else { low = mid }
                }
                Some((low + high) / 2.0)
            };
            let v = f64::midpoint(edge(|c, want| c >= want)?, edge(|c, want| c > want)?);
            let v = if (v - axis.default).abs() < 1e-3 {
                axis.default
            } else if (v - v.round()).abs() < 0.02 {
                v.round()
            } else {
                v
            };
            *values.get_mut(i)? = v;
        }
        Some(values)
    }

    /// Letters of one font and size after each other, and where they start.
    type Runs = Vec<(CGFont, f64, Vec<u16>, Vec<CGPoint>)>;

    pub fn cover(glyphs: &[&Glyph], (xf, turned): (Affine, bool), size: (usize, usize), (skip, foot): (usize, usize)) -> Option<Vec<u8>> {
        let xf = Affine::translate((skip as f64, 0.0)) * xf;
        let (width, height) = (skip + size.0, foot + size.1);
        let [a, b, c, d, ..] = xf.as_coeffs();
        if xf.determinant().abs() < 1e-9 || !xf.is_finite() {
            return None;
        }
        // Text that is turned, mirrored or stretched is drawn upright at its own size, in a context that is.
        let turned = turned || b != 0.0 || c != 0.0 || a <= 0.0 || (a - d).abs() >= 1e-9 * a;
        // Runs of one font and size, in order: of every other letter, and of those between, each on a picture of its own. Where
        // two neighbours share a pixel it shows the larger cover with some fonts ([`Face::larger_cover`]), but only once those are
        // registered with it. All letters of any other are on the first: how they meet is up to the system.
        let mut runs: [Runs; 2] = Default::default();
        let mut last: [Option<(u32, Coords, f64)>; 2] = [None, None];
        for (i, g) in glyphs.iter().enumerate() {
            let on = if g.face.larger_cover { i % 2 } else { 0 };
            let (Some(runs), Some(last)) = (runs.get_mut(on), last.get_mut(on)) else { continue };
            let own = Point::new(g.x, g.y);
            let (px, at) = if turned { (g.size, own) } else { (g.size * a, xf * own) };
            let gid = u16::try_from(g.gid).ok()?;
            if g.warp != Affine::IDENTITY || !(px.is_finite() && px > 0.0 && at.is_finite()) {
                return None;
            }
            let key = (g.face.id, g.coords.clone(), px);
            if last.as_ref() != Some(&key) {
                runs.push((font(&g.face, &g.coords)?, px, Vec::new(), Vec::new()));
                *last = Some(key);
            }
            if let Some(run) = runs.last_mut() {
                run.2.push(gid);
                run.3.push(CGPoint::new(at.x, if turned { -at.y } else { height as f64 - (at.y - NOISE) }));
            }
        }
        let drawn = |runs: &Runs| {
            let mut ctx = CGContext::create_bitmap_context(None, width, height, 8, width, &CGColorSpace::create_device_gray(), kCGImageAlphaNone);
            ctx.set_should_smooth_fonts(false);
            ctx.set_allows_font_smoothing(false);
            ctx.set_gray_fill_color(1.0, 1.0);
            if turned {
                ctx.set_should_subpixel_quantize_fonts(false);
                ctx.set_allows_font_subpixel_quantization(false);
                let [a, b, c, d, x, y] = xf.as_coeffs();
                // A turn all the way round leaves a hair in the matrix, and the system fits no letter to the pixels in such.
                let b = if b == 0.0 && c == 0.0 { HAIR_OF_A_TURN } else { b };
                ctx.concat_ctm(CGAffineTransform::new(a, -b, -c, d, x, height as f64 - y));
            }
            for (font, px, ids, at) in runs {
                core_text::font::new_from_CGFont(font, *px).draw_glyphs(ids, at, ctx.clone());
            }
            ctx.flush();
            Some(ctx.data().to_vec()).filter(|d| d.len() == width * height)
        };
        let [first, between] = &runs;
        let mut levels = drawn(first)?;
        if !between.is_empty() {
            levels.iter_mut().zip(drawn(between)?).for_each(|(a, b)| *a = b.max(*a));
        }
        Some(levels.chunks_exact(width).take(size.1).flat_map(|row| row.iter().skip(skip).copied()).collect())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use figcraft_doc::TextData;
    use figcraft_geom::Affine;

    /// The styles of a variable font are opened at their own axis values, whole or not.
    #[test]
    fn a_style_keeps_its_axis_values() {
        let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFCompact.ttf") else { return };
        let face = crate::fontdb::Face::from_bytes(crate::fontdb::FontBytes::Shared(std::sync::Arc::new(bytes)), 0, None, None).unwrap();
        assert!(face.instances.iter().flat_map(|n| &n.coords).any(|v| v.fract() != 0.0));
        // The font's own values have no coordinates: it is opened as it is for those.
        let styles = face.instances.iter().map(|n| (n, face.coords(&n.coords))).filter(|(_, c)| !c.is_empty());
        let mut found = 0;
        for (style, coords) in styles {
            assert_eq!(super::mac::values_at(&face, &coords).as_ref(), Some(&style.coords), "{}", style.name);
            found += 1;
        }
        assert!(found > 1);
    }

    /// Two letters that share pixels show the larger cover of the two there, with fonts that do.
    #[test]
    fn neighbours_that_meet_show_the_larger_cover() {
        crate::scan_system_fonts();
        let mut t = TextData::new("rr");
        t.style.font_size = 11.0;
        t.style.letter_spacing = figcraft_doc::LetterSpacing::Pixels(-2.0);
        t.system_text = true;
        let l = crate::layout(&t, None, None);
        let glyphs: Vec<_> = l.glyphs.iter().collect();
        let over = glyphs.iter().any(|g| !g.face.larger_cover);
        super::set_system_ink(true);
        let cover = |g: &[&crate::Glyph]| super::glyph_cover(g, (Affine::translate((4.3, 4.0)), false), (30, 24), (0, 0));
        let (Some(both), Some(one), Some(other)) = (cover(&glyphs), cover(&glyphs[..1]), cover(&glyphs[1..])) else { return };
        assert!(one.iter().zip(&other).any(|(a, b)| *a > 0 && *b > 0));
        assert!(over || both.iter().zip(one.iter().zip(&other)).all(|(c, (a, b))| c == a.max(b)));
    }

    /// A letter covers pixels while the system draws, on the baseline and nowhere else; none when it is off.
    #[test]
    fn the_system_draws_letters_unless_it_is_off() {
        crate::scan_system_fonts();
        let mut t = TextData::new("H");
        t.style.font_size = 40.0;
        t.system_text = true;
        let l = crate::layout(&t, None, None);
        let glyphs: Vec<_> = l.glyphs.iter().collect();
        let Some(base) = l.lines.first().map(|l| l.baseline.round() as usize) else { return };
        let cover = |xf| super::glyph_cover(&glyphs, (xf, false), (60, 60), (0, 0));
        super::set_system_ink(true);
        let Some(drawn) = cover(Affine::IDENTITY) else { return }; // A font the system can't open here.
        let row = |y: usize| drawn[y * 60..(y + 1) * 60].iter().map(|v| u32::from(*v)).sum::<u32>();
        assert!(row(base - 2) > 500 && row(base + 1) == 0, "{} over the baseline, {} under it", row(base - 2), row(base + 1));
        // Turned a quarter about the middle of the picture, it covers the pixels it does turned all the way round.
        let drawn = super::glyph_cover(&glyphs, (Affine::IDENTITY, true), (60, 60), (0, 0)).unwrap();
        let turned = cover(Affine::translate((60.0, 0.0)) * Affine::rotate(std::f64::consts::FRAC_PI_2)).unwrap();
        let off = |x: usize, y: usize| turned[x * 60 + 59 - y].abs_diff(drawn[y * 60 + x]);
        let far = (0..3600).filter(|i| off(i % 60, i / 60) > 60).count();
        assert!(far < 30, "{far} pixels");
        // Turned all the way round, it starts right where it lies, between pixels too.
        let across = |turned: bool, x: f64| {
            let xf = Affine::translate((x, 0.0));
            super::glyph_cover(&glyphs, (xf, turned), (60, 60), (0, 0)).unwrap()
        };
        assert_eq!(across(false, 5.0), across(false, 5.1));
        assert_ne!(across(true, 5.0), across(true, 5.1));
        super::set_system_ink(false);
        assert!(cover(Affine::IDENTITY).is_none());
        super::set_system_ink(true);
    }
}
