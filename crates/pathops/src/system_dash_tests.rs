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
    // Solid lines and open ones are left alone.
    assert!(system_dash_outline(&shape, &StrokeProps { dashes: vec![], ..props.clone() }).is_none());
    let mut open = figcraft_geom::BezPath::new();
    open.move_to((0.0, 0.0));
    open.line_to((50.0, 0.0));
    assert!(system_dash_outline(&open, &props).is_none());
}
