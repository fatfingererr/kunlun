//! The App's logo, the window icon (`assets/icon.png`, 128 × 128), drawn on the login screen and
//! in the About window, and the logo a host gives in its place. A texture is made the first time it
//! is drawn and kept in the context's memory; a PNG that cannot be read draws nothing (the window
//! icon logs why at the start).

use egui::{ColorImage, Context, Id, Image, TextureHandle, TextureOptions, Ui};

/// The window icon and logo, embedded.
pub static ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

/// Draws the logo `size` points wide and high, placed by `ui`'s layout.
pub fn show(ui: &mut Ui, size: f32) {
    show_png(ui, size, "kunlun_logo", ICON_PNG);
}

/// Draws the square PNG `png` as a logo `size` points wide and high; `name` keeps its texture.
pub fn show_png(ui: &mut Ui, size: f32, name: &str, png: &[u8]) {
    if let Some(texture) = texture_of(ui.ctx(), name, png) {
        ui.add(Image::new((texture.id(), egui::Vec2::splat(size))));
    }
}

/// The texture of `png` kept under `name`, made once per context.
fn texture_of(ctx: &Context, name: &str, png: &[u8]) -> Option<TextureHandle> {
    let id = Id::new(name);
    if let Some(texture) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(texture);
    }
    let icon = eframe::icon_data::from_png_bytes(png).ok()?;
    let size = [usize::try_from(icon.width).ok()?, usize::try_from(icon.height).ok()?];
    let image = ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    Some(texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_logo_is_a_square_png() {
        let icon = eframe::icon_data::from_png_bytes(ICON_PNG).unwrap();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        let ctx = Context::default();
        let first = texture_of(&ctx, "kunlun_logo", ICON_PNG).expect("the texture is made");
        assert_eq!(
            texture_of(&ctx, "kunlun_logo", ICON_PNG).unwrap().id(),
            first.id(),
            "made once, then reused"
        );
    }
}
