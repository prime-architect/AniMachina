//! Set-of-marks drawing (C3): numbered boxes drawn on a COPY
//! of a capture for the client. The operator's actual screen
//! is never drawn on; the A6 indicator is the only
//! operator-facing overlay.

use image::RgbaImage;

const ACCENT: [u8; 4] = [255, 213, 0, 255];
const INK: [u8; 4] = [10, 10, 10, 255];

/// 3x5 digit glyphs, one u8 per row (bits 2..0, left to right).
fn glyph(digit: u32) -> [u8; 5] {
    match digit {
        0 => [0b111, 0b101, 0b101, 0b101, 0b111],
        1 => [0b010, 0b110, 0b010, 0b010, 0b111],
        2 => [0b111, 0b001, 0b111, 0b100, 0b111],
        3 => [0b111, 0b001, 0b011, 0b001, 0b111],
        4 => [0b101, 0b101, 0b111, 0b001, 0b001],
        5 => [0b111, 0b100, 0b111, 0b001, 0b111],
        6 => [0b111, 0b100, 0b111, 0b101, 0b111],
        7 => [0b111, 0b001, 0b010, 0b010, 0b010],
        8 => [0b111, 0b101, 0b111, 0b101, 0b111],
        _ => [0b111, 0b101, 0b111, 0b001, 0b111],
    }
}

fn put(img: &mut RgbaImage, x: i32, y: i32, rgba: [u8; 4]) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, image::Rgba(rgba));
    }
}

/// Draw numbered boxes on a PNG copy. Boxes are
/// (x1, y1, x2, y2, number) in image pixels (already scaled).
pub fn draw_marks(png_bytes: &[u8], boxes: &[(i32, i32, i32, i32, usize)]) -> Result<Vec<u8>, String> {
    let mut img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("marks decode: {e}"))?
        .to_rgba8();
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w <= 0 || h <= 0 {
        return Err("marks: empty image".to_string());
    }
    for &(x1, y1, x2, y2, num) in boxes {
        let x1 = x1.clamp(0, w - 1);
        let y1 = y1.clamp(0, h - 1);
        let x2 = x2.clamp(0, w - 1);
        let y2 = y2.clamp(0, h - 1);
        if x2 <= x1 || y2 <= y1 {
            continue;
        }
        for t in 0..2 {
            for x in x1..=x2 {
                put(&mut img, x, y1 + t, ACCENT);
                put(&mut img, x, y2 - t, ACCENT);
            }
            for y in y1..=y2 {
                put(&mut img, x1 + t, y, ACCENT);
                put(&mut img, x2 - t, y, ACCENT);
            }
        }
        // Number label: accent chip with ink digits at the box's
        // top-left, digits drawn 2x.
        let label = num.to_string();
        let lw = (label.len() as i32) * 8 + 2;
        let lh = 12;
        for y in y1..(y1 + lh).min(h) {
            for x in x1..(x1 + lw).min(w) {
                put(&mut img, x, y, ACCENT);
            }
        }
        for (di, ch) in label.chars().enumerate() {
            let g = glyph(ch.to_digit(10).unwrap_or(0));
            let gx = x1 + 1 + di as i32 * 8;
            let gy = y1 + 1;
            for (row, bits) in g.iter().enumerate() {
                for col in 0..3 {
                    if (bits >> (2 - col)) & 1 == 1 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                put(&mut img, gx + col * 2 + dx, gy + row as i32 * 2 + dy, INK);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    use image::ImageEncoder;
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    img.write_with_encoder(encoder)
        .map_err(|e| format!("marks encode: {e}"))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba([30, 30, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        use image::ImageEncoder;
        img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn draws_border_and_label() {
        let png = solid_png(24, 24);
        let marked = draw_marks(&png, &[(2, 2, 20, 20, 7)]).unwrap();
        let img = image::load_from_memory(&marked).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(2, 2).0, ACCENT);
        assert_eq!(img.get_pixel(19, 19).0, ACCENT);
        assert_eq!(img.get_pixel(12, 12).0, [30, 30, 30, 255]);
        // Label area at top-left has ink digit pixels.
        let mut ink_found = false;
        for y in 0..14 {
            for x in 0..16 {
                if img.get_pixel(x, y).0 == INK {
                    ink_found = true;
                }
            }
        }
        assert!(ink_found);
    }

    #[test]
    fn out_of_bounds_boxes_clamp() {
        let png = solid_png(16, 16);
        let marked = draw_marks(&png, &[(-5, -5, 100, 100, 12), (0, 0, 0, 0, 3)]).unwrap();
        let img = image::load_from_memory(&marked).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (16, 16));
    }
}