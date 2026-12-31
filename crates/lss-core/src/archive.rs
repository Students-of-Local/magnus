//! Classic ZIP framing shared by the scanner and the document importer.
//! Only the importer promises complete validation of every member's contents.
use crate::error::{LssError, Result};
use flate2::{Crc, Decompress, FlushDecompress, Status};
use std::collections::{HashMap, HashSet};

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

#[derive(Debug)]
pub(crate) enum Refusal {
    Count(usize),
    Invalid,
}

// Ignore signatures too short to fit their end record and comment. Refuse
// conflicting records instead of letting the scanner choose another layout.
pub(crate) fn directory(
    data: &[u8],
    max: usize,
) -> std::result::Result<(usize, Vec<&[u8]>), Refusal> {
    use Refusal::Invalid;
    let tail = &data[data.len().saturating_sub(65557)..];
    let mut candidates = tail
        .windows(22)
        .enumerate()
        .rev()
        .filter(|(_, h)| h.starts_with(b"PK\x05\x06"));
    let framed = |i: usize, h: &[u8]| {
        i + 22 + word(h, 20) as usize == tail.len()
            && long(h, 4) == 0
            && long(h, 16) as u64 + long(h, 12) as u64 == (data.len() - tail.len() + i) as u64
    };
    let (_, end) = candidates.find(|(i, h)| framed(*i, h)).ok_or(Invalid)?;
    if candidates.any(|(i, h)| framed(i, h)) {
        return Err(Invalid);
    }
    let start = long(end, 16) as usize;
    let len = long(end, 12) as usize;
    let count = word(end, 10) as usize;
    if count == 0 || count != word(end, 8) as usize || count * 46 > len {
        return Err(Invalid);
    }
    if count > max {
        return Err(Refusal::Count(count));
    }
    if len > 4 << 20 {
        return Err(Invalid);
    }
    let mut central = &data[start..start + len];
    if central[len - 20..].starts_with(b"PK\x06\x07") {
        return Err(Invalid);
    }
    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        if central.len() < 46 || !central.starts_with(b"PK\x01\x02") || word(central, 34) != 0 {
            return Err(Invalid);
        }
        let span = 46
            + word(central, 28) as usize
            + word(central, 30) as usize
            + word(central, 32) as usize;
        let (header, rest) = central.split_at_checked(span).ok_or(Invalid)?;
        headers.push(header);
        central = rest;
    }
    if !central.is_empty() {
        return Err(Invalid);
    }
    Ok((start, headers))
}

// Only fields with known payload layouts. Info-ZIP's central UT flags
// describe the local record, but only the modification time is repeated.
fn extra(mut bytes: &[u8], central: bool) -> Option<Option<(u8, u32)>> {
    let mut seen = Vec::new();
    let mut stamp = None;
    while !bytes.is_empty() {
        let header = bytes.get(..4)?;
        let id = word(header, 0);
        let (body, next) = bytes[4..].split_at_checked(word(header, 2) as usize)?;
        need(!seen.contains(&id))?;
        seen.push(id);
        match id {
            0x5455 => {
                let (&flags, times) = body.split_first()?;
                let n = if central {
                    (flags & 1) as usize
                } else {
                    flags.count_ones() as usize
                };
                need(flags < 8 && times.len() == 4 * n)?;
                stamp = Some((flags, if flags & 1 != 0 { long(times, 0) } else { 0 }));
            }
            0x7875 => {
                let mut ids = body.strip_prefix(&[1])?;
                for _ in 0..2 {
                    let (&n, rest) = ids.split_first()?;
                    need((1..=8).contains(&n))?;
                    ids = rest.get(n as usize..)?;
                }
                need(ids.is_empty())?;
            }
            // ECMA-376 Part 2 growth hint. The initial padding can differ from the space left.
            0xa220 => need(
                body.len() >= 4 && word(body, 0) == 0xa028 && body[4..].iter().all(|b| *b == 0),
            )?,
            0x000a => need(body.len() == 32 && body.starts_with(&[0, 0, 0, 0, 1, 0, 24, 0]))?,
            _ => return None,
        }
        bytes = next;
    }
    Some(stamp)
}

fn name(header: &[u8]) -> Option<&str> {
    let n = word(header, 28) as usize;
    let path = str::from_utf8(header.get(46..46 + n)?).ok()?;
    need(n <= 1024 && !path.contains(['\\', ':']) && !path.chars().any(char::is_control))?;
    need(path.is_ascii() || word(header, 8) & 0x800 != 0)?;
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
    Some(path)
}

// CRC, compressed length and expanded length must agree with the central
// record. Only a following data descriptor permits zero placeholders.
fn check_local_fields(local: &[u8], central: &[u8]) -> Option<()> {
    let descriptor = word(central, 8) & 8;
    need(word(local, 6) & 8 == descriptor)?;
    for k in [0, 4, 8] {
        let value = long(local, 14 + k);
        need(value == long(central, 16 + k) || (descriptor != 0 && value == 0))?;
    }
    Some(())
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
    let local_time = extra(local.get(30 + n..first)?, false)?;
    let saved_time = extra(
        central.get(46 + n..46 + n + word(central, 30) as usize)?,
        true,
    )?;
    need(local_time == saved_time)?;
    let (packed, descriptor) = local
        .get(first..)?
        .split_at_checked(long(central, 20) as usize)?;
    check_local_fields(local, central)?;
    if flags & 8 == 0 {
        need(descriptor.is_empty())?;
    } else {
        let expected = &central[16..28];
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

// Only the scanner may skip folders. Bind each proof to both physical records,
// even if the central directory lists entries in a different order from disk.
pub(crate) fn empty_folders(
    data: &[u8],
    mut stop: usize,
    headers: &[&[u8]],
) -> Option<HashSet<(u64, u64)>> {
    let mut at = stop;
    let mut records = Vec::with_capacity(headers.len());
    for &header in headers {
        records.push((long(header, 42) as usize, at, header));
        at += header.len();
    }
    records.sort_unstable_by_key(|r| r.0);
    let mut verified = HashSet::new();
    for (start, offset, header) in records.into_iter().rev() {
        let local = data.get(start..stop)?;
        stop = start;
        // No sibling may share or reach into another member's local span.
        need(local.len() >= 30 && local.starts_with(b"PK\x03\x04"))?;
        let first = 30 + word(local, 26) as usize + word(local, 28) as usize;
        let packed = long(header, 20) as usize;
        let tail = local.get(first..)?.get(packed..)?;
        check_local_fields(local, header)?;
        if word(header, 8) & 8 != 0 {
            let expected = &header[16..28];
            need(
                tail.starts_with(expected)
                    || tail
                        .strip_prefix(b"PK\x07\x08")
                        .is_some_and(|d| d.starts_with(expected)),
            )?;
        }
        if long(header, 24) == 0
            && let Some(path) = name(header)
            && path.ends_with('/')
            // Never size the buffer from the archive. A single spare byte
            // suffices to disprove an empty DEFLATE stream.
            && unpack(local, header, path, 0).is_some()
        {
            verified.insert((offset as u64, start as u64));
        }
    }
    Some(verified)
}

fn read(data: &[u8]) -> Option<HashMap<String, Vec<u8>>> {
    let (mut stop, mut headers) = directory(data, 1024).ok()?;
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
        assert!(directory(&d, 1).is_ok() && read(&d).is_none());
    }

    #[test]
    fn reject_ambiguous_names_and_enforce_limits() {
        for other in ["A", "a/b", "../b", "C:b"] {
            let d = package(&[("a", b"a"), (other, b"b")]);
            assert!(read(&d).is_none());
        }
        let mut d = package(&[("a", b""), ("b", b"")]);
        assert!(read(&d).is_some() && directory(&d, 1).is_err());
        let end = d.len() - 22;
        d[end + 8..end + 12].copy_from_slice(&[1, 0, 1, 0]);
        assert!(directory(&d, 2).is_err());
        assert!(read(&package(&[("a", &vec![0; MEMBER + 1])])).is_none());
    }

    #[test]
    fn reject_ambiguous_folders_versions_and_link_fields() {
        assert!(read(&package(&[("a/one", b"1"), ("A/two", b"2")])).is_none());
        assert!(read(&package(&[("İ/one", b"1"), ("İ/two", b"2")])).is_some());
        for id in [0x000du16, 0x756e] {
            let [lo, hi] = id.to_le_bytes();
            assert!(extra(&[lo, hi, 0, 0], false).is_none());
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
    fn many(n: usize) -> Vec<u8> {
        let names: Vec<_> = (0..n).map(|i| i.to_string()).collect();
        package(
            &names
                .iter()
                .map(|s| (s.as_str(), &b"x"[..]))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn reserve_folders_and_nested_directories_before_decoding() {
        use crate::scanner::{
            ThreatCategory, ThreatSeverity, UnpackLimits, unpacker::unpack_recursive,
        };
        let scan = |bytes: &[u8], max_entries| {
            let mut findings = vec![];
            let limits = UnpackLimits {
                max_entries,
                ..Default::default()
            };
            let files = unpack_recursive(
                bytes,
                "book",
                limits,
                &mut findings,
                &mut Default::default(),
            );
            (files.len(), findings)
        };
        let nested = package(&[("a.zip", &many(2))]);
        let (count, findings) = scan(&nested, 2);
        assert_eq!(count, 1);
        assert_eq!(findings[0].container_path.as_deref(), Some("book!a.zip"));
        assert_eq!(scan(&nested, 3).0, 3);
        let later = package(&[("a.zip", &many(1)), ("b", b"other")]);
        assert_eq!(scan(&later, 2).0, 2);
        assert!(!scan(&later, 2).1.is_empty());
        let only_dir = package(&[("d/", b"")]);
        assert_eq!(scan(&package(&[("a.zip", &only_dir)]), 1).1.len(), 1);
        assert_eq!(scan(&many(1000), 1000).0, 1000);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        gz.write_all(b"research").unwrap();
        let mixed = package(&[("article.gz", &gz.finish().unwrap()), ("b", b"x")]);
        let (count, findings) = scan(&mixed, 2);
        assert_eq!(count, 2);
        assert!(
            findings
                .iter()
                .any(|f| f.container_path.as_deref() == Some("book!article.gz")
                    && f.rule == "Archive.Unpack.Incomplete")
        );
        let (count, findings) = scan(&mixed, 3);
        assert_eq!(count, 3);
        assert!(findings.is_empty());
        let pdf = b"%PDF-1.5\nstream\none\nendstream\nstream\ntwo\nendstream";
        let mut tar = tar::Builder::new(Vec::new());
        for name in ["one", "two"] {
            let mut h = tar::Header::new_ustar();
            h.set_size(1);
            h.set_mode(0o600);
            tar.append_data(&mut h, name, &b"t"[..]).unwrap();
        }
        for member in [pdf.as_slice(), &tar.into_inner().unwrap()] {
            let nested = package(&[("doc", member)]);
            let (count, findings) = scan(&nested, 2);
            assert_eq!(count, 2);
            assert_eq!(findings[0].rule, "Archive.Unpack.Incomplete");
            let (count, findings) = scan(&nested, 3);
            assert_eq!(count, 3);
            assert!(findings.is_empty());
        }
        let (count, findings) = scan(&many(1001), 1000);
        assert_eq!(count, 0);
        assert_eq!(findings[0].rule, "Archive.ZipBomb.ExcessiveRatio");
        assert_eq!(findings[0].severity, ThreatSeverity::Critical);
        assert_eq!(findings[0].category, ThreatCategory::ZipBomb);
        let large = many(1025);
        assert_eq!(scan(&large, 2000).0, 1025);
        assert!(read(&large).is_none());
    }

    fn scan(
        bytes: &[u8],
        max_entries: usize,
    ) -> (Vec<crate::scanner::unpacker::ExtractedPayload>, Vec<String>) {
        use crate::scanner::{UnpackLimits, unpacker::unpack_recursive};
        let mut findings = vec![];
        let files = unpack_recursive(
            bytes,
            "book",
            UnpackLimits {
                max_entries,
                ..Default::default()
            },
            &mut findings,
            &mut Default::default(),
        );
        (
            files,
            findings.into_iter().map(|f| f.rule).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn preceding_local_size_cannot_overlap_a_folder() {
        // Ordinary siblings cannot claim bytes that belong to the next folder.
        let mut sibling = package(&[("doc", b"notes"), ("d/", b"")]);
        let (at, headers) = directory(&sibling, 2).unwrap();
        let dir = at + headers[0].len();
        sibling[dir + 38..dir + 42].copy_from_slice(&0x41ed0010u32.to_le_bytes());
        assert!(scan(&sibling, 2).1.is_empty());
        let declared = long(&sibling, 18);
        for size in [declared + 1, 0] {
            sibling[18..22].copy_from_slice(&size.to_le_bytes());
            let (files, findings) = scan(&sibling, 2);
            assert_eq!(findings, ["Archive.Zip.Incomplete"]);
            assert_eq!(files[0].bytes, b"notes");
        }
    }

    #[test]
    fn folder_proofs_follow_physical_offsets_in_both_orders() {
        // A verified stored folder cannot vouch for a deflated neighbor.
        for hidden in [false, true] {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file(
                "a/",
                opts.compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            zip.start_file(
                "b/",
                opts.compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            if hidden {
                zip.write_all(b"notes").unwrap();
            }
            zip.start_file("word/vbaProject.bin", opts).unwrap();
            zip.write_all(b"marker").unwrap();
            let mut raw = zip.finish().unwrap().into_inner();
            let (at, headers) = directory(&raw, 3).unwrap();
            let mid = at + headers[0].len();
            let end = mid + headers[1].len();
            let local = long(headers[1], 42) as usize;
            for offset in [at, mid] {
                raw[offset + 38..offset + 42].copy_from_slice(&0x41ed0010u32.to_le_bytes());
            }
            if hidden {
                for offset in [mid + 16, local + 14] {
                    raw[offset..offset + 4].fill(0);
                    raw[offset + 8..offset + 12].fill(0);
                }
            }
            for _ in 0..2 {
                let (files, findings) = scan(&raw, 3);
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].bytes, b"marker");
                assert_eq!(findings[0], "Macro.Office.EmbeddedVbaProject");
                assert_eq!(
                    findings.iter().any(|r| r == "Archive.Zip.Incomplete"),
                    hidden
                );
                raw[at..end].rotate_left(mid - at);
            }
        }
    }

    #[test]
    fn scan_verifies_skipped_folders_and_still_reads_siblings() {
        let folder = |data: &[u8], sibling| {
            let mut raw = package(&[("d/", data), (sibling, b"notes")]);
            let (at, _) = directory(&raw, 2).unwrap();
            // start_file writes a regular file. Make the first member a folder.
            raw[at + 38..at + 42].copy_from_slice(&0x41ed0010u32.to_le_bytes());
            raw
        };
        let mut good = folder(b"", "a");
        assert_eq!(scan(&good, 1).1, ["Archive.ZipBomb.ExcessiveRatio"]);
        let (at, headers) = directory(&good, 2).unwrap();
        let (first, len) = (headers[0].len(), headers[0].len() + headers[1].len());
        good[at..at + len].rotate_left(first);
        assert!(scan(&good, 2).1.is_empty());
        for contents in [b"note".as_slice(), &vec![1; 1 << 20]] {
            let mut raw = folder(contents, "word/vbaProject.bin");
            let (at, _) = directory(&raw, 2).unwrap();
            for forged in [false, true] {
                if forged {
                    for pos in [14, at + 16] {
                        raw[pos..pos + 4].fill(0);
                        raw[pos + 8..pos + 12].fill(0);
                    }
                }
                let (files, findings) = scan(&raw, 2);
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].bytes, b"notes");
                assert_eq!(
                    findings,
                    ["Macro.Office.EmbeddedVbaProject", "Archive.Zip.Incomplete"]
                );
            }
        }
        let mut corrupt = folder(b"", "a");
        let (at, headers) = directory(&corrupt, 2).unwrap();
        let next = long(headers[1], 42) as usize;
        let offset = at + headers[0].len() + 42;
        // The empty stream must account for every compressed byte.
        let end = corrupt.len() - 6;
        corrupt[end..end + 4].copy_from_slice(&((at + 1) as u32).to_le_bytes());
        corrupt[offset..offset + 4].copy_from_slice(&((next + 1) as u32).to_le_bytes());
        corrupt[18] += 1;
        corrupt[at + 20] += 1;
        corrupt.insert(next, 0);
        assert_eq!(scan(&corrupt, 2).1, ["Archive.Zip.Incomplete"]);
        // A second record cannot reuse the same folder, even when the first is valid.
        good[at + 42..at + 46].fill(0);
        assert!(
            scan(&good, 2)
                .1
                .iter()
                .any(|r| r == "Archive.Zip.Incomplete")
        );
    }

    #[test]
    fn true_directory_byte_boundary_and_comments() {
        let raw = many(65);
        let (at, records) = directory(&raw, 65).unwrap();
        for size in [4194304usize, 4194305] {
            let mut d = raw[..at].to_vec();
            let mut pad = size - (raw.len() - 22 - at);
            for r in &records {
                let n = pad.min(65535);
                let pos = d.len();
                d.extend_from_slice(r);
                d[pos + 32..pos + 34].copy_from_slice(&(n as u16).to_le_bytes());
                d.resize(d.len() + n, b'x');
                pad -= n;
            }
            assert_eq!(d.len() - at, size);
            d.extend_from_slice(&raw[raw.len() - 22..]);
            let end = d.len() - 22;
            d[end + 12..end + 16].copy_from_slice(&(size as u32).to_le_bytes());
            assert_eq!(read(&d).is_some(), size == 4194304);
        }
        let mut d = package(&[("file", b"ok")]);
        let len = d.len() - 2;
        d[len] = 4;
        d.extend_from_slice(b"PK\x05\x06");
        assert!(read(&d).is_some());
        d[len] = 3;
        assert!(read(&d).is_none());
        d[len] = 36;
        d.extend_from_slice(&[b'A'; 32]);
        assert!(read(&d).is_some());
    }

    #[test]
    fn ignore_impossible_end_records_in_the_comment() {
        let mut d = package(&[("file", b"yes")]);
        let len = d.len();
        d[len - 2] = 23;
        d.extend_from_slice(b"PK\x05\x06");
        d.extend_from_slice(&[0; 19]);
        assert_eq!(documents(&d).unwrap()["file"], b"yes");
    }

    #[test]
    fn check_aggregate_before_allocating_the_next_member() {
        let page = vec![0; MEMBER];
        let mut files: Vec<_> = ["a", "b", "c", "d", "e", "f"]
            .into_iter()
            .map(|n| (n, page.as_slice()))
            .collect();
        assert_eq!(documents(&package(&files)).unwrap().len(), 6);
        files.push(("g", b"x"));
        assert!(documents(&package(&files)).is_err());
    }

    #[test]
    fn central_timestamp_must_describe_the_local_fields() {
        let mut d = package(&[("word/document.xml", b"early"), ("b", b"x")]);
        let (at, headers) = directory(&d, 2).unwrap();
        let local = long(headers[1], 42) as usize;
        let central = at + headers[0].len();
        let start = local + 30 + word(&d, local + 26) as usize;
        let end = d.len() - 22;
        d[end + 12..end + 16].copy_from_slice(&((end - at + 9) as u32).to_le_bytes());
        d[end + 16..end + 20].copy_from_slice(&((at + 9) as u32).to_le_bytes());
        d[central + 30] = 9;
        d[local + 28] = 9;
        let ut = *b"UT\x05\0\x01\x07\0\0\0";
        d.splice(end..end, ut);
        d.splice(start..start, ut);
        assert!(read(&d).is_some());
        d[end + 9 + 4] = 3;
        assert!(read(&d).is_none());
    }

    #[test]
    fn malformed_timestamp_in_a_later_member_refuses_an_early_paragraph() {
        assert_eq!(
            extra(b"UT\x09\0\x03\x07\0\0\0\0\0\0\0", false),
            Some(Some((3, 7)))
        );
        assert_eq!(extra(b"UT\x05\0\x03\x07\0\0\0", true), Some(Some((3, 7))));
        assert_eq!(extra(b"UT\x05\0\x03\x07\0\0\0", false), None);
        assert_eq!(extra(b"\x20\xa2\x05\0\x28\xa0\x20\0\0", false), Some(None));
        assert_eq!(extra(b"\x20\xa2\x05\0\x28\xa0\x20\0X", false), None);
        let mut d = package(&[("word/document.xml", b"early"), ("b", b"x")]);
        let (at, headers) = directory(&d, 2).unwrap();
        let local = long(headers[1], 42) as usize;
        let i = local + 30 + word(&d, local + 26) as usize;
        let end = d.len() - 6;
        d[local + 28..local + 30].copy_from_slice(&5u16.to_le_bytes());
        d[end..end + 4].copy_from_slice(&((at + 5) as u32).to_le_bytes());
        d.splice(i..i, *b"UT\x01\x00\x01");
        assert!(read(&d).is_none());
    }
}
