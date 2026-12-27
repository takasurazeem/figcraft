//! What the system makes on whole pixels and then moves by a part of one, on pages it draws
//! ([`figcraft_doc::Document::system_drawing`]): soft shadows, blurred layers and what glass shows. Each pixel takes a share
//! of its neighbour, which isn't the part itself but goes by eighths of it. Measured in sixteenths, on what an app that draws with
//! the system's graphics exports.

use figcraft_geom::{Affine, Point};
use tiny_skia::Pixmap;

/// The shares from each eighth of a pixel on, across. Down they are read from the other end.
const SHARES: [f64; 8] = [0.0, 0.0, 0.125, 0.25, 0.5, 0.75, 0.875, 1.0];
/// How far short of a step a place may be and still count as on it, in pixels: files hold places in thousandths.
const HAIR: f64 = 1.5e-3;

/// The whole pixel `v` is on or past.
pub(crate) fn whole(v: f64) -> f64 {
    (v + HAIR).floor()
}

fn share(part: f64) -> f64 {
    SHARES.get(((part + HAIR) * 8.0).floor().max(0.0) as usize).copied().unwrap_or(1.0)
}

/// How far something that lies at `place` is made from there, to be on whole pixels, and the shares it is moved back by.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Step {
    /// From its place to whole pixels, to the left and up.
    pub back: (f64, f64),
    /// What each pixel takes of the one to its left, and of the one above.
    pub shares: (f64, f64),
    /// Whether that one is the nearer, across and down.
    past_half: (bool, bool),
}

impl Step {
    pub fn at(place: Point) -> Self {
        let part = |v: f64| {
            let part = v - whole(v);
            if part.is_finite() && part > HAIR { part } else { 0.0 }
        };
        let (x, y) = (part(place.x), part(place.y));
        // Down, what is right in the middle goes to the one above.
        let past_half = (x > 0.5 + HAIR, y > 0.5 - HAIR);
        Self { back: (-x, -y), shares: (share(x), if y > 0.0 { 1.0 - share(1.0 - y) } else { 0.0 }), past_half }
    }

    /// `xf`, moved so that what it places lies on whole pixels.
    pub fn whole(self, xf: Affine) -> Affine {
        Affine::translate(self.back) * xf
    }

    /// Moves `p`, made on whole pixels, to where it goes: down the columns and then along the rows, in whole levels. Nothing
    /// lies past its edges.
    pub fn mix(self, p: &mut Pixmap) {
        let (w, h) = (p.width() as usize, p.height() as usize);
        let px = p.data_mut().as_chunks_mut::<4>().0;
        if self.shares.1 > 0.0 {
            for i in (0..w * h).rev() {
                let above = i.checked_sub(w).and_then(|i| px.get(i)).copied().unwrap_or_default();
                if let Some(to) = px.get_mut(i) {
                    *to = std::array::from_fn(|c| mixed(to[c], above[c], self.shares.1, self.past_half.1));
                }
            }
        }
        if self.shares.0 > 0.0 {
            for row in px.chunks_exact_mut(w) {
                for i in (0..w).rev() {
                    let left = i.checked_sub(1).and_then(|i| row.get(i)).copied().unwrap_or_default();
                    if let Some(to) = row.get_mut(i) {
                        *to = std::array::from_fn(|c| mixed(to[c], left[c], self.shares.0, self.past_half.0));
                    }
                }
            }
        }
    }
}

/// `share` of `other` and the rest of `own`, as the system mixes two levels: the nearer of them (`other`, where it `is_nearer`) gives
/// up a part, and takes the same of the further one, each rounded down.
fn mixed(own: u8, other: u8, share: f64, is_nearer: bool) -> u8 {
    let (near, far, by) = if is_nearer { (other, own, 1.0 - share) } else { (own, other, share) };
    let part = |v: u8| (f64::from(v) * by).floor() as u8;
    near - part(near) + part(far)
}
