use std::path::Path;

use ::png::{BitDepth, ColorType, Decoder, Transformations};
use anyhow::{Context, Result, bail};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Color,
    widgets::Widget,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self {
        red: 0,
        green: 0,
        blue: 0,
        alpha: 0,
    };

    pub fn is_visible(self) -> bool {
        self.alpha >= 128
    }

    pub(crate) fn over(self, top: Self) -> Self {
        if top.alpha == 0 {
            return self;
        }
        if top.alpha == 255 {
            return top;
        }
        let top_alpha = u32::from(top.alpha);
        let base_alpha = u32::from(self.alpha) * (255 - top_alpha) / 255;
        let alpha = top_alpha + base_alpha;
        let blend = |top_channel: u8, base_channel: u8| {
            ((u32::from(top_channel) * top_alpha + u32::from(base_channel) * base_alpha) / alpha)
                as u8
        };
        Self {
            red: blend(top.red, self.red),
            green: blend(top.green, self.green),
            blue: blend(top.blue, self.blue),
            alpha: alpha as u8,
        }
    }

    fn color(self) -> Color {
        Color::Rgb(self.red, self.green, self.blue)
    }
}

/// Decoded PNG pixels rendered with half-block terminal characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngImage {
    width: u16,
    height: u16,
    pixels: Vec<Rgba>,
}

impl PngImage {
    pub fn dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
        let decoder = Decoder::new(std::io::Cursor::new(bytes));
        let reader = decoder.read_info().context("read PNG header")?;
        let info = reader.info();
        Ok((info.width, info.height))
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        let bytes =
            std::fs::read(path).with_context(|| format!("read PNG from {}", path.display()))?;
        Self::from_png(&bytes)
    }

    pub fn from_png(bytes: &[u8]) -> Result<Self> {
        let mut decoder = Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
        let mut reader = decoder.read_info().context("read PNG header")?;
        let size = reader.output_buffer_size().context("PNG is too large")?;
        let mut buffer = vec![0; size];
        let info = reader.next_frame(&mut buffer).context("decode PNG")?;
        if info.bit_depth != BitDepth::Eight {
            bail!("PNG has unsupported bit depth {:?}", info.bit_depth);
        }
        let width = u16::try_from(info.width).context("PNG width exceeds 65535 pixels")?;
        let height = u16::try_from(info.height).context("PNG height exceeds 65535 pixels")?;

        let data = &buffer[..info.buffer_size()];
        let channels = match info.color_type {
            ColorType::Rgba => 4,
            ColorType::Rgb => 3,
            ColorType::Grayscale => 1,
            ColorType::GrayscaleAlpha => 2,
            ColorType::Indexed => bail!("indexed PNG was not expanded"),
        };
        let expected = usize::from(width) * usize::from(height) * channels;
        if data.len() != expected {
            bail!(
                "PNG buffer has {} bytes, expected {expected} for {width}x{height}",
                data.len()
            );
        }
        let pixels = match info.color_type {
            ColorType::Rgba => data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[red, green, blue, alpha]| Rgba {
                    red,
                    green,
                    blue,
                    alpha,
                })
                .collect(),
            ColorType::Rgb => data
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&[red, green, blue]| Rgba {
                    red,
                    green,
                    blue,
                    alpha: 255,
                })
                .collect(),
            ColorType::Grayscale => data
                .iter()
                .map(|channel| Rgba {
                    red: *channel,
                    green: *channel,
                    blue: *channel,
                    alpha: 255,
                })
                .collect(),
            ColorType::GrayscaleAlpha => data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[gray, alpha]| Rgba {
                    red: gray,
                    green: gray,
                    blue: gray,
                    alpha,
                })
                .collect(),
            ColorType::Indexed => unreachable!("indexed PNG was rejected above"),
        };

        Self::new(width, height, pixels)
    }

    pub fn new(width: u16, height: u16, pixels: Vec<Rgba>) -> Result<Self> {
        let expected = usize::from(width) * usize::from(height);
        if pixels.len() != expected {
            bail!(
                "image buffer has {} pixels, expected {expected} for {width}x{height}",
                pixels.len()
            );
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn empty(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            pixels: vec![Rgba::TRANSPARENT; usize::from(width) * usize::from(height)],
        }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn to_rgba_bytes(&self) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(self.pixels.len() * 4);
        for pixel in &self.pixels {
            rgba.extend_from_slice(&[pixel.red, pixel.green, pixel.blue, pixel.alpha]);
        }
        rgba
    }

    pub fn pixel(&self, x: u16, y: u16) -> Rgba {
        if x >= self.width || y >= self.height {
            return Rgba::TRANSPARENT;
        }
        self.pixels[usize::from(y) * usize::from(self.width) + usize::from(x)]
    }

    pub fn set_pixel(&mut self, x: u16, y: u16, pixel: Rgba) {
        assert!(
            x < self.width && y < self.height,
            "pixel ({x}, {y}) is outside {}x{}",
            self.width,
            self.height
        );
        self.pixels[usize::from(y) * usize::from(self.width) + usize::from(x)] = pixel;
    }

    /// Copies a rectangular region into a standalone image.
    pub fn crop(&self, x: u16, y: u16, width: u16, height: u16) -> Result<Self> {
        if width == 0 || height == 0 {
            bail!("crop region must not be empty");
        }
        let right = u32::from(x) + u32::from(width);
        let bottom = u32::from(y) + u32::from(height);
        if right > u32::from(self.width) || bottom > u32::from(self.height) {
            bail!(
                "crop region {width}x{height} at ({x}, {y}) exceeds image {}x{}",
                self.width,
                self.height
            );
        }

        let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height));
        for row in y..y + height {
            let start = usize::from(row) * usize::from(self.width) + usize::from(x);
            pixels.extend_from_slice(&self.pixels[start..start + usize::from(width)]);
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

impl Widget for &PngImage {
    fn render(self, area: Rect, buffer: &mut Buffer) {
        if area.width == 0 || area.height == 0 || self.width == 0 || self.height == 0 {
            return;
        }

        let max_pixel_height = u32::from(area.height).saturating_mul(2);
        let fits_at_native = u32::from(self.width) <= u32::from(area.width)
            && u32::from(self.height) <= max_pixel_height;

        let (cells_width, cells_height) = if fits_at_native {
            let scale = (u32::from(area.width) / u32::from(self.width))
                .min(max_pixel_height / u32::from(self.height))
                .max(1);
            let w = u16::try_from(u32::from(self.width).saturating_mul(scale))
                .unwrap_or(area.width)
                .min(area.width);
            let h = u16::try_from(u32::from(self.height).saturating_mul(scale).div_ceil(2))
                .unwrap_or(area.height)
                .min(area.height);
            (w, h)
        } else {
            let width_limited_h = (u32::from(area.width) * u32::from(self.height))
                .div_ceil(u32::from(self.width))
                .div_ceil(2);
            if width_limited_h <= u32::from(area.height) {
                (area.width, (width_limited_h as u16).max(1))
            } else {
                let height_limited_w =
                    (max_pixel_height * u32::from(self.width)) / u32::from(self.height).max(1);
                ((height_limited_w as u16).clamp(1, area.width), area.height)
            }
        };

        let origin_x = area
            .x
            .saturating_add(area.width.saturating_sub(cells_width) / 2);
        let origin_y = area
            .y
            .saturating_add(area.height.saturating_sub(cells_height) / 2);
        let target_px_w = u32::from(cells_width).max(1);
        let target_px_h = u32::from(cells_height).saturating_mul(2).max(1);

        for cell_y in 0..cells_height {
            let Some(y) = origin_y.checked_add(cell_y) else {
                break;
            };
            if y >= area.bottom() {
                break;
            }
            let top_row = ((u32::from(cell_y) * 2) * u32::from(self.height)) / target_px_h;
            let bottom_row = ((u32::from(cell_y) * 2 + 1) * u32::from(self.height)) / target_px_h;
            for cell_x in 0..cells_width {
                let Some(x) = origin_x.checked_add(cell_x) else {
                    break;
                };
                if x >= area.right() {
                    break;
                }
                let column = (u32::from(cell_x) * u32::from(self.width)) / target_px_w;
                let top = self.pixel(column as u16, top_row as u16);
                let bottom = self.pixel(column as u16, bottom_row as u16);
                let Some(cell) = buffer.cell_mut(Position::new(x, y)) else {
                    continue;
                };
                match (top.is_visible(), bottom.is_visible()) {
                    (false, false) => {}
                    (true, false) => {
                        cell.set_symbol("▀")
                            .set_fg(top.color())
                            .set_bg(Color::Reset);
                    }
                    (false, true) => {
                        cell.set_symbol("▄")
                            .set_fg(bottom.color())
                            .set_bg(Color::Reset);
                    }
                    (true, true) => {
                        cell.set_symbol("▀")
                            .set_fg(top.color())
                            .set_bg(bottom.color());
                    }
                }
            }
        }
    }
}
