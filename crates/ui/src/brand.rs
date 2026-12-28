//! RustSteam branding shared by the client, the tray, and the installer.

/// Transparent monochrome mark tinted by [`crate::widgets::logo`].
pub const LOGO_SVG: &[u8] = include_bytes!("../assets/ruststeam.svg");
pub const LOGO_URI: &str = "bytes://ruststeam-logo.svg";

/// Full-colour artwork used to generate the desktop icons and tray images.
const ICON_SVG: &[u8] = include_bytes!("../../../assets/icon.svg");
const SMALL_ICON_SVG: &[u8] = include_bytes!("../../../assets/icon-small.svg");

/// Straight (not premultiplied) RGBA pixels for native window and tray icons.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    use resvg::tiny_skia::{Pixmap, Transform};
    let Some(mut pixmap) = Pixmap::new(size, size) else { return Vec::new() };
    let artwork = if size <= 32 { SMALL_ICON_SVG } else { ICON_SVG };
    let tree = resvg::usvg::Tree::from_data(artwork, &resvg::usvg::Options::default())
        .expect("valid embedded RustSteam icon");
    let scale = size as f32 / tree.size().width();
    resvg::render(&tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect()
}

/// The app icon for a window.
pub fn window_icon(size: u32) -> egui::IconData {
    egui::IconData { rgba: icon_rgba(size), width: size, height: size }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruststeam_artwork_scales_to_native_icon_sizes() {
        for svg in [LOGO_SVG, ICON_SVG, SMALL_ICON_SVG] {
            let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).unwrap();
            assert_eq!(tree.size().width(), tree.size().height());
        }
        for size in [16, 24, 32, 48, 64, 128, 256] {
            let icon = window_icon(size);
            assert_eq!(icon.rgba.len(), (size * size * 4) as usize);
            assert!(icon.rgba.chunks_exact(4).any(|p| p[3] == 255));
            assert!(icon.rgba.chunks_exact(4).any(|p| p[3] == 0));
        }
    }

    #[test]
    fn packaged_icons_match_the_live_window_and_tray() {
        let ico = include_bytes!("../../../assets/icon.ico");
        let sizes = [16u32, 20, 24, 32, 40, 48, 64, 96, 128, 256];
        assert_eq!(&ico[..6], &[0, 0, 1, 0, sizes.len() as u8, 0]);
        for (index, size) in sizes.into_iter().enumerate() {
            let entry = &ico[6 + index * 16..][..16];
            assert_eq!(entry[..2], [size as u8; 2]);
            let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            let png = &ico[start..start + len];
            let decoded = image::load_from_memory(png).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (size, size));
            assert_eq!(decoded.into_raw(), icon_rgba(size));
            if size == 256 {
                assert_eq!(png, include_bytes!("../../../assets/icon-256.png"));
            }
        }
    }
}
