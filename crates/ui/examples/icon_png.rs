//! Export the same SVG as the native windows and tray to PNG and a Windows ICO.
//! Run `cargo run -p ui --example icon_png -- target/icons`, then copy
//! icon-256.png and icon.ico to assets/.
fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&dir).expect("output directory");
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 96, 128, 256];
    // ICONDIR followed by one ICONDIRENTRY per PNG. A zero width denotes 256px.
    let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut data = Vec::new();
    for size in sizes {
        let rgba = ui::brand::icon_rgba(size);
        let img = image::RgbaImage::from_raw(size, size, rgba).expect("size");
        let path = dir.join(format!("icon-{size}.png"));
        img.save(&path).expect("save");
        let png = std::fs::read(path).expect("PNG");
        let offset = 6 + 16 * sizes.len() + data.len();
        ico.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend((png.len() as u32).to_le_bytes());
        ico.extend((offset as u32).to_le_bytes());
        data.extend(png);
    }
    ico.extend(data);
    std::fs::write(dir.join("icon.ico"), ico).expect("ICO");
}
