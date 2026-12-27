//! Evaluate only complete records. A partial record at a block boundary is
//! the exact suffix needed to align the next scan.
use super::{MAX, fields::Predicate, invalid};
use lss_core::error::Result;
use serde_json::{Value, json};

pub(super) struct Records<'a> {
    stride: usize,
    from: u64,
    to: Option<u64>,
    tests: Vec<Predicate<'a>>,
    offsets: Vec<u64>,
}

impl<'a> Records<'a> {
    pub(super) fn new(expr: &'a str, stride: usize, from: u64, to: Option<u64>) -> Result<Self> {
        if !(1..=65536).contains(&stride)
            || expr.len() > MAX
            || expr.split(',').count() > 8
            || to.is_some_and(|end| end < from)
        {
            return Err(invalid());
        }
        let tests = expr
            .split(',')
            .map(|test| Predicate::parse(test, stride))
            .collect::<Result<_>>()?;
        Ok(Self {
            stride,
            from,
            to,
            tests,
            offsets: vec![],
        })
    }

    pub(super) fn scan(&mut self, data: &[u8], base: u64, limit: usize) -> usize {
        let start = self.from.saturating_sub(base);
        let end = self
            .to
            .unwrap_or(u64::MAX)
            .saturating_sub(base)
            .min(data.len() as u64);
        if start >= end || self.offsets.len() > limit {
            return 0;
        }
        let slice = &data[start as usize..end as usize];
        let origin = base + start;
        if self.stride == 1 {
            // Every possible record fits in one byte. Evaluate the predicates
            // only 256 times per block, even on misses and narrow bit ranges.
            let accept: [bool; 256] =
                std::array::from_fn(|i| self.tests.iter().all(|p| p.matches(&[i as u8])));
            let mut values = (0..=u8::MAX).filter(|v| accept[*v as usize]);
            let remaining = limit + 1 - self.offsets.len();
            if let Some(first) = values.next() {
                if values.next().is_none() {
                    self.offsets.extend(
                        memchr::memchr_iter(first, slice)
                            .take(remaining)
                            .map(|i| origin + i as u64),
                    );
                } else {
                    self.offsets.extend(
                        slice
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| accept[**b as usize])
                            .take(remaining)
                            .map(|(i, _)| origin + i as u64),
                    );
                }
            }
            return 0;
        }
        let mut rows = slice.chunks_exact(self.stride);
        for (i, row) in rows.by_ref().enumerate() {
            if self.tests.iter().all(|test| test.matches(row)) {
                self.offsets.push(origin + (i * self.stride) as u64);
                if self.offsets.len() > limit {
                    return 0;
                }
            }
        }
        if end == data.len() as u64 {
            rows.remainder().len()
        } else {
            0
        }
    }

    pub(super) fn report(mut self, size: u64, limit: usize) -> Result<Value> {
        let end = self.to.unwrap_or(size);
        if end > size || end < self.from || !(end - self.from).is_multiple_of(self.stride as u64) {
            return Err(invalid());
        }
        let more = self.offsets.len() > limit;
        self.offsets.truncate(limit);
        let mut out = json!({"width":self.stride,"more":more,"offsets":self.offsets});
        if more {
            out["next_from"] = json!(self.offsets[limit - 1] + self.stride as u64);
        }
        Ok(out)
    }
}
