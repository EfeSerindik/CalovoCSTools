//! Generates the Calovo CS Tools raster icon assets from `assets/icon.svg`.
//! Run with: `cargo run --example gen_icon`

use std::fs;
use std::path::PathBuf;

const SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

fn render_png(svg: &str, size: u32) -> Vec<u8> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default())
        .expect("valid SVG");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let scale = size as f32 / tree.size().width();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let img = image::RgbaImage::from_raw(size, size, pixmap.take())
        .expect("rgba buffer");
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

/// Packs PNG-compressed frames into a Windows ICO container.
fn build_ico(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * frames.len() as u32;
    for (size, data) in frames {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim); // width
        ico.push(dim); // height
        ico.push(0); // palette count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in frames {
        ico.extend_from_slice(data);
    }
    ico
}

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let svg = fs::read_to_string(manifest_dir.join("assets/icon.svg")).expect("read icon.svg");
    let frames: Vec<(u32, Vec<u8>)> = SIZES
        .iter()
        .map(|&size| (size, render_png(&svg, size)))
        .collect();

    // Main runtime logo (256px) used for the window/taskbar icon and the in-app brand mark.
    let logo = frames
        .iter()
        .find(|(size, _)| *size == 256)
        .map(|(_, data)| data.clone())
        .expect("256px frame");
    fs::write(manifest_dir.join("assets/Logo.png"), &logo).expect("write Logo.png");

    let ico = build_ico(&frames);
    fs::write(manifest_dir.join("assets/AppIcon.ico"), &ico).expect("write AppIcon.ico");
    println!(
        "Generated assets/Logo.png ({} bytes), assets/AppIcon.ico ({} bytes, {} frames)",
        logo.len(),
        ico.len(),
        frames.len()
    );
}
