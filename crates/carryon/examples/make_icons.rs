//! Draws the icon files from the SVGs in `assets`. Run it after changing one:
//! `cargo run -p carryon --example make_icons`.

use std::{error::Error, fs, path::Path};

use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{Options, Resolvers, Tree},
};

/// The sizes Windows asks for, up to 250% scaling, and 256 for Explorer.
const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];
/// Up to this size the simpler drawing is clearer.
const SMALL: u32 = 24;
/// The entries of a Mac icon and their sizes. The @2x ones are apart.
const MAC: [(&[u8; 4], u32); 8] = [
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
    (b"ic14", 512),
    (b"ic09", 512),
    (b"ic10", 1024),
];

fn main() -> Result<(), Box<dyn Error>> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let load = |name: &str| -> Result<Tree, Box<dyn Error>> {
        let svg = fs::read(assets.join(name))?;
        Ok(Tree::from_data(
            &svg,
            &Options::default(),
            &Resolvers::default(),
        )?)
    };
    let (large, small) = (load("icon.svg")?, load("icon-small.svg")?);

    let mut icon = ico::IconDir::new(ico::ResourceType::Icon);
    for size in SIZES {
        let tree = if size <= SMALL { &small } else { &large };
        let image = ico::IconImage::from_rgba_data(size, size, draw(tree, size)?);
        icon.add_entry(ico::IconDirEntry::encode(&image)?);
    }
    icon.write(fs::File::create(assets.join("carryon.ico"))?)?;
    fs::write(assets.join("carryon.icns"), mac_icon(&large)?)?;
    // For tray icons outside Windows.
    fs::write(assets.join("tray.rgba"), draw(&large, 64)?)?;
    Ok(())
}

/// An `.icns` file: a header, then each size as a PNG with its own header.
fn mac_icon(tree: &Tree) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut entries = Vec::new();
    for (kind, size) in MAC {
        let png = render(tree, size)?.encode_png()?;
        entries.extend_from_slice(kind);
        entries.extend_from_slice(&u32::try_from(png.len() + 8)?.to_be_bytes());
        entries.extend_from_slice(&png);
    }
    let mut icon = b"icns".to_vec();
    icon.extend_from_slice(&u32::try_from(entries.len() + 8)?.to_be_bytes());
    icon.extend_from_slice(&entries);
    Ok(icon)
}

/// The drawing at `size` pixels square.
fn render(tree: &Tree, size: u32) -> Result<Pixmap, Box<dyn Error>> {
    let mut pixels = Pixmap::new(size, size).ok_or("no pixels")?;
    #[expect(clippy::cast_precision_loss, reason = "icons are at most 1024 pixels")]
    let scale = size as f32 / tree.size().width();
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut pixels.as_mut(),
    );
    Ok(pixels)
}

/// The drawing at `size` pixels square, as straight-alpha RGBA.
fn draw(tree: &Tree, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    Ok(render(tree, size)?
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect())
}
