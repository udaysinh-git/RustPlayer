//! Bitmaps, kept packed until they are needed.

use std::io::{Cursor, Read};

use rp_core::{Error, Result};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::reader::Reader;

const MAX_PIXELS: usize = 1 << 26;
const MAX_SIDE: usize = 16384;

#[derive(Debug, Clone)]
pub enum Bitmap {
    /// JPEG, PNG or GIF data, with separate packed transparency for JPEG.
    Photo { data: Vec<u8>, alpha: Vec<u8> },
    /// The body of DefineBitsLossless, after the character id.
    Lossless { data: Vec<u8>, has_alpha: bool },
}

#[derive(Debug, Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue, alpha. Colours are already multiplied by alpha.
    pub pixels: Vec<u8>,
}

impl Bitmap {
    pub fn decode(&self) -> Result<Image> {
        match self {
            Self::Lossless { data, has_alpha } => decode_lossless(data, *has_alpha),
            Self::Photo { data, alpha } => {
                let mut image = decode_image(data)?;
                if !alpha.is_empty() {
                    let alpha = unpack(alpha, image.width * image.height)?;
                    for (pixel, alpha) in image.pixels.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
                        for value in &mut pixel[..3] {
                            *value = (*value).min(alpha);
                        }
                        pixel[3] = alpha;
                    }
                }
                Ok(image)
            }
        }
    }
}

fn unpack(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    // A damaged end still leaves the first part of the picture usable.
    let _ = flate2::read::ZlibDecoder::new(data).take(size as u64).read_to_end(&mut out);
    out.resize(size, 0);
    Ok(out)
}

fn check(width: usize, height: usize) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || width * height > MAX_PIXELS
    {
        return Err(Error::new("a picture has an unsupported size"));
    }
    Ok(())
}

/// Reads a JPEG or PNG file.
pub fn decode_image(data: &[u8]) -> Result<Image> {
    if data.starts_with(b"\x89PNG") {
        return decode_png(data);
    }
    // Old files put an empty JPEG in front of the real one.
    let data = data.strip_prefix(&[0xFF, 0xD9, 0xFF, 0xD8]).unwrap_or(data);
    let joint = data.windows(4).position(|w| w == [0xFF, 0xD9, 0xFF, 0xD8]);
    let joined;
    let data = match joint {
        Some(at) => {
            joined = [&data[..at], &data[at + 4..]].concat();
            &joined
        }
        None => data,
    };
    let options = DecoderOptions::default()
        .set_max_width(MAX_SIDE)
        .set_max_height(MAX_SIDE)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let broken = |e: &dyn std::fmt::Debug| Error::new(format!("cannot read a picture: {e:?}"));
    decoder.decode_headers().map_err(|e| broken(&e))?;
    let (width, height) =
        decoder.dimensions().ok_or_else(|| Error::new("a picture has no size"))?;
    check(width, height)?;
    let mut pixels = decoder.decode().map_err(|e| broken(&e))?;
    pixels.resize(width * height * 4, 255);
    Ok(Image { width, height, pixels })
}

fn decode_png(data: &[u8]) -> Result<Image> {
    let broken = |e: png::DecodingError| Error::new(format!("cannot read a picture: {e}"));
    let limits = png::Limits { bytes: MAX_PIXELS * 4 };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(data), limits);
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(broken)?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    check(width, height)?;
    let mut raw = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut raw).map_err(broken)?;
    let raw = &raw[..info.buffer_size().min(raw.len())];
    let mut pixels: Vec<u8> = match info.color_type {
        png::ColorType::GrayscaleAlpha => {
            raw.as_chunks::<2>().0.iter().flat_map(|[v, a]| [*v, *v, *v, *a]).collect()
        }
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            raw.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect()
        },
        _ => return Err(Error::new("a picture has an unknown colour format")),
    };
    pixels.resize(width * height * 4, 0);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u32;
        for value in &mut pixel[..3] {
            *value = ((*value as u32 * alpha + 127) / 255) as u8;
        }
    }
    Ok(Image { width, height, pixels })
}

fn decode_lossless(data: &[u8], has_alpha: bool) -> Result<Image> {
    let mut r = Reader::new(data);
    let format = r.u8()?;
    let (width, height) = (r.u16()? as usize, r.u16()? as usize);
    check(width, height)?;
    let mut pixels = Vec::with_capacity(width * height * 4);
    match format {
        3 => {
            let colors = r.u8()? as usize + 1;
            let entry = if has_alpha { 4 } else { 3 };
            let row = width.next_multiple_of(4);
            let raw = unpack(r.rest(), colors * entry + row * height)?;
            let (palette, rows) = raw.split_at(colors * entry);
            for line in rows.chunks_exact(row) {
                for index in &line[..width] {
                    let at = *index as usize * entry;
                    match palette.get(at..at + entry) {
                        Some([r, g, b]) => pixels.extend([*r, *g, *b, 255]),
                        Some([r, g, b, a]) => {
                            pixels.extend([*r.min(a), *g.min(a), *b.min(a), *a]);
                        }
                        _ => pixels.extend([0; 4]),
                    }
                }
            }
        }
        4 => {
            let row = (width * 2).next_multiple_of(4);
            let raw = unpack(r.rest(), row * height)?;
            for line in raw.chunks_exact(row) {
                for pixel in line[..width * 2].as_chunks::<2>().0 {
                    let value = u16::from_be_bytes(*pixel);
                    let part = |shift: u16| {
                        let v = (value >> shift & 31) as u8;
                        v << 3 | v >> 2
                    };
                    pixels.extend([part(10), part(5), part(0), 255]);
                }
            }
        }
        5 => {
            for [a, r, g, b] in unpack(r.rest(), width * height * 4)?.as_chunks::<4>().0 {
                let [a, r, g, b] = [*a, *r, *g, *b];
                if has_alpha {
                    pixels.extend([r.min(a), g.min(a), b.min(a), a]);
                } else {
                    pixels.extend([r, g, b, 255]);
                }
            }
        }
        _ => return Err(Error::new("a picture has an unknown format")),
    }
    Ok(Image { width, height, pixels })
}
