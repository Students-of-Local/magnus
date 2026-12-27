//! Classic ZIP framing shared by the scanner and the document importer.
//! Only the importer promises complete validation of every member's contents.
use crate::error::{LssError, Result};
use flate2::{Crc, Decompress, FlushDecompress, Status};
use std::collections::HashMap;

const MEMBER: usize = 8 << 20;
const TOTAL: usize = 48 << 20;

fn word(buf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buf[at], buf[at + 1]])
}

fn long(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(buf[at..at + 4].try_into().unwrap())
}

fn need(valid: bool) -> Option<()> {
    valid.then_some(())
}

// Read only the fixed end record and bounded central headers. Check the byte
// count independently of the member count before any library builds a ZIP index.
fn directory(data: &[u8], max: usize) -> Option<(usize, Vec<&[u8]>)> {
    let tail = &data[data.len().saturating_sub(65557)..];
    let at = tail.windows(4).rposition(|b| b == b"PK\x05\x06")?;
    let end = tail.get(at..at + 22)?;
    let start = long(end, 16) as usize;
    let len = long(end, 12) as usize;
    let count = word(end, 10) as usize;
    need(at + 22 + word(end, 20) as usize == tail.len() && long(end, 4) == 0)?;
    need(count > 0 && count == word(end, 8) as usize && count <= max.min(1024) && len <= 4 << 20)?;
    let mut central = data.get(start..start.checked_add(len)?)?;
    need(data.len() - start - len == tail.len() - at)?;
    need(len >= 46 && !central[len - 20..].starts_with(b"PK\x06\x07"))?;
    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        need(central.len() >= 46 && central.starts_with(b"PK\x01\x02") && word(central, 34) == 0)?;
        let span = 46
            + word(central, 28) as usize
            + word(central, 30) as usize
            + word(central, 32) as usize;
        let (header, rest) = central.split_at_checked(span)?;
        headers.push(header);
        central = rest;
    }
    need(central.is_empty())?;
    Some((start, headers))
}

pub(crate) fn scan_count(data: &[u8], max: usize) -> Option<usize> {
    directory(data, max).map(|(_, headers)| headers.len())
}

fn extra(mut bytes: &[u8]) -> Option<()> {
    while !bytes.is_empty() {
        // Size overrides and alternative Unicode names would change the interpretation.
        need(bytes.len() >= 4 && !matches!(word(bytes, 0), 1 | 0x000d | 0x7075 | 0x756e))?;
        bytes = bytes.get(4 + word(bytes, 2) as usize..)?;
    }
    Some(())
}

fn name(header: &[u8]) -> Option<&str> {
    let n = word(header, 28) as usize;
    let path = str::from_utf8(header.get(46..46 + n)?).ok()?;
    need(n <= 1024 && !path.contains(['\\', ':']) && !path.chars().any(char::is_control))?;
    let dir = path.ends_with('/');
    let parts = path.strip_suffix('/').unwrap_or(path).split('/');
    need(
        parts.clone().count() <= 64
            && parts
                .into_iter()
                .all(|p| !p.is_empty() && !p.ends_with(['.', ' '])),
    )?;
    let attr = long(header, 38);
    let kind = attr >> 28;
    need((kind == 0 || kind == if dir { 4 } else { 8 }) && (dir || attr & 16 == 0))?;
    if matches!(header[5], 0 | 10) {
        need(attr & 0x408 == 0)?;
        // LibreOffice can omit the attributes on empty stored folders.
        need(!dir || attr & 16 != 0 || (attr == 0 && word(header, 10) == 0))?;
    }
    extra(header.get(46 + n..46 + n + word(header, 30) as usize)?)?;
    Some(path)
}

fn unpack(local: &[u8], central: &[u8], path: &str, size: usize) -> Option<Vec<u8>> {
    need(local.len() >= 30 && local.starts_with(b"PK\x03\x04"))?;
    let flags = word(local, 6);
    let method = word(local, 8);
    need(local[4..14] == central[6..16] && flags & !0x080e == 0)?;
    let version = word(local, 4);
    need(match method {
        0 => matches!(version, 10 | 20) && flags & 6 == 0,
        8 => version == 20,
        _ => false,
    })?;
    let n = word(local, 26) as usize;
    let first = 30 + n + word(local, 28) as usize;
    need(local.get(30..30 + n)? == path.as_bytes())?;
    extra(local.get(30 + n..first)?)?;
    let (packed, descriptor) = local
        .get(first..)?
        .split_at_checked(long(central, 20) as usize)?;
    let expected = &central[16..28];
    if flags & 8 == 0 {
        need(descriptor.is_empty() && local[14..26] == *expected)?;
    } else {
        for k in [0, 4, 8] {
            need(long(local, 14 + k) == 0 || long(local, 14 + k) == long(expected, k))?;
        }
        need(descriptor == expected || descriptor.strip_prefix(b"PK\x07\x08") == Some(expected))?;
    }
    let data = if method == 0 {
        need(packed.len() == size)?;
        packed.to_vec()
    } else {
        // The spare byte lets us distinguish EOF from an understated output size.
        let mut decoder = Decompress::new(false);
        let mut out = vec![0; size + 1];
        need(
            decoder
                .decompress(packed, &mut out, FlushDecompress::Finish)
                .ok()?
                == Status::StreamEnd,
        )?;
        need(decoder.total_in() == packed.len() as u64 && decoder.total_out() == size as u64)?;
        out.pop();
        out
    };
    let mut crc = Crc::new();
    crc.update(&data);
    need(crc.sum() == long(central, 16))?;
    Some(data)
}

fn read(data: &[u8]) -> Option<HashMap<String, Vec<u8>>> {
    let (mut stop, mut headers) = directory(data, 1024)?;
    headers.sort_unstable_by_key(|h| long(h, 42));
    let mut remaining = TOTAL;
    let mut files = HashMap::new();
    let mut names = HashMap::new();
    for header in headers.into_iter().rev() {
        let start = long(header, 42) as usize;
        let path = name(header)?;
        let name = path.trim_end_matches('/').to_lowercase();
        need(names.insert(name, path).is_none())?;
        let size = long(header, 24) as usize;
        need(size <= MEMBER)?;
        remaining = remaining.checked_sub(size)?;
        let bytes = unpack(data.get(start..stop)?, header, path, size)?;
        if path.ends_with('/') {
            need(bytes.is_empty())?;
        } else {
            files.insert(path.to_owned(), bytes);
        }
        stop = start;
    }
    need(stop == 0 && !files.is_empty())?;
    // Explicit and implicit parents must use one spelling everywhere.
    let mut parents = HashMap::new();
    for (key, path) in &names {
        for ((i, _), (j, _)) in key.match_indices('/').zip(path.match_indices('/')) {
            let (folded, dir) = (&key[..i], &path[..=j]);
            need(names.get(folded).is_none_or(|name| *name == dir))?;
            need(*parents.entry(folded).or_insert(dir) == dir)?;
        }
    }
    Some(files)
}

pub(crate) fn documents(data: &[u8]) -> Result<HashMap<String, Vec<u8>>> {
    read(data).ok_or_else(|| LssError::Parse {
        source_name: "ZIP document".into(),
        message: "Invalid, unsupported or over-limit archive".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn package(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn exact_deflate_and_optional_descriptors() {
        let raw = package(&[("ch/1", b"test")]);
        let (at, _) = directory(&raw, 1).unwrap();
        assert_eq!(documents(&raw).unwrap()["ch/1"], b"test");
        for signed in [false, true] {
            let mut d = raw.clone();
            d[6] |= 8;
            d[at + 8] |= 8;
            let mut descriptor = Vec::from(&d[14..26]);
            if signed {
                descriptor.splice(0..0, *b"PK\x07\x08");
            }
            d[14..26].fill(0);
            let end = d.len() - 6;
            let next = (at + descriptor.len()) as u32;
            d[end..end + 4].copy_from_slice(&next.to_le_bytes());
            d.splice(at..at, descriptor);
            assert_eq!(documents(&d).unwrap()["ch/1"], b"test");
            d[at + usize::from(signed) * 4] ^= 1;
            assert!(read(&d).is_none());
        }
        for i in [
            0,
            6,
            10,
            14,
            18,
            22,
            26,
            30,
            at + 8,
            at + 16,
            at + 20,
            at + 24,
            at + 42,
            at + 46,
            raw.len() - 6,
        ] {
            let mut d = raw.clone();
            d[i] ^= 1;
            assert!(read(&d).is_none(), "byte {i}");
        }
        // A decoder may return all the right bytes without consuming its whole input.
        let mut d = raw;
        d[18] += 1;
        d[at + 20] += 1;
        let end = d.len() - 6;
        d[end..end + 4].copy_from_slice(&((at + 1) as u32).to_le_bytes());
        d.insert(at, 0);
        assert!(directory(&d, 1).is_some() && read(&d).is_none());
    }

    #[test]
    fn reject_ambiguous_names_and_enforce_limits() {
        for other in ["A", "a/b", "../b", "C:b"] {
            let d = package(&[("a", b"a"), (other, b"b")]);
            assert!(read(&d).is_none());
        }
        let mut d = package(&[("a", b""), ("b", b"")]);
        assert!(read(&d).is_some() && scan_count(&d, 1).is_none());
        let end = d.len() - 22;
        d[end + 8..end + 12].copy_from_slice(&[1, 0, 1, 0]);
        assert!(scan_count(&d, 2).is_none());
        assert!(read(&package(&[("a", &vec![0; MEMBER + 1])])).is_none());
    }

    #[test]
    fn reject_ambiguous_folders_versions_and_link_fields() {
        assert!(read(&package(&[("a/one", b"1"), ("A/two", b"2")])).is_none());
        assert!(read(&package(&[("İ/one", b"1"), ("İ/two", b"2")])).is_some());
        for id in [0x000du16, 0x756e] {
            let [lo, hi] = id.to_le_bytes();
            assert!(extra(&[lo, hi, 0, 0]).is_none());
        }
        let mut d = package(&[("a", b"test")]);
        let at = directory(&d, 1).unwrap().0;
        d[at + 5] = 0;
        d[at + 38] = 8;
        assert!(read(&d).is_none());
        d[at + 38] = 0;
        d[4] = 45;
        d[at + 6] = 45;
        assert!(read(&d).is_none());
    }

    #[test]
    fn nested_scan_bounds_the_directory_even_before_member_reads() {
        let mut inner = package(&[("a", b"test")]);
        let size = inner.len() - 10;
        inner[size..size + 4].copy_from_slice(&4_194_305u32.to_le_bytes());
        let raw = package(&[("nested.zip", &inner)]);
        let report = crate::scanner::scan_bytes(&raw, "sample.docx", None);
        assert!(report.findings.iter().any(|f| f.container_path.as_deref()
            == Some("sample.docx!nested.zip")
            && f.severity == crate::scanner::ThreatSeverity::Critical));
    }
}
