//! Draws a [`DrawPlan`] and the face around it: the only file of the character module that touches
//! egui's painter.

use egui::{Color32, Painter, Pos2, Rect, TextureHandle, TextureId, Vec2};

use super::loader::ClipCache;
use super::player::DrawPlan;
use super::still::{FacePlan, Pic};

/// Size of the clips' canvas at 1x, in pixels.
pub const CANVAS_1X: Vec2 = Vec2::new(330.0, 480.0);
/// The whole of a texture.
const UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));

/// The tint that draws a picture at `alpha`, 0 to 1.
fn tint(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// The largest rectangle of the shape of `size` that fits in `room`, in the middle of it.
pub fn fit_rect(room: Rect, size: Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 || room.width() <= 0.0 || room.height() <= 0.0 {
        return Rect::from_center_size(room.center(), Vec2::ZERO);
    }
    let scale = (room.width() / size.x).min(room.height() / size.y);
    Rect::from_center_size(room.center(), size * scale)
}

/// The size of the first layer's picture, in points: its pixels divided by `pixels_per_point_of_files`
/// (2 for the 2x files).
pub fn picture_size(plan: &DrawPlan, cache: &ClipCache<TextureHandle>, file_factor: f32) -> Option<Vec2> {
    let layer = plan.layers.first()?;
    let tex = cache.get(layer.clip)?.frames.first()?;
    Some(tex.size_vec2() / file_factor.max(1.0))
}

/// Paints the layers of `plan`, bottom first, each over the whole of `rect`.
pub fn paint(painter: &Painter, rect: Rect, plan: &DrawPlan, cache: &ClipCache<TextureHandle>) {
    paint_weighed(painter, rect, plan, cache, 1.0);
}

/// Paints the layers of `plan` with their opacities multiplied by `weight`.
fn paint_weighed(painter: &Painter, rect: Rect, plan: &DrawPlan, cache: &ClipCache<TextureHandle>, weight: f32) {
    for layer in &plan.layers {
        let Some(resident) = cache.get(layer.clip) else {
            continue;
        };
        let Some(tex) = resident.frames.get(layer.frame).or_else(|| resident.frames.last()) else {
            continue;
        };
        painter.image(tex.id(), rect, UV, tint(layer.alpha * weight));
    }
}

/// Paints the face: the pictures of `face`, bottom first, each over the whole of `rect`. The
/// animation is the layers of `plan`, weighed by its picture's opacity; a still is the texture
/// `still` gives for it, and nothing while its set is not in memory.
pub fn paint_face(
    painter: &Painter,
    rect: Rect,
    face: &FacePlan,
    plan: &DrawPlan,
    cache: &ClipCache<TextureHandle>,
    still: &dyn Fn(Pic) -> Option<TextureId>,
) {
    for layer in &face.layers {
        match layer.pic {
            Pic::Animation => paint_weighed(painter, rect, plan, cache, layer.alpha),
            pic => {
                if let Some(tex) = still(pic) {
                    painter.image(tex, rect, UV, tint(layer.alpha));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_keeps_the_shape_and_centres_it() {
        let room = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(340.0, 300.0));
        let fitted = fit_rect(room, CANVAS_1X);
        assert!((fitted.height() - 300.0).abs() < 1e-3);
        assert!((fitted.width() / fitted.height() - 330.0 / 480.0).abs() < 1e-4);
        assert_eq!(fitted.center(), room.center());
        let wide = fit_rect(room, Vec2::new(680.0, 100.0));
        assert!((wide.width() - 340.0).abs() < 1e-3);
        let none = fit_rect(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(0.0, 5.0)),
            Vec2::new(1.0, 1.0),
        );
        assert_eq!(none.size(), Vec2::ZERO);
    }
}
