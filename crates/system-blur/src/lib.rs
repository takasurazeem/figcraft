//! Gaussian blurs by the system itself: Core Image's, on macOS, in the 16-bit numbers that apps which draw with the system's
//! graphics have it work in. Everything here is `None` on other systems and where Core Image can't: the caller blurs by
//! itself then.

/// A picture of `width` by `height` pixels, in premultiplied RGBA of 8 bits.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// The part of it that is blurred, as if it were all: its first column and row, and how many. The system works on larger
    /// pixels for a wide blur, which count from there.
    pub part: [u32; 4],
}

impl<'a> Picture<'a> {
    /// A picture that is blurred whole.
    pub fn new(rgba: &'a [u8], width: u32, height: u32) -> Self {
        Self { rgba, width, height, part: [0, 0, width, height] }
    }

    /// Its number of pixels, if it holds that many and not too many for the system.
    fn pixels(&self) -> Option<usize> {
        const MOST: u32 = 16_384;
        let pixels = (self.width as usize).checked_mul(self.height as usize)?;
        let fits = (1..=MOST).contains(&self.width) && (1..=MOST).contains(&self.height);
        let [x, y, w, h] = self.part;
        let inside = w > 0 && h > 0 && x.checked_add(w)? <= self.width && y.checked_add(h)? <= self.height;
        (fits && inside && self.rgba.len() == pixels.checked_mul(4)?).then_some(pixels)
    }
}

/// `picture` blurred by a Gaussian of deviation `sigma` pixels, in the numbers from 0 to 255 that Core Image has, between
/// the levels too. The edges of its part go on past that, or with `alone` nothing is there.
pub fn numbers(picture: Picture<'_>, sigma: f64, alone: bool) -> Option<Vec<[f32; 4]>> {
    let pixels = picture.pixels().filter(|_| sigma.is_finite() && sigma > 0.0)?;
    #[cfg(target_os = "macos")]
    return mac::numbers(picture, sigma, alone, pixels);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (pixels, alone);
        None
    }
}

#[cfg(target_os = "macos")]
mod mac;

#[cfg(test)]
mod tests;
