//! Blending with the rounding of the system's graphics (Core Graphics into an 8-bit bitmap), for
//! pages it draws ([`figcraft_doc::Document::system_drawing`]). tiny-skia rounds every step of a
//! blend up, so a stack of translucent paints comes out a level or more too light. Measured on
//! what the public framework draws over random pixels: a colour is premultiplied to the nearest
//! level, then takes its share of an edge pixel to the nearest level, then blends, again to the
//! nearest level.

use tiny_skia::{BlendMode, Color, Mask, Pixmap};

/// `v / 255` to the nearest whole number.
fn share(v: u32) -> u32 {
    (v + 127) / 255
}

/// Whether [`onto`] and [`fill`] draw `mode`.
fn draws(mode: BlendMode) -> bool {
    use BlendMode as B;
    let alone = matches!(mode, B::SourceOver | B::Plus | B::Multiply | B::Screen | B::DestinationOut);
    alone
        || tones(mode)
        || matches!(mode, B::Overlay | B::HardLight | B::Darken | B::Lighten | B::ColorDodge | B::ColorBurn | B::Difference | B::Exclusion)
}

/// Whether `mode` mixes the three colours of a pixel ([`toned`]).
fn tones(mode: BlendMode) -> bool {
    matches!(mode, BlendMode::Hue | BlendMode::Saturation | BlendMode::Color | BlendMode::Luminosity)
}

/// What is blended: a plain colour, or the pixels of a layer or picture. Only Multiply rounds them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum From {
    Color,
    Pixels,
}

/// `s` over `d` by `mode`, both premultiplied.
fn blended(d: [u8; 4], s: [u8; 4], mode: BlendMode, from: From) -> [u8; 4] {
    if tones(mode) {
        return toned(d, s, mode);
    }
    let (sa, da) = (u32::from(s[3]), u32::from(d[3]));
    std::array::from_fn(|i| {
        let (s, d) = (u32::from(s[i]), u32::from(d[i]));
        // Outside each other, times 255.
        let apart = s * (255 - da) + d * (255 - sa);
        let v = match mode {
            BlendMode::Plus => s + d,
            BlendMode::Screen => share((s + d) * 255 - s * d),
            BlendMode::DestinationOut => share(d * (255 - sa)),
            BlendMode::Multiply if from == From::Pixels => share(apart) + share(s * d),
            _ if i == 3 => s + share(d * (255 - sa)),
            BlendMode::Multiply => share(apart + s * d),
            BlendMode::Overlay => share(apart + if 2 * d <= da { 2 * s * d } else { sa * da - 2 * (da - d.min(da)) * (sa - s.min(sa)) }),
            BlendMode::HardLight => share(apart + if 2 * s <= sa + 1 { 2 * s * d } else { sa * da - 2 * (da - d.min(da)) * (sa - s.min(sa)) }),
            BlendMode::Darken => s + d - share((s * da).max(d * sa)),
            BlendMode::Lighten => s + d - share((s * da).min(d * sa)),
            BlendMode::Difference => share((s + d) * 255 - 2 * (s * da).min(d * sa)),
            BlendMode::Exclusion => share((s + d) * 255 - 2 * s * d),
            BlendMode::ColorDodge => {
                let all = sa + share(da * (255 - sa));
                match sa.checked_sub(s) {
                    Some(left) if left > 0 => share(apart + part(d * sa, sa, left)).min(all),
                    _ if d == 0 => share(apart),
                    _ => all,
                }
            }
            BlendMode::ColorBurn if s == 0 => 0,
            BlendMode::ColorBurn => share((apart + sa * da).saturating_sub(part((da - d.min(da)) * sa, sa, s))),
            _ => s + share(d * (255 - sa)),
        };
        v.min(255) as u8
    })
}

/// `v · a / b`, by way of `a / b` cut to 65,536ths.
fn part(v: u32, a: u32, b: u32) -> u32 {
    let by = u64::from((a << 16) / b.max(1));
    ((u64::from(v) * by + 0x8000) >> 16) as u32
}

/// [`blended`] by a mode that takes the hue, saturation or luminosity of one colour and the rest of the other.
fn toned(d: [u8; 4], s: [u8; 4], mode: BlendMode) -> [u8; 4] {
    let (sa, da) = (u32::from(s[3]), u32::from(d[3]));
    // Both at the alpha they have together.
    let both = |c: [u8; 4], a: u32| [c[0], c[1], c[2]].map(|v| share(u32::from(v) * a) as i32);
    let (over, under, top) = (both(s, da), both(d, sa), share(sa * da) as i32);
    let (c, light) = match mode {
        BlendMode::Hue => (saturated(over, range(under)), under),
        BlendMode::Saturation => (saturated(under, range(over)), under),
        BlendMode::Color => (over, under),
        _ => (under, over),
    };
    let by = (luminosity(light) - luminosity(c) + 128) >> 8;
    let mixed = within(c.map(|v| v + by), top);
    std::array::from_fn(|i| {
        let (s, d) = (u32::from(s[i]), u32::from(d[i]));
        match mixed.get(i) {
            Some(m) => (share(s * (255 - da) + d * (255 - sa)) as i32 + m).clamp(0, 255) as u8,
            None => (s + share(d * (255 - sa))).min(255) as u8,
        }
    })
}

/// 256 times the luminosity of `c`.
fn luminosity([r, g, b]: [i32; 3]) -> i32 {
    77 * r + 151 * g + 28 * b
}

/// How far the largest of `c` lies over the least.
fn range([r, g, b]: [i32; 3]) -> i32 {
    r.max(g).max(b) - r.min(g).min(b)
}

/// `c` with its least at nothing and its largest at `to`.
fn saturated(c: [i32; 3], to: i32) -> [i32; 3] {
    let ([r, g, b], range) = (c, range(c));
    let least = r.min(g).min(b);
    if range == 0 { [0; 3] } else { c.map(|v| scaled(v - least, to, range)) }
}

/// `c` drawn in towards its luminosity until all of it lies from nothing to `top`.
fn within(mut c: [i32; 3], top: i32) -> [i32; 3] {
    let l = (luminosity(c) + 128) >> 8;
    let [r, g, b] = c;
    let (least, most) = (r.min(g).min(b), r.max(g).max(b));
    if least < 0 {
        c = c.map(|v| l + scaled(v - l, l, l - least));
    }
    if most > top {
        c = c.map(|v| l + scaled(v - l, top - l, most - l));
    }
    c
}

/// [`part`] of a value that may lie below nothing.
fn scaled(v: i32, a: i32, b: i32) -> i32 {
    let by = (i64::from(a) << 16).div_euclid(i64::from(b.max(1)));
    ((i64::from(v) * by + 0x8000) >> 16) as i32
}

/// Blends `src` at `opacity` onto `dst`, its top-left at `at`, by `mode`; false, with nothing
/// drawn, for a mode that has no rounding of its own here.
pub(crate) fn onto(dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, opacity: f32, mode: BlendMode) -> bool {
    if !draws(mode) {
        return false;
    }
    each(dst, at, src, opacity, |d, s| blended(d, s, mode, From::Pixels));
    true
}

/// [`onto`] by plus darker: what each takes away from white adds up, and so do the alphas.
pub(crate) fn plus_darker(dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, opacity: f32) {
    each(dst, at, src, opacity, |d, s| {
        let alpha = d[3].saturating_add(s[3]);
        std::array::from_fn(|i| alpha.saturating_sub(d[3].saturating_sub(d[i])).saturating_sub(s[3].saturating_sub(s[i])))
    });
}

/// Puts what `blend` makes of each pixel of `dst` and that of `src` over it, taken at `opacity`, in its place.
fn each(dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, opacity: f32, blend: impl Fn([u8; 4], [u8; 4]) -> [u8; 4]) {
    // A whole level too.
    let opacity = if opacity.is_finite() { (f64::from(opacity.clamp(0.0, 1.0)) * 255.0 + 0.5 + 1e-4) as u32 } else { 0 };
    crate::fx::overlap_rows(dst, at, src, |to, from, _, _| {
        for (d, s) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
            if s[3] == 0 {
                continue;
            }
            let s = if opacity < 255 { s.map(|v| share(u32::from(v) * opacity) as u8) } else { *s };
            *d = blend(*d, s);
        }
    });
}

/// `color` premultiplied, as the system rounds it.
fn premultiplied(color: Color) -> [u8; 4] {
    // A hair more: a half is a half however it was worked out.
    let level = |v: f32| (f64::from(v) * f64::from(color.alpha()) * 255.0 + 0.5 + 1e-4).min(255.0) as u8;
    [level(color.red()), level(color.green()), level(color.blue()), (f64::from(color.alpha()) * 255.0 + 0.5 + 1e-4).min(255.0) as u8]
}

/// The share the premultiplied pixel `s` has of each part of a pixel, in 255ths.
pub(crate) fn shares(s: [u8; 4]) -> [[u8; 4]; 256] {
    let mut cover = 0u32..;
    [(); 256].map(|()| {
        let c = cover.next().unwrap_or(255);
        s.map(|v| share(u32::from(v) * c) as u8)
    })
}

/// Fills what `edges` cover, its top-left at `at`, with `color`; false as for [`onto`].
pub(crate) fn fill(dst: &mut Pixmap, at: (i32, i32), edges: &Mask, color: Color, mode: BlendMode) -> bool {
    if !draws(mode) {
        return false;
    }
    let s = premultiplied(color);
    through(dst, at, edges, |d, c| blended(d, s.map(|v| share(u32::from(v) * c) as u8), mode, From::Color));
    true
}

/// Puts what `blend` makes of each pixel of `dst` that `edges`, its top-left at `at`, cover, and of how much they do, in
/// its place.
fn through(dst: &mut Pixmap, at: (i32, i32), edges: &Mask, blend: impl Fn([u8; 4], u32) -> [u8; 4]) {
    let (w, dw, dh) = (edges.width() as usize, dst.width() as usize, dst.height() as usize);
    let pixels = dst.data_mut().as_chunks_mut::<4>().0;
    for (row, y) in edges.data().chunks_exact(w).zip(i64::from(at.1)..) {
        let Some(line) = usize::try_from(y).ok().filter(|y| *y < dh).and_then(|y| pixels.get_mut(y * dw..(y + 1) * dw)) else { continue };
        let (skip, start) = (usize::try_from(-at.0).unwrap_or(0), usize::try_from(at.0).unwrap_or(0));
        for (d, c) in line.iter_mut().skip(start).zip(row.iter().skip(skip)).filter(|(_, c)| **c > 0) {
            *d = blend(*d, u32::from(*c));
        }
    }
}

/// Cuts `p` to `edges`, of its own size.
pub(crate) fn cut(p: &mut Pixmap, edges: &Mask) {
    for (px, c) in p.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(edges.data()) {
        if *c < 255 {
            *px = px.map(|v| share(u32::from(v) * u32::from(*c)) as u8);
        }
    }
}
