//! Buttons, filters and sounds.

use rp_core::{Error, Result};

use crate::reader::Reader;
use crate::{Color, Place};

#[derive(Debug, Clone)]
pub struct ButtonPart {
    /// Bit 0 up, bit 1 over, bit 2 down, bit 3 the area that reacts.
    pub states: u8,
    pub place: Place,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Blur { x: f32, y: f32, quality: u8 },
    /// Drop shadows, and glows when the distance is 0.
    Shadow {
        color: Color,
        x: f32,
        y: f32,
        /// Radians.
        angle: f32,
        distance: f32,
        strength: f32,
        inner: bool,
        knockout: bool,
        hide_object: bool,
        quality: u8,
        glow: bool,
    },
    ColorMatrix(Box<[f32; 20]>),
    /// Recognised but not drawn.
    Other,
}

/// Reads DefineButton and DefineButton2, after the character id.
pub fn read_button(r: &mut Reader, version: u8) -> Result<Vec<ButtonPart>> {
    if version >= 2 {
        r.u8()?;
        r.u16()?;
    }
    let mut parts = Vec::new();
    loop {
        let flags = r.u8()?;
        if flags == 0 {
            return Ok(parts);
        }
        let mut place = Place {
            character: Some(r.u16()?),
            depth: r.u16()?,
            matrix: Some(r.matrix()?),
            ..Place::default()
        };
        if version >= 2 {
            place.color = Some(r.color_transform(true)?);
            if flags & 0x10 != 0 {
                place.filters = read_filters(r)?;
            }
            if flags & 0x20 != 0 {
                place.blend = r.u8()?;
            }
        }
        parts.push(ButtonPart { states: flags & 15, place });
    }
}

pub fn read_filters(r: &mut Reader) -> Result<Vec<Filter>> {
    let mut filters = Vec::new();
    for _ in 0..r.u8()? {
        let kind = r.u8()?;
        filters.push(match kind {
            0 | 2 => {
                let color = r.rgba()?;
                let (x, y) = (fixed(r)?, fixed(r)?);
                let (angle, distance) = if kind == 0 { (fixed(r)?, fixed(r)?) } else { (0.0, 0.0) };
                let strength = r.u16()? as f32 / 256.0;
                let flags = r.u8()?;
                Filter::Shadow {
                    color,
                    x,
                    y,
                    angle,
                    distance,
                    strength,
                    inner: flags & 0x80 != 0,
                    knockout: flags & 0x40 != 0,
                    hide_object: flags & 0x20 == 0,
                    quality: flags & 0x1F,
                    glow: kind == 2,
                }
            }
            1 => Filter::Blur { x: fixed(r)?, y: fixed(r)?, quality: r.u8()? >> 3 },
            3 => {
                r.bytes(27)?;
                Filter::Other
            }
            4 | 7 => {
                let colors = r.u8()? as usize;
                r.bytes(colors * 5 + 19)?;
                Filter::Other
            }
            5 => {
                let (x, y) = (r.u8()? as usize, r.u8()? as usize);
                r.bytes(13 + x * y * 4)?;
                Filter::Other
            }
            6 => {
                let mut matrix = Box::new([0.0; 20]);
                for value in matrix.iter_mut() {
                    *value = f32::from_bits(r.u32()?);
                }
                Filter::ColorMatrix(matrix)
            }
            _ => return Err(Error::new("unknown filter")),
        });
    }
    Ok(filters)
}

fn fixed(r: &mut Reader) -> Result<f32> {
    Ok(r.u32()? as i32 as f32 / 65536.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundFormat {
    /// 0 and 3 raw, 1 ADPCM, 2 MP3, 6 and above speech.
    pub codec: u8,
    pub rate: u32,
    pub wide: bool,
    pub stereo: bool,
}

#[derive(Debug, Clone)]
pub struct Sound {
    pub format: SoundFormat,
    /// Number of samples in each channel.
    pub samples: u32,
    pub data: Vec<u8>,
}

/// A timeline asking for a sound.
#[derive(Debug, Clone, Default)]
pub struct SoundStart {
    pub id: u16,
    pub stop: bool,
    pub only_once: bool,
    pub loops: u16,
}

pub fn read_format(r: &mut Reader) -> Result<SoundFormat> {
    let flags = r.u8()?;
    Ok(SoundFormat {
        codec: flags >> 4,
        rate: [5512, 11025, 22050, 44100][(flags >> 2 & 3) as usize],
        wide: flags & 2 != 0,
        stereo: flags & 1 != 0,
    })
}

pub fn read_sound(r: &mut Reader) -> Result<Sound> {
    Ok(Sound { format: read_format(r)?, samples: r.u32()?, data: r.rest().to_vec() })
}

pub fn read_sound_start(r: &mut Reader) -> Result<SoundStart> {
    let id = r.u16()?;
    let flags = r.u8()?;
    for bit in [1, 2] {
        if flags & bit != 0 {
            r.u32()?;
        }
    }
    let loops = if flags & 4 != 0 { r.u16()? } else { 1 };
    Ok(SoundStart { id, stop: flags & 0x20 != 0, only_once: flags & 0x10 != 0, loops })
}
