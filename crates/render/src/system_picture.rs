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

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Arc;

    use core_graphics::base::{kCGImageAlphaPremultipliedLast, kCGRenderingIntentDefault};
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
}
