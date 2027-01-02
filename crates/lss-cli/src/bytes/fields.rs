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

    fn decode(&self, stored: &[u8]) -> Scalar {
        let n = stored.len();
        let mut bytes = [0; 8];
        bytes[..n].copy_from_slice(stored);
        if self.name.ends_with("be") {
            bytes[..n].reverse();
        }
        let bits = u64::from_le_bytes(bytes);
        if let Some((lsb, width)) = self.bits {
            Scalar::Int(((bits >> lsb) & (u64::MAX >> (64 - width))) as i128)
        } else if self.name.starts_with('i') {
            let shift = 64 - 8 * n;
            Scalar::Int((((bits << shift) as i64) >> shift) as i128)
        } else if self.name.starts_with("f32") {
            Scalar::Single(f32::from_bits(bits as u32))
        } else if self.name.starts_with("f64") {
            Scalar::Double(f64::from_bits(bits))
        } else {
            Scalar::Int(bits as i128)
        }
    }

    pub(super) fn report(self, size: u64) -> Result<Value> {
        if size < self.end {
            return Err(invalid());
        }
        let raw = &self.bytes[..(self.end - self.offset) as usize];
        let mut row = json!({"offset":self.offset,"type":self.name,"hex":hex::encode(raw)});
        if let Some((lsb, width)) = self.bits {
            row["lsb"] = json!(lsb);
            row["width"] = json!(width);
        }
        row["value"] = Value::String(match self.decode(raw) {
            Scalar::Int(n) => n.to_string(),
            Scalar::Single(x) => format!("{x:?}"),
            Scalar::Double(x) => format!("{x:?}"),
        });
        Ok(row)
    }

    fn bound(&self, text: &str) -> Result<Scalar> {
        let width = self
            .bits
            .map_or((self.end - self.offset) * 8, |(_, width)| width);
        let bound = if self.name.starts_with('u') {
            let n = i128::from(number(text)?);
            if n >= 1_i128 << width {
                return Err(invalid());
            }
            Scalar::Int(n)
        } else if self.name.starts_with('i') {
            let n = text.parse::<i64>().map_err(|_| invalid())? as i128;
            let half = 1_i128 << (width - 1);
            if !(-half..half).contains(&n) {
                return Err(invalid());
            }
            Scalar::Int(n)
        } else {
            // Parse directly at the stored precision. Widen only for validation.
            let (value, n) = if self.name.starts_with("f32") {
                let x = text.parse::<f32>().map_err(|_| invalid())?;
                (Scalar::Single(x), f64::from(x))
            } else {
                let x = text.parse::<f64>().map_err(|_| invalid())?;
                (Scalar::Double(x), x)
            };
            let underflow = n == 0.0
                && text
                    .bytes()
                    .take_while(|b| !matches!(b, b'e' | b'E'))
                    .any(|b| matches!(b, b'1'..=b'9'));
            if !n.is_finite() || underflow {
                return Err(invalid());
            }
            value
        };
        Ok(bound)
    }
}

#[derive(PartialEq, PartialOrd)]
enum Scalar {
    Int(i128),
    Single(f32),
    Double(f64),
}

pub(super) struct Predicate<'a> {
    field: Field<'a>,
    range: std::ops::RangeInclusive<Scalar>,
}

impl<'a> Predicate<'a> {
    pub(super) fn parse(text: &'a str, stride: usize) -> Result<Self> {
        let (layout, value) = text.split_once('=').ok_or_else(invalid)?;
        let field = Field::parse(layout)?;
        if field.end > stride as u64 || value.contains("...") {
            return Err(invalid());
        }
        let (lo, hi) = value.split_once("..").unwrap_or((value, value));
        let range = field.bound(lo)?..=field.bound(hi)?;
        if range.is_empty() {
            return Err(invalid());
        }
        Ok(Self { field, range })
    }

    pub(super) fn matches(&self, record: &[u8]) -> bool {
        let f = &self.field;
        self.range
            .contains(&f.decode(&record[f.offset as usize..f.end as usize]))
    }
}
