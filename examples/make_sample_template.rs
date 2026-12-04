//! Draws the sample `$template` frame: a pastel gradient, a tilted white photo mat with a soft
//! shadow, and a few sparkles.
//!
//!     cargo run --example make_sample_template
//!
//! Writes `assets/templates/sample_under.png` and `sample_over.png`, matching the `sample`
//! template in config.example.toml. Use it as a starting point for your own frames, or draw
//! your own in any image editor.

use image::{Rgba, RgbaImage};

const SIDE: u32 = 1024;
/// Must match config.example.toml.
const X: f32 = 112.0;
const Y: f32 = 112.0;
const SIZE: f32 = 800.0;
const ANGLE_DEG: f32 = 4.0;
/// White mat width around the picture.
const MAT: f32 = 36.0;

fn main() -> anyhow::Result<()> {
    std::fs::create_dir_all("assets/templates")?;
    under().save("assets/templates/sample_under.png")?;
    over().save("assets/templates/sample_over.png")?;
    println!("Wrote assets/templates/sample_under.png and sample_over.png");
    Ok(())
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Diagonal purple → pink → peach gradient with faint bokeh dots.
fn under() -> RgbaImage {
    let stops = [(0.0, [124.0, 92.0, 255.0]), (0.55, [255.0, 128.0, 191.0]), (1.0, [255.0, 196.0, 140.0])];
    let mut img = RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let t = (x + y) as f32 / (2 * SIDE) as f32;
        let i = if t < stops[1].0 { 0 } else { 1 };
        let (t0, c0) = stops[i];
        let (t1, c1) = stops[i + 1];
        let k = (t - t0) / (t1 - t0);
        Rgba([lerp(c0[0], c1[0], k) as u8, lerp(c0[1], c1[1], k) as u8, lerp(c0[2], c1[2], k) as u8, 255])
    });

    // Deterministic pseudo-random bokeh.
    let mut seed = 0x2545_F491_u32;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    for _ in 0..40 {
        let (cx, cy, r) = (rand() * SIDE as f32, rand() * SIDE as f32, 8.0 + rand() * 40.0);
        let strength = 0.08 + rand() * 0.14;
        for y in (cy - r).max(0.0) as u32..((cy + r) as u32).min(SIDE) {
            for x in (cx - r).max(0.0) as u32..((cx + r) as u32).min(SIDE) {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                let a = (1.0 - d / r).clamp(0.0, 1.0).powf(0.6) * strength;
                let p = img.get_pixel_mut(x, y);
                for c in 0..3 {
                    p[c] = lerp(p[c] as f32, 255.0, a) as u8;
                }
            }
        }
    }
    img
}

/// Signed distance-ish: how far outside a square of half-width `half` a point is, in the square's
/// own (un-tilted) coordinates. Negative = inside.
fn square_dist(px: f32, py: f32, cx: f32, cy: f32, half: f32) -> f32 {
    let rad = ANGLE_DEG.to_radians();
    let (dx, dy) = (px - cx, py - cy);
    // Undo the counter-clockwise (on screen) tilt.
    let ux = dx * rad.cos() - dy * rad.sin();
    let uy = dx * rad.sin() + dy * rad.cos();
    ux.abs().max(uy.abs()) - half
}

/// Mat + shadow + sparkles, with a transparent window where the picture goes.
fn over() -> RgbaImage {
    let rad = ANGLE_DEG.to_radians();
    // The picture fills a tilted square whose bounding box is SIZE wide.
    let inner_half = SIZE / (rad.cos() + rad.sin()) / 2.0;
    let (cx, cy) = (X + SIZE / 2.0, Y + SIZE / 2.0);
    // Overlap the picture by 3px so its anti-aliased edge stays hidden under the mat.
    let window_half = inner_half - 3.0;
    let mat_half = inner_half + MAT;

    let mut img = RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let window = square_dist(px, py, cx, cy, window_half);
        let mat = square_dist(px, py, cx, cy, mat_half);
        if window < 0.0 {
            // Inside the window: transparent, with a 1px anti-aliased edge.
            let a = ((window + 1.0).clamp(0.0, 1.0) * 255.0) as u8;
            Rgba([255, 255, 255, a])
        } else if mat < 0.0 {
            // The mat, very slightly warm.
            Rgba([255, 252, 248, ((-mat).clamp(0.0, 1.0) * 255.0) as u8])
        } else {
            // Soft shadow, nudged down-right.
            let s = square_dist(px - 10.0, py - 14.0, cx, cy, mat_half);
            let a = (1.0 - (s / 28.0)).clamp(0.0, 1.0).powi(2) * 90.0;
            Rgba([40, 20, 60, a as u8])
        }
    });

    for (sx, sy, r) in [(70.0, 90.0, 26.0), (950.0, 140.0, 18.0), (90.0, 940.0, 16.0), (960.0, 920.0, 30.0)] {
        sparkle(&mut img, sx, sy, r);
    }
    img
}

/// A four-pointed star.
fn sparkle(img: &mut RgbaImage, cx: f32, cy: f32, r: f32) {
    let r_i = r.ceil() as i32;
    for dy in -r_i..=r_i {
        for dx in -r_i..=r_i {
            let (x, y) = (cx as i32 + dx, cy as i32 + dy);
            if x < 0 || y < 0 || x >= SIDE as i32 || y >= SIDE as i32 {
                continue;
            }
            // Astroid-like shape: |x|^0.5 + |y|^0.5 <= r^0.5
            let v = (dx.abs() as f32 / r).sqrt() + (dy.abs() as f32 / r).sqrt();
            let a = ((1.0 - v) * 6.0).clamp(0.0, 1.0);
            if a > 0.0 {
                let p = img.get_pixel_mut(x as u32, y as u32);
                let old = p[3] as f32 / 255.0;
                let out = a + old * (1.0 - a);
                for c in 0..3 {
                    p[c] = ((255.0 * a + p[c] as f32 * old * (1.0 - a)) / out.max(1e-6)) as u8;
                }
                p[3] = (out * 255.0) as u8;
            }
        }
    }
}
