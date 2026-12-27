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
/// pixels), row by row, as the system draws them. `None` where it can't: another system, a font it
/// can't read, or text that is turned, mirrored, stretched or on a path.
pub fn glyph_cover(glyphs: &[&Glyph], xf: Affine, width: usize, height: usize) -> Option<Vec<u8>> {
    if !system_ink() || width == 0 || height == 0 || glyphs.is_empty() {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::cover(glyphs, xf, width, height);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = xf;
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
    use core_graphics::geometry::CGPoint;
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

    /// The axis values that give `face` the normalized `coords`, each found by halving its range.
    fn values_at(face: &Face, coords: &Coords) -> Option<Vec<f64>> {
        let mut values: Vec<f64> = face.axes.iter().map(|a| a.default).collect();
        for (i, axis) in face.axes.iter().enumerate() {
            let want = coords.get(i)?.to_f32();
            let mut at = |v: f64| {
                *values.get_mut(i)? = v;
                Some(face.coords(&values).get(i).map_or(0.0, |c| c.to_f32()))
            };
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

    pub fn cover(glyphs: &[&Glyph], xf: Affine, width: usize, height: usize) -> Option<Vec<u8>> {
        let [a, b, c, d, ..] = xf.as_coeffs();
        if b != 0.0 || c != 0.0 || a <= 0.0 || (a - d).abs() >= 1e-9 * a {
            return None;
        }
        // Runs of one font and size, in order.
        let mut runs: Vec<(CGFont, f64, Vec<u16>, Vec<CGPoint>)> = Vec::new();
        let mut last: Option<(u32, Coords, f64)> = None;
        for g in glyphs {
            let (px, at) = (g.size * a, xf * Point::new(g.x, g.y));
            let gid = u16::try_from(g.gid).ok()?;
            if g.warp != Affine::IDENTITY || !(px.is_finite() && px > 0.0 && at.is_finite()) {
                return None;
            }
            let key = (g.face.id, g.coords.clone(), px);
            if last.as_ref() != Some(&key) {
                runs.push((font(&g.face, &g.coords)?, px, Vec::new(), Vec::new()));
                last = Some(key);
            }
            if let Some(run) = runs.last_mut() {
                run.2.push(gid);
                run.3.push(CGPoint::new(at.x, height as f64 - at.y));
            }
        }
        let mut ctx = CGContext::create_bitmap_context(None, width, height, 8, width, &CGColorSpace::create_device_gray(), kCGImageAlphaNone);
        ctx.set_should_smooth_fonts(false);
        ctx.set_allows_font_smoothing(false);
        ctx.set_gray_fill_color(1.0, 1.0);
        for (font, px, ids, at) in &runs {
            core_text::font::new_from_CGFont(font, *px).draw_glyphs(ids, at, ctx.clone());
        }
        ctx.flush();
        (ctx.data().len() == width * height).then(|| ctx.data().to_vec())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use figcraft_doc::TextData;
    use figcraft_geom::Affine;

    /// A letter covers pixels while the system draws, on the baseline and nowhere else; none when it is off or the text is
    /// turned.
    #[test]
    fn the_system_draws_letters_unless_it_is_off() {
        crate::scan_system_fonts();
        let mut t = TextData::new("H");
        t.style.font_size = 40.0;
        t.system_text = true;
        let l = crate::layout(&t, None, None);
        let glyphs: Vec<_> = l.glyphs.iter().collect();
        let Some(base) = l.lines.first().map(|l| l.baseline.round() as usize) else { return };
        let cover = |xf| super::glyph_cover(&glyphs, xf, 60, 60);
        super::set_system_ink(true);
        let Some(drawn) = cover(Affine::IDENTITY) else { return }; // A font the system can't open here.
        let row = |y: usize| drawn[y * 60..(y + 1) * 60].iter().map(|v| u32::from(*v)).sum::<u32>();
        assert!(row(base - 2) > 500 && row(base + 1) == 0, "{} over the baseline, {} under it", row(base - 2), row(base + 1));
        assert!(cover(Affine::rotate(0.1)).is_none());
        super::set_system_ink(false);
        assert!(cover(Affine::IDENTITY).is_none());
        super::set_system_ink(true);
    }
}
