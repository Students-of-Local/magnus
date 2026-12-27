//! Each query has its own range and cursor. Only the input, hash and block buffer are shared.
use super::{Encoding, invalid, needle};
use clap::ValueEnum;
use lss_core::error::Result;
use memchr::memmem::Finder;
use serde::{Deserialize, Deserializer, de::IgnoredAny};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    encoding: String,
    value: String,
    #[serde(default)]
    from: u64,
    #[serde(default, deserialize_with = "end")]
    to: Option<u64>,
}

fn end<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}

pub(super) fn header(input: &mut impl BufRead) -> Result<Vec<Search>> {
    let mut line = Vec::new();
    input
        .take(65536)
        .read_until(b'\n', &mut line)
        .map_err(|_| invalid())?;
    if line.last() != Some(&b'\n') {
        return Err(invalid());
    }
    // Serde can also decode structs from positional arrays. Require named rows.
    let rows: Vec<BTreeMap<String, IgnoredAny>> =
        serde_json::from_slice(&line).map_err(|_| invalid())?;
    if !(1..=64).contains(&rows.len()) {
        return Err(invalid());
    }
    let rows: Vec<Query> = serde_json::from_slice(&line).map_err(|_| invalid())?;
    rows.into_iter()
        .map(|row| {
            let kind = Encoding::from_str(&row.encoding, false).map_err(|_| invalid())?;
            Search::new(kind, &row.value, row.from, row.to)
        })
        .collect()
}

// Sampling can only turn this optimization off. Excluding a needle requires
// checking every byte including the saved suffix of the previous block.
pub(super) fn alphabet(data: &[u8], count: usize) -> Option<[bool; 256]> {
    let mut seen = [false; 256];
    if data[1..] == data[..data.len() - 1] {
        seen[data[0] as usize] = true;
    } else if count >= 4 {
        let mut unique = 0;
        for &x in &data[..data.len().min(128)] {
            if !seen[x as usize] {
                unique += 1;
                if unique > 16 {
                    return None;
                }
                seen[x as usize] = true;
            }
        }
        for &x in data.get(128..).unwrap_or_default() {
            seen[x as usize] = true;
        }
    } else {
        return None;
    }
    Some(seen)
}

pub(super) struct Search {
    finder: Finder<'static>,
    from: u64,
    to: Option<u64>,
    offsets: Vec<u64>,
}

impl Search {
    pub(super) fn new(kind: Encoding, value: &str, from: u64, to: Option<u64>) -> Result<Self> {
        if to.is_some_and(|n| n <= from) {
            return Err(invalid());
        }
        let pattern = needle(kind, value)?;
        Ok(Self {
            finder: Finder::new(&pattern).into_owned(),
            from,
            to,
            offsets: Vec::new(),
        })
    }

    pub(super) fn retained(&self) -> usize {
        self.finder.needle().len() - 1
    }

    pub(super) fn possible(&self, present: &[bool; 256]) -> bool {
        self.finder
            .needle()
            .iter()
            .rev()
            .all(|&x| present[x as usize])
    }

    pub(super) fn scan(&mut self, data: &[u8], base: u64, tail: usize, limit: usize) {
        if self.offsets.len() > limit {
            return;
        }
        // Skip starts wholly covered by the previous block even when another
        // query has asked us to retain a longer suffix.
        let skip = tail.saturating_sub(self.retained());
        let start = self.from.saturating_sub(base).min(data.len() as u64) as usize;
        let mut pos = skip.max(start);
        let end = self
            .to
            .unwrap_or(u64::MAX)
            .saturating_sub(base)
            .min(data.len() as u64) as usize;
        while pos < end {
            let Some(at) = self.finder.find(&data[pos..end]) else {
                break;
            };
            pos += at;
            self.offsets.push(base + pos as u64);
            if self.offsets.len() > limit {
                break;
            }
            pos += 1;
        }
    }

    pub(super) fn report(mut self, size: u64, limit: usize) -> Result<Value> {
        if self.from > size || self.to.is_some_and(|n| n > size) {
            return Err(invalid());
        }
        let more = self.offsets.len() > limit;
        self.offsets.truncate(limit);
        let mut result =
            json!({"more":more,"width":self.finder.needle().len(),"offsets":self.offsets});
        if more {
            result["next_from"] = json!(self.offsets[limit - 1] + 1);
        }
        Ok(result)
    }
}
