//! Shapes the games and their badges share.

use gtk::{gdk, gsk};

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
