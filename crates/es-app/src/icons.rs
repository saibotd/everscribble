// SPDX-License-Identifier: ISC

use es_io::rasterize_svg_rgba;
use gtk4::{gdk, glib};

/// Returns a themed `gtk4::Image` using the first available icon name in the
/// active Linux desktop icon theme (preferring `-symbolic` names so GTK4
/// automatically recolors them for both Light and Dark themes).
pub fn themed_image(candidates: &[&str], pixel_size: i32) -> gtk4::Image {
    let chosen = if let Some(display) = gdk::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        candidates
            .iter()
            .copied()
            .find(|name| theme.has_icon(name))
            .unwrap_or(candidates[0])
    } else {
        candidates[0]
    };
    let img = gtk4::Image::from_icon_name(chosen);
    img.set_pixel_size(pixel_size);
    img
}

/// Renders one of our crisp bundled 16x16 symbolic drawing-tool SVGs at 2x
/// HiDPI tinted to `fg` (the active GTK theme foreground color).
pub fn tool_image(svg: &str, pixel_size: i32, fg: gdk::RGBA) -> gtk4::Image {
    let fg_hex = format!(
        "#{:02x}{:02x}{:02x}",
        (fg.red().clamp(0.0, 1.0) * 255.0).round() as u8,
        (fg.green().clamp(0.0, 1.0) * 255.0).round() as u8,
        (fg.blue().clamp(0.0, 1.0) * 255.0).round() as u8,
    );
    let tinted = svg.replace("currentColor", &fg_hex);
    let target = (pixel_size * 2).clamp(16, 64) as u32;
    if let Ok(rgba) = rasterize_svg_rgba(tinted.as_bytes(), target, target) {
        let format = if rgba.premultiplied {
            gdk::MemoryFormat::R8g8b8a8Premultiplied
        } else {
            gdk::MemoryFormat::R8g8b8a8
        };
        let bytes = glib::Bytes::from_owned(rgba.bytes);
        let tex = gdk::MemoryTexture::new(
            rgba.width as i32,
            rgba.height as i32,
            format,
            &bytes,
            (rgba.width * 4) as usize,
        );
        let img = gtk4::Image::from_paintable(Some(&tex));
        img.set_pixel_size(pixel_size);
        return img;
    }
    gtk4::Image::new()
}

pub const ICON_PEN_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M11.8 1.6l2.6 2.6-8.4 8.4-3.6 1 1-3.6 8.4-8.4z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>
  <path d="M9.9 3.5l2.6 2.6" stroke="currentColor" stroke-width="1.3"/>
</svg>"##;

pub const ICON_BRUSH_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M13.5 2.2c.6.6.4 1.6-.4 2.4L8.4 9.3 6.7 7.6l4.7-4.7c.8-.8 1.5-1.3 2.1-.7z" fill="currentColor"/>
  <path d="M6.2 8.2c-1.4.2-2.2 1.2-2.4 2.5-.2 1-.9 1.6-1.9 1.9 1.3.9 3.6 1.1 5-.2 1-.9 1.1-2.5.4-3.4l-1.1-.8z" fill="currentColor"/>
</svg>"##;

pub const ICON_QUILL_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M13.8 1.8C9.8 2.1 6.2 4.7 4.4 8.6L2.4 13.6l1.1.4 1.6-3.1c2.7-.2 5.4-1.8 7.2-4.4.8-1.2 1.4-2.8 1.5-4.7z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>
  <path d="M3.5 12.6L11.2 4.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>
</svg>"##;

pub const ICON_SELECT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M3.2 1.8v11.6l3.1-3 2.2 4.1 1.7-.9-2.2-4.1 4.1-.3L3.2 1.8z" fill="currentColor" stroke="currentColor" stroke-width="0.6" stroke-linejoin="round"/>
</svg>"##;

pub const ICON_AREA_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <rect x="2.2" y="2.2" width="11.6" height="11.6" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-dasharray="2.5 1.8"/>
  <rect x="1.2" y="1.2" width="2.5" height="2.5" fill="currentColor"/>
  <rect x="12.3" y="1.2" width="2.5" height="2.5" fill="currentColor"/>
  <rect x="1.2" y="12.3" width="2.5" height="2.5" fill="currentColor"/>
  <rect x="12.3" y="12.3" width="2.5" height="2.5" fill="currentColor"/>
</svg>"##;

pub const ICON_FILL_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M5.2 2.4l6.2 6.2-4.2 4.2a1.4 1.4 0 0 1-2 0L2.3 9.9a1.4 1.4 0 0 1 0-2L7 3.2" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M4.2 1.6l3.4 3.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>
  <path d="M2.2 8.7h8.2" stroke="currentColor" stroke-width="1.2"/>
  <path d="M12.9 10.1c1 1.4 1.6 2.3 1.6 3.1a1.6 1.6 0 1 1-3.2 0c0-.8.6-1.7 1.6-3.1z" fill="currentColor"/>
</svg>"##;

pub const ICON_ERASER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M9.6 2.4l4 4a1.2 1.2 0 0 1 0 1.7l-5.2 5.2H4.6l-2.3-2.3a1.2 1.2 0 0 1 0-1.7l5.6-6.9a1.2 1.2 0 0 1 1.7 0z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>
  <path d="M6.2 5.4l4.4 4.4" stroke="currentColor" stroke-width="1.25"/>
  <path d="M2.4 13.4h11.2" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>
</svg>"##;

pub const ICON_DARKEN_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M10.5 2.1a5.8 5.8 0 1 0 3.4 10.3A4.9 4.9 0 0 1 10.5 2.1z" fill="currentColor" stroke="currentColor" stroke-width="0.8" stroke-linejoin="round"/>
</svg>"##;

pub const ICON_BRIGHTEN_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <circle cx="8" cy="8" r="3.0" fill="none" stroke="currentColor" stroke-width="1.4"/>
  <path d="M8 1.5v1.9M8 12.6v1.9M1.5 8h1.9M12.6 8h1.9M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M12.6 3.4l-1.4 1.4M4.8 11.2l-1.4 1.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>
</svg>"##;
