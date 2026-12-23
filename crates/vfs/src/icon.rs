// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Windows: das eigene Logo eines Servers als Symbol (`.ico`) für den
//! Sync-Ordner. Windows nimmt als Ordnersymbol nur `.ico` (oder Symbole aus
//! Programmdateien), das Logo kann aber PNG, JPEG, WebP, GIF oder SVG sein.

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::FilterType;
use image::{ExtendedColorType, RgbaImage};

/// Größen im Symbol (Explorer wählt je nach Ansicht die passende)
const SIZES: [u32; 5] = [16, 24, 32, 48, 256];

/// Logo (`ext`: Dateiendung nach Bildformat) als `.ico` mit mehreren Größen.
/// Nicht quadratische Logos werden mittig auf transparentem Grund eingepasst.
pub fn to_ico(bytes: &[u8], ext: &str) -> Result<Vec<u8>, String> {
    let images = if ext == "svg" { svg_images(bytes)? } else { raster_images(bytes)? };
    let frames = images
        .iter()
        .map(|i| IcoFrame::as_png(i.as_raw(), i.width(), i.height(), ExtendedColorType::Rgba8))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Seitenlängen, mit denen `w`×`h` in ein Quadrat der Kante `size` passt
fn fit(w: f32, h: f32, size: u32) -> (u32, u32) {
    let s = size as f32 / w.max(h);
    (((w * s).round() as u32).clamp(1, size), ((h * s).round() as u32).clamp(1, size))
}

fn raster_images(bytes: &[u8]) -> Result<Vec<RgbaImage>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("Logo lesen: {e}"))?.to_rgba8();
    if img.width() == 0 || img.height() == 0 {
        return Err("Logo ist leer".into());
    }
    Ok(SIZES
        .iter()
        .map(|&size| {
            let (w, h) = fit(img.width() as f32, img.height() as f32, size);
            let scaled = image::imageops::resize(&img, w, h, FilterType::Lanczos3);
            let mut square = RgbaImage::new(size, size);
            image::imageops::overlay(&mut square, &scaled, ((size - w) / 2).into(), ((size - h) / 2).into());
            square
        })
        .collect())
}

fn svg_images(bytes: &[u8]) -> Result<Vec<RgbaImage>, String> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).map_err(|e| format!("Logo lesen: {e}"))?;
    let (w, h) = (tree.size().width(), tree.size().height());
    SIZES
        .iter()
        .map(|&size| {
            let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("Logo ist leer")?;
            let (fw, fh) = fit(w, h, size);
            let s = fw as f32 / w;
            let (dx, dy) = ((size - fw) as f32 / 2.0, (size - fh) as f32 / 2.0);
            resvg::render(&tree, tiny_skia::Transform::from_row(s, 0.0, 0.0, s, dx, dy), &mut pixmap.as_mut());
            // tiny-skia rechnet mit vormultipliziertem Alpha, PNG ohne
            let data = pixmap
                .pixels()
                .iter()
                .flat_map(|p| {
                    let c = p.demultiply();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                })
                .collect();
            RgbaImage::from_raw(size, size, data).ok_or_else(|| "Logo umrechnen".to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(ico: &[u8]) -> Vec<(u32, u32)> {
        let dir = image::codecs::ico::IcoDecoder::new(std::io::Cursor::new(ico)).is_ok();
        assert!(dir, "kein gültiges .ico");
        // Verzeichnis: 6 Bytes Kopf, dann je Bild 16 Bytes (Breite, Höhe; 0 = 256)
        let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        (0..n)
            .map(|i| {
                let e = &ico[6 + 16 * i..];
                let d = |b: u8| if b == 0 { 256 } else { b as u32 };
                (d(e[0]), d(e[1]))
            })
            .collect()
    }

    #[test]
    fn svg_becomes_ico() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="200" height="100" fill="red"/></svg>"#;
        let ico = to_ico(svg, "svg").unwrap();
        assert_eq!(frames(&ico), SIZES.iter().map(|&s| (s, s)).collect::<Vec<_>>());
    }

    #[test]
    fn png_becomes_ico() {
        let mut png = Vec::new();
        RgbaImage::from_pixel(30, 60, image::Rgba([0, 0, 255, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ico = to_ico(&png, "png").unwrap();
        assert_eq!(frames(&ico).len(), SIZES.len());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(to_ico(b"kein Bild", "png").is_err());
        assert!(to_ico(b"<html>", "svg").is_err());
    }

    #[test]
    fn fits_into_square() {
        assert_eq!(fit(200.0, 100.0, 32), (32, 16));
        assert_eq!(fit(1.0, 1000.0, 16), (1, 16));
    }
}
