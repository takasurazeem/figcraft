//! Blends round as the system's graphics do: the pixels below are what Core Graphics' public blend modes made of
//! pixels picked at random, each a picture of one drawn over the other into an 8-bit bitmap.

use tiny_skia::{BlendMode, Color, Mask, Pixmap};

type Pixel = [u8; 4];

/// The mode, the backdrop, what is drawn over it and what comes out, premultiplied.
const DRAWN: &[(BlendMode, Pixel, Pixel, Pixel)] = &[
    (BlendMode::Screen, [41, 20, 2, 64], [6, 20, 3, 65], [46, 38, 5, 113]),
    (BlendMode::Screen, [230, 140, 235, 241], [64, 61, 51, 83], [236, 168, 239, 246]),
    (BlendMode::Screen, [22, 108, 160, 160], [93, 46, 74, 114], [107, 135, 188, 202]),
    (BlendMode::Multiply, [83, 1, 9, 104], [7, 30, 56, 65], [68, 19, 42, 143]),
    (BlendMode::Multiply, [66, 208, 84, 213], [128, 7, 60, 157], [79, 87, 62, 239]),
    (BlendMode::Multiply, [67, 74, 88, 92], [13, 120, 165, 217], [21, 123, 176, 230]),
    (BlendMode::Overlay, [29, 29, 47, 49], [26, 15, 31, 67], [49, 38, 72, 103]),
    (BlendMode::Overlay, [28, 1, 46, 65], [111, 98, 113, 154], [118, 74, 136, 180]),
    (BlendMode::Overlay, [32, 56, 28, 255], [163, 145, 230, 255], [41, 64, 51, 255]),
    (BlendMode::HardLight, [1, 82, 25, 82], [110, 133, 61, 163], [94, 172, 62, 193]),
    (BlendMode::HardLight, [125, 139, 127, 228], [70, 85, 51, 106], [146, 170, 130, 239]),
    (BlendMode::HardLight, [195, 45, 78, 214], [37, 28, 70, 80], [196, 45, 121, 227]),
    (BlendMode::Darken, [56, 46, 42, 66], [26, 16, 63, 77], [65, 48, 89, 123]),
    (BlendMode::Darken, [8, 4, 5, 64], [111, 157, 180, 242], [91, 122, 140, 245]),
    (BlendMode::Darken, [12, 68, 79, 140], [135, 127, 68, 161], [73, 125, 97, 213]),
    (BlendMode::Lighten, [72, 69, 90, 102], [31, 117, 110, 132], [91, 150, 156, 181]),
    (BlendMode::Lighten, [40, 0, 51, 54], [27, 99, 63, 102], [61, 99, 101, 134]),
    (BlendMode::Lighten, [63, 17, 120, 254], [16, 107, 43, 200], [63, 111, 120, 255]),
    (BlendMode::ColorDodge, [16, 7, 77, 144], [92, 85, 20, 99], [138, 60, 93, 187]),
    (BlendMode::ColorDodge, [93, 97, 19, 194], [68, 171, 6, 180], [149, 237, 21, 237]),
    (BlendMode::ColorDodge, [18, 21, 50, 178], [146, 64, 139, 149], [223, 50, 223, 223]),
    (BlendMode::ColorBurn, [68, 69, 87, 87], [3, 184, 115, 252], [0, 184, 163, 253]),
    (BlendMode::ColorBurn, [92, 100, 87, 182], [40, 2, 9, 52], [98, 0, 0, 197]),
    (BlendMode::ColorBurn, [16, 69, 225, 255], [116, 85, 123, 255], [0, 0, 193, 255]),
    (BlendMode::Difference, [194, 37, 206, 216], [61, 50, 98, 153], [152, 43, 138, 239]),
    (BlendMode::Difference, [10, 5, 49, 60], [26, 49, 29, 60], [31, 52, 64, 106]),
    (BlendMode::Difference, [161, 114, 175, 207], [164, 224, 175, 237], [59, 126, 66, 252]),
    (BlendMode::Exclusion, [54, 9, 25, 89], [5, 22, 21, 102], [57, 29, 42, 155]),
    (BlendMode::Exclusion, [60, 20, 11, 167], [102, 161, 138, 168], [114, 156, 137, 225]),
    (BlendMode::Exclusion, [63, 110, 19, 119], [53, 48, 66, 113], [90, 117, 75, 179]),
    (BlendMode::Plus, [19, 20, 58, 95], [131, 168, 79, 201], [150, 188, 137, 255]),
    (BlendMode::Plus, [31, 191, 44, 206], [120, 118, 144, 208], [151, 255, 188, 255]),
    (BlendMode::Plus, [38, 21, 105, 107], [130, 63, 24, 140], [168, 84, 129, 247]),
    (BlendMode::Hue, [21, 32, 30, 108], [26, 94, 158, 168], [38, 85, 124, 205]),
    (BlendMode::Hue, [78, 30, 150, 217], [37, 204, 144, 204], [21, 106, 96, 247]),
    (BlendMode::Hue, [162, 19, 129, 165], [54, 7, 54, 199], [178, 19, 170, 235]),
    (BlendMode::Saturation, [39, 23, 86, 87], [113, 20, 103, 137], [113, 37, 153, 177]),
    (BlendMode::Saturation, [102, 0, 114, 131], [4, 51, 24, 74], [99, 28, 120, 167]),
    (BlendMode::Saturation, [48, 76, 73, 112], [0, 42, 30, 141], [46, 101, 90, 191]),
    (BlendMode::Color, [140, 44, 55, 198], [44, 40, 63, 71], [132, 59, 90, 214]),
    (BlendMode::Color, [82, 66, 180, 203], [194, 20, 221, 226], [202, 27, 241, 249]),
    (BlendMode::Color, [38, 31, 65, 93], [235, 98, 98, 239], [222, 84, 86, 245]),
    (BlendMode::Luminosity, [163, 126, 22, 191], [135, 153, 61, 167], [215, 186, 67, 233]),
    (BlendMode::Luminosity, [46, 53, 59, 61], [117, 186, 110, 201], [131, 191, 139, 214]),
    (BlendMode::Luminosity, [9, 67, 72, 122], [79, 109, 35, 204], [54, 128, 95, 228]),
];

/// The same by plus darker, which tiny-skia has no name for.
const PLUS_DARKER: &[(Pixel, Pixel, Pixel)] = &[
    ([49, 18, 10, 202], [93, 75, 157, 211], [0, 0, 9, 255]),
    ([33, 8, 10, 44], [20, 37, 188, 207], [53, 45, 198, 251]),
    ([95, 118, 131, 131], [164, 161, 121, 204], [179, 199, 172, 255]),
];

fn one(px: Pixel) -> Pixmap {
    let mut p = Pixmap::new(1, 1).unwrap();
    p.data_mut().copy_from_slice(&px);
    p
}

#[test]
fn pixels_blend_in_the_levels_of_the_system() {
    for (mode, under, over, want) in DRAWN {
        let mut p = one(*under);
        assert!(crate::levels::onto(&mut p, (0, 0), &one(*over), 1.0, *mode));
        assert_eq!(p.data(), want, "{mode:?}: {over:?} over {under:?}");
    }
    for (under, over, want) in PLUS_DARKER {
        let mut p = one(*under);
        crate::levels::plus_darker(&mut p, (0, 0), &one(*over), 1.0);
        assert_eq!(p.data(), want, "plus darker: {over:?} over {under:?}");
    }
}

/// Multiply rounds once for a plain colour, twice for pixels.
#[test]
fn a_colour_multiplies_in_one_step() {
    let (under, over) = ([6, 54, 128, 209], [180, 2, 49, 255]);
    let mut all = Mask::new(1, 1).unwrap();
    all.data_mut().fill(255);
    let mut p = one(under);
    assert!(crate::levels::fill(&mut p, (0, 0), &all, Color::from_rgba8(over[0], over[1], over[2], 255), BlendMode::Multiply));
    assert_eq!(p.data(), [37, 1, 33, 255]);
    let mut p = one(under);
    crate::levels::onto(&mut p, (0, 0), &one(over), 1.0, BlendMode::Multiply);
    assert_ne!(p.data()[..3], [37, 1, 33]);
}
