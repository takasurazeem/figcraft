use super::{Picture, numbers};

/// [`numbers`] in whole levels.
fn levels(picture: Picture<'_>, sigma: f64, alone: bool) -> Option<Vec<u8>> {
    Some(numbers(picture, sigma, alone)?.iter().flatten().map(|v| (v + 0.5) as u8).collect())
}

/// Columns of black and white, eight wide.
fn columns() -> Vec<u8> {
    (0..64 * 32).flat_map(|i| if i % 64 / 8 % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] }).collect()
}

#[test]
fn a_flat_picture_stays_as_it_is() {
    let rgba = [102, 51, 0, 204].repeat(64 * 32);
    let blurred = levels(Picture::new(&rgba, 64, 32), 4.0, false);
    assert_eq!(blurred.is_some(), cfg!(target_os = "macos"));
    assert!(blurred.is_none_or(|b| b == rgba));
}

#[test]
fn its_edges_go_on_or_nothing_lies_past_them() {
    let rgba = [255; 4].repeat(64 * 32);
    let picture = Picture::new(&rgba, 64, 32);
    if let (Some(on), Some(alone)) = (levels(picture, 4.0, false), levels(picture, 4.0, true)) {
        assert_eq!(on.first(), Some(&255));
        // A quarter shows in the corner of one that ends there, or a little more: half a pixel in.
        assert!(alone.first().is_some_and(|v| (64..=90).contains(v)), "{:?}", alone.first());
    }
}

#[test]
fn the_numbers_lie_between_the_levels() {
    let rgba = columns();
    let soft = numbers(Picture::new(&rgba, 64, 32), 3.0, false);
    assert!(soft.is_none_or(|s| s.iter().flatten().any(|v| (v - v.round()).abs() > 0.2)));
}

/// Threads that blur at once each get what one alone does.
#[test]
fn many_threads_blur_at_once() {
    let rgba = columns();
    let picture = Picture::new(&rgba, 64, 32);
    let of = |sigma: f64| numbers(picture, sigma, false);
    let sigmas: Vec<f64> = (1..=8).map(f64::from).collect();
    let alone: Vec<_> = sigmas.iter().map(|s| of(*s)).collect();
    let together: Vec<_> = std::thread::scope(|scope| {
        let runs: Vec<_> = sigmas.iter().map(|s| scope.spawn(move || (0..20).map(|_| of(*s)).collect::<Vec<_>>())).collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    assert!(alone.iter().zip(&together).all(|(one, all)| all.iter().all(|a| a == one)));
}

#[test]
fn what_is_no_picture_is_refused() {
    let rgba = [0_u8; 15];
    assert!(levels(Picture::new(&rgba, 2, 2), 1.0, false).is_none());
    assert!(numbers(Picture::new(&[], 0, 0), 1.0, false).is_none());
    assert!(levels(Picture::new(&[0; 4], 1, 1), f64::NAN, false).is_none());
    assert!(levels(Picture::new(&[0; 4], 1, 1), 0.0, false).is_none());
    // Too long a side for the system, and a part that isn't in the picture.
    assert!(levels(Picture::new(&vec![0; 20_000 * 4], 20_000, 1), 1.0, false).is_none());
    let four = [0; 16];
    assert!(levels(Picture { part: [1, 0, 2, 2], ..Picture::new(&four, 2, 2) }, 1.0, false).is_none());
    assert!(levels(Picture { part: [u32::MAX, 0, 1, 1], ..Picture::new(&four, 2, 2) }, 1.0, false).is_none());
}

/// What lies round the part that is blurred doesn't count, and that comes out as if it were alone.
#[test]
fn a_part_is_blurred_as_a_picture_of_its_own() {
    let rgba = columns();
    let (x, y, w, h) = (5, 3, 40, 21);
    let part: Vec<u8> = (y..y + h).flat_map(|y| rgba[(y * 64 + x) * 4..(y * 64 + x + w) * 4].iter().copied()).collect();
    let of = |v: usize| u32::try_from(v).unwrap();
    let alone = levels(Picture::new(&part, of(w), of(h)), 6.0, false);
    let within = levels(Picture { part: [of(x), of(y), of(w), of(h)], ..Picture::new(&rgba, 64, 32) }, 6.0, false);
    if let (Some(alone), Some(within)) = (alone, within) {
        for r in 0..h {
            assert_eq!(alone[r * w * 4..(r + 1) * w * 4], within[((y + r) * 64 + x) * 4..((y + r) * 64 + x + w) * 4], "row {r}");
        }
        // Past it its edge goes on, which is white, where the picture has black again.
        assert!(rgba[(10 * 64 + 50) * 4] == 0 && within[(10 * 64 + 63) * 4] >= 250, "{}", within[(10 * 64 + 63) * 4]);
    }
}
