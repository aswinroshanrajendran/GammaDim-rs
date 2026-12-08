//! The GammaDim icon artwork, drawn in code (no image files needed).
//!
//! The icon is a round "gauge": the circle fills from the bottom up to the
//! current brightness level. It is white normally and amber when the warm tint
//! is on. Shared by the app (tray icon) and build.rs (the .exe's .ico file).

/// BGRA bytes, rows top-to-bottom, for a size x size icon.
pub fn pixels(size: u32, level: f64, warm: bool) -> Vec<u8> {
    let ring: [f64; 3] = if warm { [255.0, 196.0, 90.0] } else { [235.0, 235.0, 235.0] }; // RGB
    let fill: [f64; 3] = if warm { [255.0, 170.0, 60.0] } else { [255.0, 255.0, 255.0] };
    let s = size as f64;
    let c = (s - 1.0) / 2.0;
    let radius = s * 0.46;
    let width = (s / 14.0).max(1.0); // ring thickness
    let fill_top = (c + radius) - 2.0 * radius * level; // y above which the disc is empty
    const SS: u32 = 4; // 4x4 supersampling = smooth edges
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut ring_hits, mut fill_hits) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f64 + (sx as f64 + 0.5) / SS as f64 - 0.5;
                    let py = y as f64 + (sy as f64 + 0.5) / SS as f64 - 0.5;
                    let d = ((px - c).powi(2) + (py - c).powi(2)).sqrt();
                    if radius - width <= d && d <= radius {
                        ring_hits += 1;
                    } else if d < radius - width && py >= fill_top {
                        fill_hits += 1;
                    }
                }
            }
            let n = (SS * SS) as f64;
            let (a_ring, a_fill) = (ring_hits as f64 / n, fill_hits as f64 / n);
            let alpha = a_ring + a_fill;
            if alpha == 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let ch = |i: usize| ((ring[i] * a_ring + fill[i] * a_fill) / alpha) as u8;
            out.extend_from_slice(&[ch(2), ch(1), ch(0), (alpha.min(1.0) * 255.0) as u8]);
        }
    }
    out
}

/// Icon image in the format Windows icons use: BITMAPINFOHEADER + bottom-up BGRA + AND mask.
pub fn dib(size: u32, level: f64, warm: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    for _ in 0..6 {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    let rows = pixels(size, level, warm);
    let stride = (size * 4) as usize;
    for y in (0..size as usize).rev() {
        out.extend_from_slice(&rows[y * stride..(y + 1) * stride]);
    }
    // all-zero mask: the alpha channel decides
    out.resize(out.len() + (((size + 31) / 32) * 4 * size) as usize, 0);
    out
}

/// A multi-size .ico file (16..256 px) for the executable.
#[allow(dead_code)] // used by build.rs only
pub fn ico_file(level: f64, warm: bool) -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| dib(s, level, warm)).collect();
    let mut out = Vec::new();
    for v in [0u16, 1, sizes.len() as u16] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, img) in sizes.iter().zip(&images) {
        out.extend_from_slice(&[(s % 256) as u8, (s % 256) as u8, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        out.extend_from_slice(&img);
    }
    out
}
