use figcraft_doc::{StrokeAlign, StrokeProps};
use figcraft_geom::kurbo::{CubicBez, PathSeg};
use figcraft_geom::{Point, Rect, Shape};

use super::{cut, measure, system_dash_outline};

/// A quarter turn of radius `r`, as the system draws one.
fn corner(r: f64) -> PathSeg {
    let k = 0.552_284_749_830_793_6 * r;
    PathSeg::Cubic(CubicBez::new((0.0, 0.0), (k, 0.0), (r, r - k), (r, r)))
}

/// Corners are measured along one, two, four or eight straight pieces (as Core Graphics measures them).
#[test]
fn a_corner_is_as_long_as_its_straight_pieces() {
    for (r, len) in [(1.0, std::f64::consts::SQRT_2), (5.0, 7.6537), (12.0, 18.7310), (40.0, 62.7396)] {
        assert!((measure(&corner(r)) - len).abs() < 1e-3, "{r}: {}", measure(&corner(r)));
    }
}

/// A dash that ends on a corner ends where its own straight pieces come to its length.
#[test]
fn a_dash_ends_where_its_pieces_are_as_long() {
    use figcraft_geom::kurbo::ParamCurve;
    let c = corner(5.0);
    for (len, x, y) in [(1.9134, 1.8783, 0.3648), (4.3052, 3.8145, 1.7672), (7.1753, 4.9739, 4.4856)] {
        assert!((c.eval(cut(&c, len)) - Point::new(x, y)).hypot() < 1e-3, "{len}");
    }
}

/// The dashes after a corner start as much sooner as the corner is measured short.
#[test]
fn dashes_after_a_corner_lie_further_on() {
    let shape = Rect::new(0.0, 0.0, 100.0, 60.0).to_rounded_rect(5.0).to_path(1e-4);
    let props = StrokeProps { weight: 1.0, align: StrokeAlign::Inside, dashes: vec![10.0, 5.0], ..Default::default() };
    let own = system_dash_outline(&shape, &props).unwrap();
    let plain = crate::stroke_outline(&shape, &props, true);
    assert!((own.area().abs() - plain.area().abs()).abs() < 2.0);
    assert_ne!(own.elements().len(), 0);
    // Solid lines are left alone.
    assert!(system_dash_outline(&shape, &StrokeProps { dashes: vec![], ..props.clone() }).is_none());
}

/// Along an open line the dashes start with a whole one at its start, wherever they end.
#[test]
fn dashes_along_an_open_line_start_whole() {
    use figcraft_doc::StrokeCap;
    let mut line = figcraft_geom::BezPath::new();
    line.move_to((0.0, 0.0));
    line.line_to((21.0, 0.0));
    let props = StrokeProps { weight: 2.0, align: StrokeAlign::Inside, dashes: vec![4.0, 6.0], ..Default::default() };
    let own = super::system_dashes(&line, &props).unwrap();
    assert_eq!(own.align, StrokeAlign::Center);
    let ends: Vec<_> = figcraft_geom::split_subpaths(&own.lines).iter().map(|d| (d.bounding_box().x0, d.bounding_box().x1)).collect();
    assert_eq!(ends, [(0.0, 4.0), (10.0, 14.0), (20.0, 21.0)]);
    // One that ends in an arrow isn't the system's.
    assert!(super::system_dashes(&line, &StrokeProps { cap_end: StrokeCap::LineArrow, ..props }).is_none());
}
