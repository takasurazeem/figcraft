//! What a path covers of each pixel, worked out by the system itself (Core Graphics, macOS), on pages it
//! draws, where its text drawing is on ([`figcraft_text::system_ink`]). [`crate::area`] stands in elsewhere:
//! as exact, but a cover right between two levels goes to either in the system, by the way it adds up.

use figcraft_geom::{Affine, BezPath};
use tiny_skia::{FillRule, Path, Transform};

/// An outline to draw: as tiny-skia holds it, its points in single precision, and as it was worked out, with
/// what places that on the pixels. The system draws from the latter: a cover right between two levels goes by
/// the last digits.
#[derive(Clone, Copy)]
pub(crate) struct Exact<'a> {
    pub path: &'a Path,
    pub own: Option<(&'a BezPath, Affine)>,
    /// The image it ends up on; the pixmap it is drawn on where none is told.
    pub on: Option<Image>,
}

/// Where a pixmap that is drawn on lies on the image it ends up on: the system rounds by the place on that.
#[derive(Clone, Copy)]
pub(crate) struct Image {
    /// The pixmap's top-left.
    pub at: (i32, i32),
    /// The image's size.
    pub size: (i32, i32),
}

/// The largest image (pixels) of the system's that starts where the whole one does.
const MOST_PIXELS: usize = 1 << 24;

impl Image {
    /// The image `pix` ends up on, itself or that of the surfaces `under` it.
    pub fn of(pix: &tiny_skia::Pixmap, mut under: Option<&crate::backdrop::Under>) -> Self {
        let mut image = Image { at: (0, 0), size: (pix.width() as i32, pix.height() as i32) };
        while let Some(u) = under {
            image = Image { at: (image.at.0 + u.at.0, image.at.1 + u.at.1), size: (u.pix.width() as i32, u.pix.height() as i32) };
            under = u.below;
        }
        image
    }

    /// How many columns of the image lie before the `w` × `h` pixels of the pixmap from (`x`, `y`), and how many rows
    /// after them: the system's own image starts there, and how it rounds goes by the place on it. None where they
    /// lie off it, or it is huge.
    pub fn corner(self, (x, y): (i32, i32), (w, h): (u32, u32)) -> (usize, usize) {
        let before = usize::try_from(self.at.0 + x);
        let after = usize::try_from(self.size.1 - self.at.1 - y - h as i32);
        match (before, after) {
            (Ok(x), Ok(y)) if (x + w as usize).saturating_mul(y + h as usize) <= MOST_PIXELS => (x, y),
            _ => (0, 0),
        }
    }

    /// For a pixmap whose top-left lies at `at` on this one.
    pub fn at_pixel(self, at: (i32, i32)) -> Self {
        Image { at: (self.at.0 + at.0, self.at.1 + at.1), ..self }
    }
}

impl<'a> From<&'a Path> for Exact<'a> {
    fn from(path: &'a Path) -> Self {
        Exact { path, own: None, on: None }
    }
}

impl<'a> Exact<'a> {
    /// `path`, held as `flat`, placed by `xf`.
    pub fn new(flat: &'a Path, path: &'a BezPath, xf: Affine) -> Self {
        Exact { path: flat, own: Some((path, xf)), on: None }
    }

    /// The same outline, on `image`.
    pub fn on(self, image: Image) -> Self {
        Exact { on: Some(image), ..self }
    }

    /// The same outline, its pixels counted from `at`.
    pub fn at_pixel(self, at: (i32, i32)) -> Self {
        let back = Affine::translate((-f64::from(at.0), -f64::from(at.1)));
        Exact { own: self.own.map(|(p, xf)| (p, back * xf)), on: self.on.map(|i| i.at_pixel(at)), ..self }
    }
}

/// Which way up the system's own image lies: its rows go up from the bottom, those of ours down from the top.
#[derive(Clone, Copy)]
pub(crate) enum Rows {
    /// As the app's exports draw: the image stands on its last row.
    Up(Image),
    /// As they cast shadows: the image is upside down, and is turned over once it is drawn. What rounds one way
    /// at a shape's top does at its bottom then.
    Down,
}

/// The cover of `path`, placed by `xf` (path to the pixels of the image), of each pixel of the
/// `w` × `h` ones from (`x`, `y`), row by row. `None` off macOS, and where the system can't.
pub(crate) fn cover(path: Exact, rule: FillRule, xf: Transform, rows: Rows, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
    if !figcraft_text::system_ink() || size.0 == 0 || size.1 == 0 || !xf.is_finite() {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::cover(path, rule, xf, rows, at, size);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, rule, rows, at);
        None
    }
}

/// The cover of `path`, placed by `xf`, of each pixel of a `w` × `h` image, its curves cut into pieces as the system does that by
/// itself now: finer than in what such an app fills ([`cover`]). `None` off macOS, and where the system can't.
pub(crate) fn cover_of_curves(path: &BezPath, rule: FillRule, xf: Affine, (w, h): (u32, u32)) -> Option<Vec<u8>> {
    if !figcraft_text::system_ink() || w == 0 || h == 0 || !xf.is_finite() {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::cover_of_curves(path, rule, xf, (w, h));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, rule);
        None
    }
}

/// A line drawn along a path: its width (in the path's units), and how it ends and turns.
#[derive(Clone, Copy)]
pub(crate) struct Line {
    pub width: f64,
    pub cap: tiny_skia::LineCap,
    pub join: tiny_skia::LineJoin,
    pub miter_limit: f64,
}

/// [`cover`] of `line` along `path`, where the system draws it along the straight pieces it cuts the path in: up
/// to a pixel wide. `None` for a wider one along curves, which it draws as its outline (measured on circles and
/// rounded boxes: up to 1 the one, from 1.0001 the other), and where `xf` doesn't scale alike both ways.
pub(crate) fn line_cover(path: Exact, line: Line, xf: Transform, rows: Rows, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
    let (a, b, c, d) = (f64::from(xf.sx), f64::from(xf.ky), f64::from(xf.kx), f64::from(xf.sy));
    let scale = a.hypot(b);
    let even = (scale - c.hypot(d)).abs() < scale * 1e-6 && (a * c + b * d).abs() < scale * scale * 1e-6;
    let line = Line { width: line.width * scale, ..line };
    if !figcraft_text::system_ink() || size.0 == 0 || size.1 == 0 || !even || !(line.width.is_finite() && line.width > 0.0) {
        return None;
    }
    if line.width > 1.0 + 1e-9 && path.path.segments().any(|s| matches!(s, tiny_skia::PathSegment::QuadTo(..) | tiny_skia::PathSegment::CubicTo(..)))
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    return mac::line_cover(path, line, xf, rows, at, size);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, line.cap, line.join, line.miter_limit, rows, at);
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{Exact, Rows};
    use core_graphics::base::kCGImageAlphaNone;
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::{CGContext, CGLineCap, CGLineJoin};
    use figcraft_geom::kurbo::PathEl;
    use tiny_skia::{FillRule, LineCap, LineJoin, PathSegment, Point, Transform};

    /// The straight pieces the app's exports draw the curve `p` (pixels) as, from its start:
    /// [`crate::system_curves::chords`], exactly. (The framework's own pieces are finer now. With the
    /// tolerance it had by default for long, 0.6, they are these: measured on 20,000 random shapes, its
    /// cover of each is what these give. Its curves are in single precision, and the points it cuts
    /// them at on a grid of [`GRID`] steps a pixel.)
    fn pieces(p: [(f64, f64); 4], line: &mut impl FnMut((f64, f64))) {
        let end = p[3];
        let single = |(x, y): (f64, f64)| (f64::from(x as f32), f64::from(y as f32));
        let mut cut = None;
        halve(p.map(single), MAX_HALVINGS, &mut |p| {
            if let Some((x, y)) = cut.replace(p) {
                line(((x * GRID).round() / GRID, (y * GRID).round() / GRID));
            }
        });
        line(end);
    }

    fn halve(p: [(f64, f64); 4], left: u32, line: &mut impl FnMut((f64, f64))) {
        let bend = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| (a.0 - 2.0 * b.0 + c.0).abs().max((a.1 - 2.0 * b.1 + c.1).abs());
        let [a, b, c, d] = p;
        // Not finite: one piece.
        let bends = bend(a, b, c).max(bend(b, c, d)) > BEND;
        if left == 0 || !bends {
            return line(d);
        }
        let mid = |a: (f64, f64), b: (f64, f64)| (f64::midpoint(a.0, b.0), f64::midpoint(a.1, b.1));
        let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
        let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
        let m = mid(abc, bcd);
        halve([a, ab, abc, m], left - 1, line);
        halve([m, bcd, cd, d], left - 1, line);
    }

    /// As [`crate::system_curves::BEND`].
    const BEND: f64 = 0.16;
    const GRID: f64 = 4096.0;
    const MAX_HALVINGS: u32 = 10;

    pub fn cover_of_curves(path: &figcraft_geom::BezPath, rule: FillRule, xf: figcraft_geom::Affine, size: (u32, u32)) -> Option<Vec<u8>> {
        let rows = Rows::Up(super::Image { at: (0, 0), size: (size.0 as i32, size.1 as i32) });
        let elements = path.elements().iter().map(|el| xf * *el).collect();
        drawn(elements, false, rows, (0, 0), size, |ctx| match rule {
            FillRule::Winding => ctx.fill_path(),
            FillRule::EvenOdd => ctx.eo_fill_path(),
        })
    }

    pub fn cover(path: Exact, rule: FillRule, xf: Transform, rows: Rows, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
        drawn(elements(path, xf), true, rows, at, size, |ctx| match rule {
            FillRule::Winding => ctx.fill_path(),
            FillRule::EvenOdd => ctx.eo_fill_path(),
        })
    }

    pub fn line_cover(path: Exact, line: super::Line, xf: Transform, rows: Rows, at: (i32, i32), size: (u32, u32)) -> Option<Vec<u8>> {
        drawn(elements(path, xf), true, rows, at, size, |ctx| {
            ctx.set_line_width(line.width);
            ctx.set_miter_limit(line.miter_limit);
            ctx.set_line_cap(match line.cap {
                LineCap::Butt => CGLineCap::CGLineCapButt,
                LineCap::Round => CGLineCap::CGLineCapRound,
                LineCap::Square => CGLineCap::CGLineCapSquare,
            });
            ctx.set_line_join(match line.join {
                LineJoin::Round => CGLineJoin::CGLineJoinRound,
                LineJoin::Bevel => CGLineJoin::CGLineJoinBevel,
                LineJoin::Miter | LineJoin::MiterClip => CGLineJoin::CGLineJoinMiter,
            });
            ctx.stroke_path();
        })
    }

    /// The outline on the pixels: as it was worked out, or, of one that only tiny-skia holds, its points placed by `xf`.
    fn elements(path: Exact, xf: Transform) -> Vec<PathEl> {
        if let Some((own, xf)) = path.own {
            return own.elements().iter().map(|el| xf * *el).collect();
        }
        let place = |p: Point| {
            let (px, py) = (f64::from(p.x), f64::from(p.y));
            let on = |a: f32, b: f32, t: f32| f64::from(a) * px + f64::from(b) * py + f64::from(t);
            figcraft_geom::Point::new(on(xf.sx, xf.kx, xf.tx), on(xf.ky, xf.sy, xf.ty))
        };
        let segments = path.path.segments().map(|s| match s {
            PathSegment::MoveTo(p) => PathEl::MoveTo(place(p)),
            PathSegment::LineTo(p) => PathEl::LineTo(place(p)),
            PathSegment::QuadTo(c, p) => PathEl::QuadTo(place(c), place(p)),
            PathSegment::CubicTo(a, b, p) => PathEl::CurveTo(place(a), place(b), place(p)),
            PathSegment::Close => PathEl::ClosePath,
        });
        segments.collect()
    }

    /// What `draw` covers of each pixel, with the path of `elements` as the context's own, its curves `cut` into the pieces the
    /// app's exports draw, or left whole.
    fn drawn(elements: Vec<PathEl>, cut: bool, rows: Rows, (x, y): (i32, i32), (w, h): (u32, u32), draw: impl FnOnce(&CGContext)) -> Option<Vec<u8>> {
        // Rows go up from the image's last: what is worked out in single precision is as in all of it.
        let (left, top, tall) = match rows {
            Rows::Up(image) => (image.at.0, image.at.1, Some(image.size.1)),
            Rows::Down => (0, 0, None),
        };
        let up = |(px, py): (f64, f64)| {
            let py = py + f64::from(top);
            (px + f64::from(left), tall.map_or(py, |tall| f64::from(tall) - py))
        };
        // The context starts where the image does, the pixels asked for in its far corner: how the system rounds
        // goes by how far from there a pixel is. On a huge image, just those pixels.
        let (w, h) = (w as usize, h as usize);
        let (x, y) = (x + left, y + top);
        let foot = tall.map_or(y, |tall| tall - y - h as i32);
        let (skip, foot) = match (usize::try_from(x), usize::try_from(foot)) {
            (Ok(x), Ok(foot)) if (x + w).saturating_mul(foot + h) <= super::MOST_PIXELS => (x, foot),
            _ => (0, 0),
        };
        let (cw, ch) = (skip + w, foot + h);
        let mut ctx = CGContext::create_bitmap_context(None, cw, ch, 8, cw, &CGColorSpace::create_device_gray(), kCGImageAlphaNone);
        ctx.set_gray_fill_color(1.0, 1.0);
        ctx.set_rgb_stroke_color(1.0, 1.0, 1.0, 1.0);
        ctx.translate(skip as f64 - f64::from(x), foot as f64 + tall.map_or(-f64::from(y), |tall| f64::from(y) + h as f64 - f64::from(tall)));
        ctx.begin_path();
        let mut at = (0.0, 0.0);
        for el in elements {
            match el {
                PathEl::MoveTo(p) => {
                    at = up(p.into());
                    ctx.move_to_point(at.0, at.1);
                }
                PathEl::LineTo(p) => {
                    at = up(p.into());
                    ctx.add_line_to_point(at.0, at.1);
                }
                PathEl::QuadTo(c, p) => {
                    let (c, p) = (up(c.into()), up(p.into()));
                    let third = |a: (f64, f64)| (a.0 + (c.0 - a.0) * 2.0 / 3.0, a.1 + (c.1 - a.1) * 2.0 / 3.0);
                    if cut {
                        pieces([at, third(at), third(p), p], &mut |p| ctx.add_line_to_point(p.0, p.1));
                    } else {
                        ctx.add_quad_curve_to_point(c.0, c.1, p.0, p.1);
                    }
                    at = p;
                }
                PathEl::CurveTo(a, b, p) => {
                    let (a, b, p) = (up(a.into()), up(b.into()), up(p.into()));
                    if cut {
                        pieces([at, a, b, p], &mut |p| ctx.add_line_to_point(p.0, p.1));
                    } else {
                        ctx.add_curve_to_point(a.0, a.1, b.0, b.1, p.0, p.1);
                    }
                    at = p;
                }
                PathEl::ClosePath => ctx.close_path(),
            }
        }
        draw(&ctx);
        ctx.flush();
        let levels = Some(ctx.data()).filter(|d| d.len() == cw * ch)?;
        let of = |row: &[u8]| row.iter().skip(skip).copied().collect::<Vec<u8>>();
        let drawn = levels.chunks_exact(cw).take(h);
        Some(if tall.is_some() { drawn.flat_map(of).collect() } else { drawn.rev().flat_map(of).collect() })
    }
}
