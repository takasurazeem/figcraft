//! Pictures scaled by the system itself (Core Graphics, macOS), on pages it draws, where its text
//! drawing is on ([`figcraft_text::system_ink`]). [`crate::resample::system`] stands in elsewhere.

use tiny_skia::Pixmap;

/// `src` (premultiplied) drawn at (`x`, `y`), `w` by `h` pixels large, on an empty `width` × `height`
/// image. `None` off macOS, and where the system can't.
pub(crate) fn draw(src: &Pixmap, (x, y): (f64, f64), (w, h): (f64, f64), (width, height): (u32, u32)) -> Option<Pixmap> {
    if !figcraft_text::system_ink() || ![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::draw(src, (x, y), (w, h), (width, height));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src, width, height);
        None
    }
}

/// `rgba`, the unpremultiplied sRGB pixels of a `w` × `h` picture, premultiplied in Display P3, as the system
/// converts them. `None` off macOS, and where the system can't.
pub(crate) fn in_display_p3(w: u32, h: u32, rgba: &[u8]) -> Option<Pixmap> {
    if !figcraft_text::system_ink() || rgba.len() != w as usize * h as usize * 4 {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::in_display_p3(w, h, rgba);
    #[cfg(not(target_os = "macos"))]
    None
}

/// The samples of a `w` × `h` picture (unpremultiplied RGBA, of 8 bits, or of 16 as this computer holds them) in the
/// colour space the system knows by `name`, as it draws them in sRGB: premultiplied, in 8 bits. `None` off macOS, and
/// where the system can't.
pub(crate) fn in_srgb(name: &'static str, (w, h): (u32, u32), samples: &[u8]) -> Option<Pixmap> {
    let pixels = (w as usize).checked_mul(h as usize)?;
    if !figcraft_text::system_ink() || pixels == 0 || samples.len() / 4 / pixels * 4 * pixels != samples.len() {
        return None;
    }
    let bytes = samples.len() / pixels / 4;
    if !matches!(bytes, 1 | 2) {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::in_srgb(name, (w, h), samples, bytes);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = name;
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Arc;

    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    use core_graphics::base::{
        kCGBitmapByteOrder16Big, kCGBitmapByteOrder16Little, kCGImageAlphaLast, kCGImageAlphaPremultipliedLast, kCGRenderingIntentDefault,
    };
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::CGContext;
    use core_graphics::data_provider::CGDataProvider;
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_graphics::image::CGImage;
    use tiny_skia::Pixmap;

    pub fn draw(src: &Pixmap, (x, y): (f64, f64), (w, h): (f64, f64), (width, height): (u32, u32)) -> Option<Pixmap> {
        let mut out = Pixmap::new(width, height)?;
        let space = CGColorSpace::create_device_rgb();
        let (iw, ih) = (src.width() as usize, src.height() as usize);
        let bytes = CGDataProvider::from_buffer(Arc::new(src.data().to_vec()));
        let image = CGImage::new(iw, ih, 8, 32, iw * 4, &space, kCGImageAlphaPremultipliedLast, &bytes, true, kCGRenderingIntentDefault);
        let (cw, ch) = (width as usize, height as usize);
        let mut ctx = CGContext::create_bitmap_context(None, cw, ch, 8, cw * 4, &space, kCGImageAlphaPremultipliedLast);
        ctx.draw_image(CGRect::new(&CGPoint::new(x, f64::from(height) - y - h), &CGSize::new(w, h)), &image);
        ctx.flush();
        let drawn = ctx.data();
        if drawn.len() != out.data().len() {
            return None;
        }
        out.data_mut().copy_from_slice(drawn);
        Some(out)
    }

    /// The names of the framework's constants are what they hold.
    fn space(name: &'static str) -> Option<CGColorSpace> {
        CGColorSpace::create_with_name(CFString::from_static_string(name).as_concrete_TypeRef())
    }

    pub fn in_display_p3(w: u32, h: u32, rgba: &[u8]) -> Option<Pixmap> {
        converted((w, h), rgba, 1, (&space("kCGColorSpaceSRGB")?, &space("kCGColorSpaceDisplayP3")?))
    }

    pub fn in_srgb(name: &'static str, size: (u32, u32), samples: &[u8], bytes: usize) -> Option<Pixmap> {
        converted(size, samples, bytes, (&space(name)?, &space("kCGColorSpaceSRGB")?))
    }

    /// `samples`, of `bytes` bytes each, drawn once at their size from one colour space on a picture in another.
    fn converted((w, h): (u32, u32), samples: &[u8], bytes: usize, (from, to): (&CGColorSpace, &CGColorSpace)) -> Option<Pixmap> {
        let mut out = Pixmap::new(w, h)?;
        let (cw, ch) = (w as usize, h as usize);
        let order = match bytes {
            1 => 0,
            _ if cfg!(target_endian = "big") => kCGBitmapByteOrder16Big,
            _ => kCGBitmapByteOrder16Little,
        };
        let data = CGDataProvider::from_buffer(Arc::new(samples.to_vec()));
        let (bits, row) = (bytes * 8, cw * 4 * bytes);
        let image = CGImage::new(cw, ch, bits, bits * 4, row, from, kCGImageAlphaLast | order, &data, false, kCGRenderingIntentDefault);
        let mut ctx = CGContext::create_bitmap_context(None, cw, ch, 8, cw * 4, to, kCGImageAlphaPremultipliedLast);
        ctx.draw_image(CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(f64::from(w), f64::from(h))), &image);
        ctx.flush();
        let drawn = ctx.data();
        if drawn.len() != out.data().len() {
            return None;
        }
        out.data_mut().copy_from_slice(drawn);
        Some(out)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::in_srgb;

    /// Pixels of a deep picture in Display P3, opaque and not, as Core Graphics draws them in an sRGB picture (worked out
    /// with it apart from this).
    #[test]
    fn a_deep_picture_converts_in_one_draw() {
        let samples: [u16; 12] = [13107, 39321, 19661, 65535, 13107, 39321, 19661, 30000, 60000, 20000, 1000, 9000];
        let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let drawn = in_srgb("kCGColorSpaceDisplayP3", (3, 1), &bytes).unwrap();
        assert_eq!(drawn.data(), [0, 156, 66, 255, 0, 72, 30, 117, 35, 8, 0, 35]);
        assert!(in_srgb("no such space", (3, 1), &bytes).is_none());
        assert!(in_srgb("kCGColorSpaceDisplayP3", (3, 1), &bytes[..20]).is_none());
    }
}
