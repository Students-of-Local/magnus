//! Fixed-width selections in request order. File offsets never control allocation sizes.
use super::{MAX, invalid, number};
use lss_core::error::Result;
use serde_json::{Value, json};

pub(super) struct Field<'a> {
    offset: u64,
    end: u64,
    name: &'a str,
    bits: Option<(u64, u64)>,
    bytes: [u8; 8],
}

pub(super) fn parse(text: &str) -> Result<Vec<Field<'_>>> {
    if text.len() > MAX || text.split(',').count() > 64 {
        return Err(invalid());
    }
    text.split(',').map(Field::parse).collect()
}

impl<'a> Field<'a> {
    fn parse(text: &'a str) -> Result<Self> {
        let mut parts = text.split(':');
        let offset = number(parts.next().ok_or_else(invalid)?)?;
        let name = parts.next().ok_or_else(invalid)?;
        let len = match name {
            "u8" | "i8" => 1,
            "u16le" | "u16be" | "i16le" | "i16be" => 2,
            "u32le" | "u32be" | "i32le" | "i32be" | "f32le" | "f32be" => 4,
            "u64le" | "u64be" | "i64le" | "i64be" | "f64le" | "f64be" => 8,
            _ => return Err(invalid()),
        };
        let end = offset.checked_add(len).ok_or_else(invalid)?;
        let bits = if let Some(start) = parts.next() {
            let lsb = number(start)?;
            let width = number(parts.next().ok_or_else(invalid)?)?;
            if !name.starts_with('u')
                || parts.next().is_some()
                || width == 0
                || lsb >= len * 8
                || width > len * 8 - lsb
            {
                return Err(invalid());
            }
            Some((lsb, width))
        } else {
            None
        };
        Ok(Self {
            offset,
            end,
            name,
            bits,
            bytes: [0; 8],
        })
    }

    pub(super) fn capture(&mut self, start: u64, end: u64, chunk: &[u8]) {
        let lo = self.offset.max(start);
        let hi = self.end.min(end);
        if lo < hi {
            let dst = (lo - self.offset) as usize;
            let src = (lo - start) as usize;
            let n = (hi - lo) as usize;
            self.bytes[dst..dst + n].copy_from_slice(&chunk[src..src + n]);
        }
    }

    pub(super) fn report(mut self, size: u64) -> Result<Value> {
        if size < self.end {
            return Err(invalid());
        }
        let n = (self.end - self.offset) as usize;
        let raw = hex::encode(&self.bytes[..n]);
        if self.name.ends_with("be") {
            self.bytes[..n].reverse();
        }
        let mut row = json!({"offset":self.offset, "type":self.name, "hex":raw});
        let bits = u64::from_le_bytes(self.bytes);
        let value = if let Some((lsb, width)) = self.bits {
            row["lsb"] = json!(lsb);
            row["width"] = json!(width);
            ((bits >> lsb) & (u64::MAX >> (64 - width))).to_string()
        } else if self.name.starts_with('i') {
            let shift = 64 - 8 * n;
            (((bits << shift) as i64) >> shift).to_string()
        } else if self.name.starts_with("f32") {
            format!("{:?}", f32::from_bits(bits as u32))
        } else if self.name.starts_with("f64") {
            format!("{:?}", f64::from_bits(bits))
        } else {
            bits.to_string()
        };
        row["value"] = Value::String(value);
        Ok(row)
    }
}
