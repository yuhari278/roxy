//! The `$template` image pipeline: square → pad/zoom → tilt → resize → sandwich between layers.
//!
//! Pure functions with no Discord types, so they are easy to test and run on a blocking thread.

use std::io::Cursor;
use std::path::Path;

use anyhow::{Context as _, bail};
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgba, RgbaImage};
use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center_no_crop};

use crate::config::TemplateConfig;

/// Zoom in at most 90% (`-90`), pad out at most 1000%.
pub const MIN_MARGIN: f32 = -90.0;
pub const MAX_MARGIN: f32 = 1000.0;

/// Largest picture we agree to decode, to keep memory bounded.
const MAX_INPUT_SIDE: u32 = 8192;

/// A template with its layers decoded once at startup.
pub struct Template {
    pub name: String,
    pub description: String,
    under: Option<RgbaImage>,
    over: Option<RgbaImage>,
    x: i64,
    y: i64,
    size: u32,
    angle: f32,
}

impl Template {
    /// Loads the layer files of `cfg`; relative paths are resolved from `base_dir`.
    pub fn load(cfg: &TemplateConfig, base_dir: &Path) -> anyhow::Result<Self> {
        let read = |p: &Option<std::path::PathBuf>| -> anyhow::Result<Option<RgbaImage>> {
            p.as_ref()
                .map(|p| {
                    let p = base_dir.join(p);
                    image::open(&p)
                        .with_context(|| format!("can't open template layer {}", p.display()))
                        .map(|i| i.to_rgba8())
                })
                .transpose()
        };
        let under = read(&cfg.under)?;
        let over = read(&cfg.over)?;
        match (&under, &over) {
            (None, None) => bail!("template '{}' needs an `under` or `over` image", cfg.name),
            (Some(u), Some(o)) if u.dimensions() != o.dimensions() => bail!(
                "template '{}': under {:?} and over {:?} must be the same size",
                cfg.name,
                u.dimensions(),
                o.dimensions()
            ),
            _ => {}
        }
        if cfg.size == 0 {
            bail!("template '{}': size must be > 0", cfg.name);
        }
        Ok(Self {
            name: cfg.name.clone(),
            description: cfg.description.clone(),
            under,
            over,
            x: cfg.x,
            y: cfg.y,
            size: cfg.size,
            angle: cfg.angle,
        })
    }

    #[cfg(test)]
    pub fn from_layers(
        under: Option<RgbaImage>,
        over: Option<RgbaImage>,
        x: i64,
        y: i64,
        size: u32,
        angle: f32,
    ) -> Self {
        Self { name: "test".into(), description: String::new(), under, over, x, y, size, angle }
    }

    fn canvas_size(&self) -> (u32, u32) {
        self.under.as_ref().or(self.over.as_ref()).map(|i| i.dimensions()).expect("checked in load")
    }

    /// Frames `input` (any common image format) and returns PNG bytes.
    ///
    /// `margin` is a percentage: positive adds transparent padding, negative zooms in.
    /// `background` = false leaves out the `under` layer.
    pub fn render(&self, input: &[u8], margin: f32, background: bool) -> anyhow::Result<Vec<u8>> {
        if !(MIN_MARGIN..=MAX_MARGIN).contains(&margin) {
            bail!("margin must be between {MIN_MARGIN} and {MAX_MARGIN}");
        }
        let picture = decode(input)?;
        let picture = pad(&make_square(&picture), margin);
        let picture = tilt_and_fit(&picture, self.angle, self.size);

        let (w, h) = self.canvas_size();
        let mut out = match (&self.under, background) {
            (Some(under), true) => under.clone(),
            _ => RgbaImage::new(w, h),
        };
        imageops::overlay(&mut out, &picture, self.x, self.y);
        if let Some(over) = &self.over {
            imageops::overlay(&mut out, over, 0, 0);
        }

        let mut png = Vec::new();
        DynamicImage::ImageRgba8(out).write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        Ok(png)
    }
}

fn decode(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_INPUT_SIDE);
    limits.max_image_height = Some(MAX_INPUT_SIDE);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    Ok(reader.decode().context("that doesn't look like an image I can read")?.to_rgba8())
}

/// Centres the picture on a transparent square.
fn make_square(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == h {
        return img.clone();
    }
    let side = w.max(h);
    let mut out = RgbaImage::new(side, side);
    imageops::overlay(&mut out, img, ((side - w) / 2) as i64, ((side - h) / 2) as i64);
    out
}

/// Grows (positive margin) or crops (negative margin) a square around its centre.
fn pad(img: &RgbaImage, margin: f32) -> RgbaImage {
    if margin == 0.0 {
        return img.clone();
    }
    let side = img.width();
    let new_side = ((side as f32) * (1.0 + margin / 100.0)).round().max(1.0) as u32;
    let mut out = RgbaImage::new(new_side, new_side);
    let offset = (new_side as i64 - side as i64) / 2;
    imageops::overlay(&mut out, img, offset, offset);
    out
}

/// Tilts by `angle` degrees counter-clockwise, then scales so the tilted square is `size` wide.
fn tilt_and_fit(img: &RgbaImage, angle: f32, size: u32) -> RgbaImage {
    if angle == 0.0 {
        return imageops::resize(img, size, size, FilterType::Lanczos3);
    }
    // Shrink first so the rotation works on as few pixels as possible.
    let rad = angle.to_radians();
    let spread = rad.cos().abs() + rad.sin().abs();
    let pre = ((size as f32 / spread).round() as u32).max(1);
    let small = imageops::resize(img, pre, pre, FilterType::Lanczos3);
    // imageproc rotates clockwise; templates use counter-clockwise like most editors.
    let rotated = rotate_about_center_no_crop(
        &small,
        -rad,
        Interpolation::Bicubic,
        Border::Constant(Rgba([0, 0, 0, 0])),
    );
    if rotated.dimensions() == (size, size) {
        rotated
    } else {
        imageops::resize(&rotated, size, size, FilterType::Triangle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img.clone()).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    fn solid(w: u32, h: u32, c: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba(c))
    }

    /// Renders the sample template with a test pattern to `target/template_preview*.png`, so you can
    /// eyeball a template while tuning x / y / size / angle:
    ///
    ///     cargo test preview -- --ignored
    #[test]
    #[ignore = "writes preview images; needs assets from the make_sample_template example"]
    fn preview() {
        let cfg: crate::config::Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        let t = Template::load(&cfg.templates[0], Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        // Checkerboard with a red border, so misalignment is obvious.
        let pattern = RgbaImage::from_fn(600, 400, |x, y| {
            if x < 8 || y < 8 || x >= 592 || y >= 392 {
                Rgba([230, 30, 60, 255])
            } else if (x / 50 + y / 50) % 2 == 0 {
                Rgba([40, 40, 60, 255])
            } else {
                Rgba([240, 240, 250, 255])
            }
        });
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        for (file, margin, bg) in [("", 0.0, true), ("_zoom", -20.0, true), ("_pad_nobg", 15.0, false)] {
            let png = t.render(&png(&pattern), margin, bg).unwrap();
            std::fs::write(out.join(format!("template_preview{file}.png")), png).unwrap();
        }
    }

    #[test]
    fn square_and_pad() {
        let sq = make_square(&solid(40, 20, [255, 0, 0, 255]));
        assert_eq!(sq.dimensions(), (40, 40));
        assert_eq!(sq.get_pixel(0, 0)[3], 0, "letterbox is transparent");
        assert_eq!(sq.get_pixel(20, 20)[3], 255);

        assert_eq!(pad(&sq, 50.0).dimensions(), (60, 60));
        assert_eq!(pad(&sq, -50.0).dimensions(), (20, 20));
        assert_eq!(pad(&sq, -50.0).get_pixel(10, 10)[3], 255, "zoom keeps the centre");
    }

    #[test]
    fn tilt_hits_target_size() {
        let img = solid(300, 300, [0, 255, 0, 255]);
        assert_eq!(tilt_and_fit(&img, 0.0, 100).dimensions(), (100, 100));
        let tilted = tilt_and_fit(&img, 15.0, 100);
        assert_eq!(tilted.dimensions(), (100, 100));
        assert_eq!(tilted.get_pixel(0, 0)[3], 0, "corners are transparent after tilt");
        assert_eq!(tilted.get_pixel(50, 50)[3], 255);
    }

    #[test]
    fn render_sandwich() {
        // Blue background, opaque white frame with a 50x50 hole at (25, 25).
        let under = solid(100, 100, [0, 0, 255, 255]);
        let mut over = solid(100, 100, [255, 255, 255, 255]);
        for y in 25..75 {
            for x in 25..75 {
                over.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
        let t = Template::from_layers(Some(under), Some(over), 25, 25, 50, 0.0);
        let input = png(&solid(10, 10, [255, 0, 0, 255]));

        let out = image::load_from_memory(&t.render(&input, 0.0, true).unwrap()).unwrap().to_rgba8();
        assert_eq!(out.dimensions(), (100, 100));
        assert_eq!(out.get_pixel(50, 50), &Rgba([255, 0, 0, 255]), "picture shows in the hole");
        assert_eq!(out.get_pixel(5, 5), &Rgba([255, 255, 255, 255]), "frame is on top");

        // Padded picture lets the background show; no background leaves it transparent.
        let padded = image::load_from_memory(&t.render(&input, 100.0, true).unwrap()).unwrap().to_rgba8();
        assert_eq!(padded.get_pixel(27, 27), &Rgba([0, 0, 255, 255]));
        let bare = image::load_from_memory(&t.render(&input, 100.0, false).unwrap()).unwrap().to_rgba8();
        assert_eq!(bare.get_pixel(27, 27)[3], 0);
    }

    #[test]
    fn rejects_bad_input() {
        let t = Template::from_layers(Some(solid(10, 10, [0; 4])), None, 0, 0, 10, 0.0);
        assert!(t.render(b"not an image", 0.0, true).is_err());
        assert!(t.render(&png(&solid(1, 1, [0; 4])), -100.0, true).is_err());
    }
}
