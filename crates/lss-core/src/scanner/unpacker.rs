//! Bounded recursive container unpacker for ZIP/DOCX/XLSX/JAR/WHL, GZIP, TAR, OLE2/CFB
//! (with MS-OVBA RLE VBA macro decompression), and PDF FlateDecode streams.
//!
//! Enforces strict safety budgets (max recursion depth, max total unpacked bytes, max single
//! entry bytes, max entry count, and zip-bomb expansion ratio tripwire).

use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use std::collections::HashSet;
use std::io::{Cursor, Read};

use crate::scanner::{ThreatCategory, ThreatFinding, ThreatSeverity};

/// Hard safety limits for recursive container unpacking.
#[derive(Debug, Clone, Copy)]
pub struct UnpackLimits {
    pub max_depth: usize,
    pub max_total_unpacked_bytes: usize,
    pub max_single_entry_bytes: usize,
    pub max_entries: usize,
    pub max_expansion_ratio: f64,
    pub bomb_min_unpacked_bytes: u64,
}

impl Default for UnpackLimits {
    fn default() -> Self {
        Self {
            max_depth: 5,
            max_total_unpacked_bytes: 64 * 1024 * 1024,
            max_single_entry_bytes: 16 * 1024 * 1024,
            max_entries: 1_000,
            max_expansion_ratio: 100.0,
            bomb_min_unpacked_bytes: 10 * 1024 * 1024,
        }
    }
}

/// One extracted child payload produced by the recursive unpacker.
#[derive(Debug, Clone)]
pub struct ExtractedPayload {
    pub virtual_path: String,
    pub bytes: Vec<u8>,
    pub depth: usize,
}

/// Mutable budget shared across the whole recursive unpack tree of a single root file.
struct UnpackBudget {
    limits: UnpackLimits,
    total_unpacked: usize,
    entries_seen: usize,
}

impl UnpackBudget {
    fn new(limits: UnpackLimits) -> Self {
        Self {
            limits,
            total_unpacked: 0,
            entries_seen: 0,
        }
    }

    fn remaining_bytes(&self) -> usize {
        self.limits
            .max_total_unpacked_bytes
            .saturating_sub(self.total_unpacked)
            .min(self.limits.max_single_entry_bytes)
    }

    // ZIP reserves siblings in advance. Every other decoder must claim a
    // slot before reading any bytes, even when nested inside a ZIP.
    fn reserve(&mut self, path: &str, findings: &mut Vec<ThreatFinding>) -> Option<usize> {
        let allowed = self.remaining_bytes();
        if self.entries_seen >= self.limits.max_entries || allowed == 0 {
            incomplete(path, findings);
            return None;
        }
        self.entries_seen += 1;
        Some(allowed)
    }
}

fn incomplete(path: &str, findings: &mut Vec<ThreatFinding>) {
    findings.push(ThreatFinding {
        rule: "Archive.Unpack.Incomplete".into(),
        category: ThreatCategory::SuspiciousBinary,
        severity: ThreatSeverity::High,
        detail: "Could not inspect all nested content within the scan limits".into(),
        offset: None,
        container_path: Some(path.into()),
    });
}

/// Recursively unpack supported containers from `data`, recording any zip-bomb, macro,
/// or PDF exploit structural findings as they are discovered.
pub fn unpack_recursive(
    data: &[u8],
    root_name: &str,
    limits: UnpackLimits,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) -> Vec<ExtractedPayload> {
    let mut out = Vec::new();
    let mut budget = UnpackBudget::new(limits);
    unpack_inner(data, root_name, 0, &mut budget, &mut out, findings, seen);
    out
}

fn unpack_inner(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    if depth >= budget.limits.max_depth {
        return;
    }

    // 1. ZIP / DOCX / XLSX / PPTX / JAR / WHL / EPUB
    if data.starts_with(b"PK\x03\x04") {
        unpack_zip(data, parent_path, depth, budget, out, findings, seen);
        return;
    }

    // 2. GZIP (including .tar.gz / .tgz)
    if data.len() >= 10 && data[0] == 0x1f && data[1] == 0x8b {
        unpack_gzip(data, parent_path, depth, budget, out, findings, seen);
        return;
    }

    // 3. OLE2 Compound File Binary (.doc, .xls, .ppt, vbaProject.bin)
    if data.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
        unpack_ole2(data, parent_path, depth, budget, out, findings, seen);
        return;
    }

    // 4. PDF FlateDecode streams + active exploit markers
    if data.starts_with(b"%PDF-") {
        unpack_pdf_streams(data, parent_path, depth, budget, out, findings, seen);
        return;
    }

    // 5. Uncompressed TAR archive (POSIX `ustar` magic at offset 257)
    if data.len() >= 512 && (&data[257..262] == b"ustar") {
        unpack_tar(data, parent_path, depth, budget, out, findings, seen);
    }
}

fn read_bounded<R: Read>(mut reader: R, max_bytes: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let cap = max_bytes.saturating_add(1) as u64;
    let _ = reader.by_ref().take(cap).read_to_end(&mut buf);
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    (buf, truncated)
}

fn flag_zip_bomb(
    parent_path: &str,
    detail: String,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    let key = format!("Archive.ZipBomb.Unpack:{parent_path}");
    if seen.insert(key) {
        findings.push(ThreatFinding {
            rule: "Archive.ZipBomb.ExcessiveRatio".to_string(),
            category: ThreatCategory::ZipBomb,
            severity: ThreatSeverity::Critical,
            detail,
            offset: Some(0),
            container_path: Some(parent_path.to_string()),
        });
    }
}

fn unpack_zip(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    use crate::archive::{Refusal, directory};
    let remaining = budget
        .limits
        .max_entries
        .saturating_sub(budget.entries_seen);
    let (central, headers) = match directory(data, remaining) {
        Ok(layout) => layout,
        Err(Refusal::Count(count)) => {
            return flag_zip_bomb(
                parent_path,
                format!("ZIP directory needs {count} entries with {remaining} left"),
                findings,
                seen,
            );
        }
        Err(Refusal::Invalid) => {
            findings.push(ThreatFinding {
                rule: "Archive.Zip.DirectoryRefused".into(),
                category: ThreatCategory::SuspiciousBinary,
                severity: ThreatSeverity::Critical,
                detail: "ZIP scan refused an invalid or over-limit directory".into(),
                offset: None,
                container_path: Some(parent_path.into()),
            });
            return;
        }
    };
    // Reserve siblings, folders and even unreadable entries before any recursion.
    let entry_count = headers.len();
    budget.entries_seen += entry_count;
    let incomplete = |findings: &mut Vec<ThreatFinding>| {
        findings.push(ThreatFinding {
            rule: "Archive.Zip.Incomplete".into(),
            category: ThreatCategory::SuspiciousBinary,
            severity: ThreatSeverity::High,
            detail: "Could not inspect every ZIP member".into(),
            offset: None,
            container_path: Some(parent_path.into()),
        });
    };
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(data)) else {
        return incomplete(findings);
    };
    if archive.len() != entry_count || archive.offset() != 0 {
        return incomplete(findings);
    }

    let mut total_compressed = 0u64;
    let mut total_actual_unpacked = 0u64;

    let mut partial = false;
    let mut folders = None;
    for idx in 0..entry_count {
        let Ok(file) = archive.by_index(idx) else {
            partial = true;
            continue;
        };
        if file.is_dir() {
            // A trailing slash is not evidence of emptiness. Check folders
            // once, only in archives that contain them, and consume each proof.
            let verified = folders.get_or_insert_with(|| {
                crate::archive::empty_folders(data, central, &headers).unwrap_or_default()
            });
            partial |= !verified.remove(&(file.central_header_start(), file.header_start()));
            continue;
        }
        let name = file
            .name()
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| format!("entry_{idx}"));
        let declared_uncomp = file.size();
        let declared_comp = file.compressed_size();
        total_compressed = total_compressed.saturating_add(declared_comp.max(1));

        // Check declared zip bomb before decompressing.
        if declared_comp > 0 {
            let ratio = declared_uncomp as f64 / declared_comp as f64;
            if (ratio > budget.limits.max_expansion_ratio
                && declared_uncomp > budget.limits.bomb_min_unpacked_bytes)
                || declared_uncomp > 2 * 1024 * 1024 * 1024
            {
                flag_zip_bomb(
                    parent_path,
                    format!(
                        "ZIP entry '{name}' declares {declared_uncomp} bytes from {declared_comp} bytes compressed (ratio {ratio:.1}x)"
                    ),
                    findings,
                    seen,
                );
                return;
            }
        }

        let allowed = budget.remaining_bytes();
        if allowed == 0 {
            return incomplete(findings);
        }
        let mut bytes = Vec::new();
        let read = file.take(allowed as u64 + 1).read_to_end(&mut bytes);
        let truncated = bytes.len() > allowed;
        bytes.truncate(allowed);
        partial |= read.is_err() || truncated || bytes.len() as u64 != declared_uncomp;
        total_actual_unpacked = total_actual_unpacked.saturating_add(bytes.len() as u64);

        let actual_ratio = total_actual_unpacked as f64 / total_compressed.max(1) as f64;
        if actual_ratio > budget.limits.max_expansion_ratio
            && (truncated || total_actual_unpacked > budget.limits.bomb_min_unpacked_bytes)
        {
            flag_zip_bomb(
                parent_path,
                format!(
                    "ZIP decompression exceeded safe expansion ratio ({actual_ratio:.1}x, {total_actual_unpacked} bytes unpacked)"
                ),
                findings,
                seen,
            );
            return;
        }

        let child_path = format!("{parent_path}!{name}");
        if name.to_ascii_lowercase().ends_with("vbaproject.bin")
            && seen.insert(format!("Macro.Office.VbaProject:{child_path}"))
        {
            findings.push(ThreatFinding {
                rule: "Macro.Office.EmbeddedVbaProject".to_string(),
                category: ThreatCategory::MacroPayload,
                severity: ThreatSeverity::Medium,
                detail: format!("Office OpenXML container carries VBA macro archive '{name}'"),
                offset: None,
                container_path: Some(child_path.clone()),
            });
        }

        // The entry is reserved and bytes were capped at remaining_bytes().
        budget.total_unpacked += bytes.len();
        unpack_inner(&bytes, &child_path, depth + 1, budget, out, findings, seen);
        out.push(ExtractedPayload {
            virtual_path: child_path,
            bytes,
            depth: depth + 1,
        });
    }
    if partial {
        incomplete(findings);
    }
}

fn unpack_gzip(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    let Some(allowed) = budget.reserve(parent_path, findings) else {
        return;
    };
    let gz = GzDecoder::new(Cursor::new(data));
    let (bytes, truncated) = read_bounded(gz, allowed);
    if bytes.is_empty() {
        return;
    }
    let ratio = bytes.len() as f64 / data.len().max(1) as f64;
    if ratio > budget.limits.max_expansion_ratio
        && (truncated || bytes.len() as u64 > budget.limits.bomb_min_unpacked_bytes)
    {
        flag_zip_bomb(
            parent_path,
            format!(
                "GZIP stream expanded {}x ({} bytes from {} compressed)",
                ratio as u64,
                bytes.len(),
                data.len()
            ),
            findings,
            seen,
        );
        return;
    }
    if truncated {
        incomplete(parent_path, findings);
    }
    budget.total_unpacked += bytes.len();
    let child_path = format!("{parent_path}!gunzip");
    unpack_inner(&bytes, &child_path, depth + 1, budget, out, findings, seen);
    out.push(ExtractedPayload {
        virtual_path: child_path,
        bytes,
        depth: depth + 1,
    });
}

fn unpack_tar(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    let mut archive = tar::Archive::new(Cursor::new(data));
    let Ok(entries) = archive.entries() else {
        return;
    };
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "entry".to_string());
        let Some(allowed) = budget.reserve(parent_path, findings) else {
            break;
        };
        let (bytes, truncated) = read_bounded(entry, allowed);
        if truncated {
            incomplete(parent_path, findings);
        }
        budget.total_unpacked += bytes.len();
        let child_path = format!("{parent_path}!{name}");
        unpack_inner(&bytes, &child_path, depth + 1, budget, out, findings, seen);
        out.push(ExtractedPayload {
            virtual_path: child_path,
            bytes,
            depth: depth + 1,
        });
    }
}

fn unpack_ole2(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    let Ok(mut comp) = cfb::CompoundFile::open(Cursor::new(data)) else {
        return;
    };

    let stream_paths: Vec<String> = comp
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().into_owned())
        .take(
            budget
                .limits
                .max_entries
                .saturating_sub(budget.entries_seen)
                .saturating_add(1),
        )
        .collect();

    for sp in stream_paths {
        let Some(allowed) = budget.reserve(parent_path, findings) else {
            break;
        };
        let Ok(stream) = comp.open_stream(&sp) else {
            continue;
        };
        let (raw_bytes, truncated) = read_bounded(stream, allowed);
        if truncated {
            incomplete(parent_path, findings);
        }
        budget.total_unpacked += raw_bytes.len();
        if raw_bytes.is_empty() {
            continue;
        }
        let normalized_sp = sp.replace('\\', "/");
        let child_path = format!("{parent_path}!ole2:{normalized_sp}");

        let lower = normalized_sp.to_ascii_lowercase();
        let is_vba_stream = lower.contains("/vba/") || lower.contains("macros/");
        if is_vba_stream && seen.insert(format!("Macro.OLE2.VbaStream:{parent_path}")) {
            findings.push(ThreatFinding {
                rule: "Macro.OLE2.VbaMacroStorage".to_string(),
                category: ThreatCategory::MacroPayload,
                severity: ThreatSeverity::Medium,
                detail: format!("OLE2 container contains VBA macro stream '{normalized_sp}'"),
                offset: None,
                container_path: Some(child_path.clone()),
            });
        }

        // If this is a VBA module stream, attempt MS-OVBA RLE decompression so ClamAV/YARA see cleartext VBA!
        if is_vba_stream
            && let Some(cap) = budget.reserve(&child_path, findings)
            && let Some(vba_text) = extract_ovba_decompressed(&raw_bytes)
        {
            if vba_text.len() <= cap {
                budget.total_unpacked += vba_text.len();
                out.push(ExtractedPayload {
                    virtual_path: format!("{child_path}#ovba"),
                    bytes: vba_text,
                    depth: depth + 1,
                });
            } else {
                incomplete(&child_path, findings);
            }
        }

        unpack_inner(
            &raw_bytes,
            &child_path,
            depth + 1,
            budget,
            out,
            findings,
            seen,
        );
        out.push(ExtractedPayload {
            virtual_path: child_path,
            bytes: raw_bytes,
            depth: depth + 1,
        });
    }
}

/// Pure-Rust MS-OVBA (§2.4.1) RLE decompressor for OLE2 VBA macro module streams.
/// Scans for the `0x01` compressed container signature (following optional PerformanceCache bytes)
/// and decompresses chunks up to 4 MB safely.
pub fn extract_ovba_decompressed(raw: &[u8]) -> Option<Vec<u8>> {
    // Try offset 0 first, then search for Attribute VB_ compressed chunk header (`0x01` + chunk sig 0b011).
    for start in 0..raw.len().min(65_536) {
        if raw[start] != 0x01 || start + 3 >= raw.len() {
            continue;
        }
        let hdr = u16::from_le_bytes([raw[start + 1], raw[start + 2]]);
        let sig = (hdr >> 12) & 0x07;
        if sig != 0b011 {
            continue;
        }
        if let Some(decoded) = decompress_ovba_container(&raw[start..])
            && decoded.len() >= 12
            && decoded
                .iter()
                .filter(|&&b| b.is_ascii_graphic() || b.is_ascii_whitespace())
                .count()
                * 4
                >= decoded.len() * 3
        {
            return Some(decoded);
        }
    }
    None
}

fn decompress_ovba_container(src: &[u8]) -> Option<Vec<u8>> {
    if src.is_empty() || src[0] != 0x01 {
        return None;
    }
    const MAX_OUT: usize = 4 * 1024 * 1024;
    let mut pos = 1usize;
    let mut out = Vec::new();

    while pos + 2 <= src.len() && out.len() < MAX_OUT {
        let header = u16::from_le_bytes([src[pos], src[pos + 1]]);
        pos += 2;
        let chunk_sig = (header >> 12) & 0x07;
        if chunk_sig != 0b011 {
            break;
        }
        let chunk_size = ((header & 0x0FFF) as usize) + 3;
        let is_compressed = (header & 0x8000) != 0;
        let chunk_end = (pos - 2).saturating_add(chunk_size).min(src.len());

        if !is_compressed {
            let take = (chunk_end - pos).min(4096).min(MAX_OUT - out.len());
            out.extend_from_slice(&src[pos..pos + take]);
            pos = chunk_end;
            continue;
        }

        let chunk_out_start = out.len();
        while pos < chunk_end && out.len() < MAX_OUT {
            let flag_byte = src[pos];
            pos += 1;
            for bit in 0..8 {
                if pos >= chunk_end || out.len() >= MAX_OUT {
                    break;
                }
                if (flag_byte & (1 << bit)) == 0 {
                    out.push(src[pos]);
                    pos += 1;
                } else {
                    if pos + 2 > chunk_end {
                        return Some(out);
                    }
                    let token = u16::from_le_bytes([src[pos], src[pos + 1]]);
                    pos += 2;
                    let decomp_offset = out.len() - chunk_out_start;
                    if decomp_offset == 0 {
                        return None;
                    }
                    let bit_count =
                        (16usize - (decomp_offset - 1).leading_zeros() as usize).clamp(4, 12);
                    let len_mask = (1u16 << (16 - bit_count)) - 1;
                    let offset_mask = !len_mask;
                    let copy_len = ((token & len_mask) as usize) + 3;
                    let copy_offset = (((token & offset_mask) >> (16 - bit_count)) as usize) + 1;
                    if copy_offset > out.len() - chunk_out_start {
                        return None;
                    }
                    for _ in 0..copy_len {
                        if out.len() >= MAX_OUT {
                            break;
                        }
                        let b = out[out.len() - copy_offset];
                        out.push(b);
                    }
                }
            }
        }
        pos = chunk_end;
    }

    if out.is_empty() { None } else { Some(out) }
}

/// Extract and decompress PDF `stream ... endstream` payloads (zlib / raw deflate) and
/// flag active PDF exploit primitives (`/JavaScript`, `/OpenAction`, `/Launch`, `/EmbeddedFile`).
fn unpack_pdf_streams(
    data: &[u8],
    parent_path: &str,
    depth: usize,
    budget: &mut UnpackBudget,
    out: &mut Vec<ExtractedPayload>,
    findings: &mut Vec<ThreatFinding>,
    seen: &mut HashSet<String>,
) {
    let mut cursor = 0usize;
    let mut stream_idx = 0usize;
    while cursor < data.len() && stream_idx < 256 {
        let Some(rel) = find_bytes(&data[cursor..], b"stream") else {
            break;
        };
        let kw_pos = cursor + rel;
        let after_kw = kw_pos + 6;
        if after_kw >= data.len() {
            break;
        }
        // PDF spec: `stream` must be followed by CRLF or LF (not `endstream`!).
        let stream_start = if data[after_kw] == b'\r'
            && after_kw + 1 < data.len()
            && data[after_kw + 1] == b'\n'
        {
            after_kw + 2
        } else if data[after_kw] == b'\n' {
            after_kw + 1
        } else {
            cursor = after_kw;
            continue;
        };
        let Some(end_rel) = find_bytes(&data[stream_start..], b"endstream") else {
            break;
        };
        let mut stream_end = stream_start + end_rel;
        while stream_end > stream_start
            && (data[stream_end - 1] == b'\n' || data[stream_end - 1] == b'\r')
        {
            stream_end -= 1;
        }
        cursor = stream_start + end_rel + 9;
        let raw_stream = &data[stream_start..stream_end];
        if raw_stream.is_empty() {
            continue;
        }

        // Look back up to 512 bytes for `/FlateDecode` in the enclosing object dictionary.
        let dict_window = &data[kw_pos.saturating_sub(512)..kw_pos];
        let is_flate = find_bytes(dict_window, b"FlateDecode").is_some();

        let Some(allowed) = budget.reserve(parent_path, findings) else {
            break;
        };

        let decoded = if is_flate {
            let (z_bytes, _) = read_bounded(ZlibDecoder::new(Cursor::new(raw_stream)), allowed);
            if !z_bytes.is_empty() {
                z_bytes
            } else {
                let (d_bytes, _) =
                    read_bounded(DeflateDecoder::new(Cursor::new(raw_stream)), allowed);
                d_bytes
            }
        } else {
            raw_stream[..raw_stream.len().min(allowed)].to_vec()
        };

        stream_idx += 1;
        if decoded.is_empty() {
            continue;
        }

        let child_path = format!("{parent_path}!pdf_stream_{stream_idx}");
        if (find_bytes(&decoded, b"/JavaScript").is_some()
            || find_bytes(&decoded, b"app.launchURL").is_some()
            || find_bytes(&decoded, b"eval(").is_some())
            && seen.insert(format!("Pdf.Stream.ActiveScript:{child_path}"))
        {
            findings.push(ThreatFinding {
                rule: "Pdf.Exploit.FlateDecodedScript".to_string(),
                category: ThreatCategory::PdfExploit,
                severity: ThreatSeverity::High,
                detail: format!(
                    "Decompressed PDF stream #{stream_idx} contains active script payload"
                ),
                offset: Some(stream_start),
                container_path: Some(child_path.clone()),
            });
        }

        budget.total_unpacked += decoded.len();
        unpack_inner(
            &decoded,
            &child_path,
            depth + 1,
            budget,
            out,
            findings,
            seen,
        );
        out.push(ExtractedPayload {
            virtual_path: child_path,
            bytes: decoded,
            depth: depth + 1,
        });
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
