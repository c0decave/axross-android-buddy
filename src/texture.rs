//! Pictures for the GPU (buddy review 1, M1): a texture may be at most the
//! GPU's `max_texture_side` on each side, else egui asserts and wgpu
//! panics. The window tells the workers the limit each frame
//! ([`set_max_side`]); the workers scale pictures down to it before they
//! hand them over ([`color_image`]); the window checks once more before it
//! uploads ([`fits`]) and skips a picture that does not fit - never a panic.

use std::sync::atomic::{AtomicUsize, Ordering};

/// egui's default until the window has said (any GPU takes 2048).
static MAX_SIDE: AtomicUsize = AtomicUsize::new(2048);

pub fn set_max_side(n: usize) {
    MAX_SIDE.store(n.max(64), Ordering::Relaxed);
}

pub fn max_side() -> usize {
    MAX_SIDE.load(Ordering::Relaxed)
}

/// A decoded picture as an egui image that fits the GPU.
pub fn color_image(pic: buddy_media::Rgba) -> Result<egui::ColorImage, String> {
    let pic = buddy_media::fit(pic, max_side() as u32)?;
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [pic.width as usize, pic.height as usize],
        &pic.pixels,
    ))
}

/// Whether `img` may become a texture in `ctx`.
pub fn fits(ctx: &egui::Context, img: &egui::ColorImage) -> bool {
    let max = ctx.input(|i| i.max_texture_side);
    img.size[0] <= max && img.size[1] <= max && img.size[0] > 0 && img.size[1] > 0
}
