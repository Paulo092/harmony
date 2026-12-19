//! Shapes the games, their badges and their icons share.

use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};

use crate::widgets::rgba;

pub fn alpha(color: u32, alpha: f32) -> gdk::RGBA {
    rgba(color).with_alpha(alpha)
}

pub fn polygon(points: &[(f32, f32)]) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    for (i, (x, y)) in points.iter().enumerate() {
        if i == 0 {
            builder.move_to(*x, *y);
        } else {
            builder.line_to(*x, *y);
        }
    }
    builder.close();
    builder.to_path()
}

/// `first`: the angle of its first corner, in degrees.
pub fn octagon((x, y): (f32, f32), radius: f32, first: f32) -> gsk::Path {
    let corners: [(f32, f32); 8] = std::array::from_fn(|i| {
        let (sin, cos) = (first + 45.0 * i as f32).to_radians().sin_cos();
        (x + radius * cos, y - radius * sin)
    });
    polygon(&corners)
}

pub fn fill(snapshot: &gtk::Snapshot, path: &gsk::Path, color: u32, a: f32) {
    snapshot.append_fill(path, gsk::FillRule::Winding, &alpha(color, a));
}

pub fn circle((x, y): (f32, f32), radius: f32) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    builder.add_circle(&graphene::Point::new(x, y), radius);
    builder.to_path()
}

/// A star of `points` tips, the first one at `first` degrees.
pub fn star((x, y): (f32, f32), outer: f32, inner: f32, points: u8, first: f32) -> gsk::Path {
    let corners: Vec<_> = (0..2 * points)
        .map(|i| {
            let angle = first + 180.0 * f32::from(i) / f32::from(points);
            let (sin, cos) = angle.to_radians().sin_cos();
            let r = if i % 2 == 0 { outer } else { inner };
            (x + r * cos, y - r * sin)
        })
        .collect();
    polygon(&corners)
}

/// The outline of the ship of "Hyperflare", pointing up around (0, 0).
pub const HULL: [(f32, f32); 11] = [
    (0.0, -30.0),
    (9.0, -10.0),
    (24.0, 8.0),
    (24.0, 14.0),
    (9.0, 10.0),
    (7.0, 18.0),
    (-7.0, 18.0),
    (-9.0, 10.0),
    (-24.0, 14.0),
    (-24.0, 8.0),
    (-9.0, -10.0),
];

/// The ship, with its wings' edges in `trim`; `flame`: how long the fire
/// behind it is, 0.0 to 1.0.
pub fn ship(snapshot: &gtk::Snapshot, trim: u32, flame: f32) {
    if flame > 0.0 {
        let tail = |w: f32, l: f32| polygon(&[(-w, 18.0), (w, 18.0), (0.0, 18.0 + l * flame)]);
        fill(snapshot, &tail(6.0, 26.0), 0xff4d2e, 1.0);
        fill(snapshot, &tail(3.0, 15.0), 0xffd23f, 1.0);
    }
    fill(snapshot, &polygon(&HULL), 0xe8ecf4, 1.0);
    // Its left side in the shade.
    let mut shade = vec![HULL[0], (0.0, 18.0)];
    shade.extend_from_slice(&HULL[6..]);
    fill(snapshot, &polygon(&shade), 0xc3cadb, 1.0);
    for side in [-1.0, 1.0] {
        let edge = [(12.0, -2.0), (24.0, 8.0), (24.0, 11.0), (13.0, 3.0)];
        fill(
            snapshot,
            &polygon(&edge.map(|(x, y)| (side * x, y))),
            trim,
            1.0,
        );
    }
}

pub const COCKPIT: [(f32, f32); 4] = [(0.0, -21.0), (4.0, -12.0), (0.0, -5.0), (-4.0, -12.0)];
