use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
};
use resvg::{tiny_skia, usvg};
use std::{env, error::Error, fs, path::PathBuf};

fn render_svg_png(
    svg: &usvg::Tree,
    size: u32,
    crop_inset: f32,
    fill_bg: Option<[u8; 4]>,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut pixels = tiny_skia::Pixmap::new(size, size).ok_or("invalid pixmap size")?;
    if let Some([r, g, b, a]) = fill_bg {
        pixels.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
    }
    let src = svg.size().width() - 2.0 * crop_inset;
    let scale = size as f32 / src;
    let offset = -crop_inset * scale;
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(offset, offset);
    resvg::render(svg, transform, &mut pixels.as_mut());
    Ok(pixels.encode_png()?)
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=assets/pigeonchat.svg");
    println!("cargo:rerun-if-changed=assets/join.svg");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Rasterize the welcome illustration once at build time for HiDPI displays.
    let banner = usvg::Tree::from_data(include_bytes!("assets/join.svg"), &Default::default())?;
    let size = banner.size().to_int_size();
    let mut pixels =
        tiny_skia::Pixmap::new(size.width() * 2, size.height() * 2).ok_or("invalid banner size")?;
    resvg::render(
        &banner,
        tiny_skia::Transform::from_scale(2., 2.),
        &mut pixels.as_mut(),
    );
    fs::write(out.join("join.png"), pixels.encode_png()?)?;
    let svg = usvg::Tree::from_data(include_bytes!("assets/pigeonchat.svg"), &Default::default())?;

    // Pre-render DPI-matched anti-aliased PNGs with the 4px SVG outer margin cropped
    // and solid brand-blue backing so GPUI's rounded clip renders full-bleed tiles crisply
    // across 100%-200% display scaling without jagged downsampling or corner seams.
    let plate_bg = Some([0x23, 0x5f, 0xce, 0xff]);
    for size in [32u32, 48, 64, 96] {
        fs::write(
            out.join(format!("pigeonchat-{size}.png")),
            render_svg_png(&svg, size, 4.0, plate_bg)?,
        )?;
    }

    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        frames.push(IcoFrame::with_encoded(
            render_svg_png(&svg, size, 0.0, None)?,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(fs::File::create(out.join("pigeonchat.ico"))?).encode_images(&frames)?;

    // GPUI loads icon resource 1 when registering its Windows window class.
    let resource = out.join("pigeonchat.rc");
    fs::write(&resource, "1 ICON \"pigeonchat.ico\"\n")?;
    embed_resource::compile(resource, embed_resource::NONE).manifest_required()?;
    Ok(())
}
