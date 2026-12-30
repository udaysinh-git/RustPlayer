use rp_core::{Error, Result};

use crate::{Color, ColorTransform, Matrix, Rect};

/// Bounds checked reader for the byte and bit fields used in SWF files.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    /// Bits already used in the byte at `pos`.
    bit: u32,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, bit: 0 }
    }

    pub fn align(&mut self) {
        if self.bit > 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        self.align();
        let end = self.pos.checked_add(count);
        let slice = end.and_then(|end| self.data.get(self.pos..end));
        let slice = slice.ok_or_else(|| Error::new("the file ends too early"))?;
        self.pos += count;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// Text that ends with a zero byte.
    /// A number stored in as few bytes as it needs, seven bits in each.
    pub fn packed(&mut self) -> Result<u32> {
        let mut value = 0;
        for shift in (0..35).step_by(7) {
            let byte = self.u8()? as u32;
            value |= (byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        Ok(value)
    }

    pub fn string(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        loop {
            match self.u8()? {
                0 => return Ok(String::from_utf8_lossy(&bytes).into_owned()),
                byte => bytes.push(byte),
            }
        }
    }

    /// Everything not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        self.align();
        let rest = self.data.get(self.pos..).unwrap_or_default();
        self.pos = self.data.len();
        rest
    }

    /// Unsigned bit field of up to 32 bits.
    pub fn ub(&mut self, count: u32) -> Result<u32> {
        let mut left = count;
        let mut value = 0u64;
        while left > 0 {
            let byte = *self
                .data
                .get(self.pos)
                .ok_or_else(|| Error::new("the file ends too early"))?;
            let take = left.min(8 - self.bit);
            let bits = byte >> (8 - self.bit - take) & (0xFFu16 >> (8 - take)) as u8;
            value = value << take | bits as u64;
            self.bit += take;
            left -= take;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(value as u32)
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.ub(1)? == 1)
    }

    /// Signed bit field of up to 32 bits.
    pub fn sb(&mut self, count: u32) -> Result<i32> {
        if count == 0 {
            return Ok(0);
        }
        let shift = 32 - count;
        Ok((self.ub(count)? << shift) as i32 >> shift)
    }

    /// Signed 16.16 fixed point bit field.
    fn fb(&mut self, count: u32) -> Result<f32> {
        Ok(self.sb(count)? as f32 / 65536.0)
    }

    pub fn rgb(&mut self) -> Result<Color> {
        let [r, g, b] = self.array()?;
        Ok([r, g, b, 255])
    }

    pub fn rgba(&mut self) -> Result<Color> {
        self.array()
    }

    pub fn rect(&mut self) -> Result<Rect> {
        self.align();
        let bits = self.ub(5)?;
        let rect = Rect {
            x_min: self.sb(bits)?,
            x_max: self.sb(bits)?,
            y_min: self.sb(bits)?,
            y_max: self.sb(bits)?,
        };
        self.align();
        Ok(rect)
    }

    pub fn matrix(&mut self) -> Result<Matrix> {
        self.align();
        let mut matrix = Matrix::default();
        if self.flag()? {
            let bits = self.ub(5)?;
            matrix.a = self.fb(bits)?;
            matrix.d = self.fb(bits)?;
        }
        if self.flag()? {
            let bits = self.ub(5)?;
            matrix.b = self.fb(bits)?;
            matrix.c = self.fb(bits)?;
        }
        let bits = self.ub(5)?;
        matrix.tx = self.sb(bits)? as f32;
        matrix.ty = self.sb(bits)? as f32;
        self.align();
        Ok(matrix)
    }

    pub fn color_transform(&mut self, has_alpha: bool) -> Result<ColorTransform> {
        self.align();
        let has_add = self.flag()?;
        let has_multiply = self.flag()?;
        let bits = self.ub(4)?;
        let channels = if has_alpha { 4 } else { 3 };
        let mut transform = ColorTransform::default();
        if has_multiply {
            for value in &mut transform.multiply[..channels] {
                *value = self.sb(bits)? as f32 / 256.0;
            }
        }
        if has_add {
            for value in &mut transform.add[..channels] {
                *value = self.sb(bits)? as f32 / 255.0;
            }
        }
        self.align();
        Ok(transform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bit_fields_across_bytes() {
        let mut r = Reader::new(&[0b1011_0011, 0b0101_0000]);
        assert_eq!(r.ub(3).unwrap(), 0b101);
        assert_eq!(r.ub(7).unwrap(), 0b1001101);
        assert_eq!(r.sb(2).unwrap(), 0b01);
        assert!(r.ub(5).is_err());
    }

    #[test]
    fn sign_extends() {
        assert_eq!(Reader::new(&[0b1110_0000]).sb(3).unwrap(), -1);
        assert_eq!(Reader::new(&[0xFF; 4]).sb(32).unwrap(), -1);
        assert_eq!(Reader::new(&[]).sb(0).unwrap(), 0);
    }
}
