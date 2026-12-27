//! Search supplied captions without needing a matching recording or opening media.
use super::{Hit, LocalInput, invalid};
use crate::error::Result;
use crate::media::{caption_tokens, matching_captions};
use crate::security::sanitize_external_text;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

const FILE_BYTES: u64 = 2 << 20;
const BATCH_BYTES: u64 = 32 << 20;

pub(super) fn caption(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("srt") || e.eq_ignore_ascii_case("vtt"))
}

// Test raw network prefixes before even looking at file metadata.
fn local_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    if matches!(text.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..]) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Ok(full) = std::path::absolute(path) else {
            return false;
        };
        let Some(Component::Prefix(prefix)) = full.components().next() else {
            return false;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return false;
        };
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let root = [u16::from(letter), 58, 92, 0];
        // SAFETY: the root is a NUL-terminated UTF-16 drive root, valid for this call.
        matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6)
    }
    #[cfg(not(windows))]
    true
}

// Check the mount table without probing the supplied directory. An ordinary
// stat of an automount can contact a server, even if the file does not exist.
#[cfg(target_os = "linux")]
fn on_local_mount(path: &Path, table: &str) -> Option<()> {
    let mut root = false;
    for line in table.lines() {
        let (fields, fs) = line.split_once(" - ")?;
        let mount = fields
            .split_ascii_whitespace()
            .nth(4)?
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        if path.starts_with(&mount) {
            root |= mount == "/";
            match fs.split_ascii_whitespace().next()? {
                "ext2" | "ext3" | "ext4" | "btrfs" | "xfs" | "tmpfs" | "ramfs" | "overlay"
                | "zfs" | "f2fs" | "erofs" | "vfat" | "exfat" | "ntfs3" | "iso9660"
                | "squashfs" => (),
                _ => return None,
            }
        }
    }
    root.then_some(())
}

#[cfg(target_os = "macos")]
fn on_local_mount(path: &Path) -> Option<()> {
    use rustix::fs::StatFs;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        #[cfg_attr(target_arch = "x86_64", link_name = "getfsstat$INODE64")]
        fn getfsstat(buf: *mut StatFs, size: i32, flags: i32) -> i32;
    }
    // MNT_NOWAIT returns cached records. Reject a truncated snapshot.
    let mut mounts = Vec::<StatFs>::with_capacity(512);
    let size = (mounts.capacity() * size_of::<StatFs>()).try_into().ok()?;
    // SAFETY: writable storage for size bytes. Only the records initialized
    // by getfsstat below are exposed to Rust.
    let count = usize::try_from(unsafe { getfsstat(mounts.as_mut_ptr(), size, 2) }).ok()?;
    if count == 0 || count >= mounts.capacity() {
        return None;
    }
    // SAFETY: count is the number of returned statfs structures and fits.
    unsafe {
        mounts.set_len(count);
    }
    let key = PathBuf::from(path.to_str()?.to_lowercase());
    for m in mounts {
        if m.f_flags & 0x1000 == 0 {
            // MNT_LOCAL
            let bytes: Vec<_> = m
                .f_mntonname
                .iter()
                .take_while(|&&b| b != 0)
                .map(|&b| b as u8)
                .collect();
            let mount = Path::new(std::ffi::OsStr::from_bytes(&bytes));
            // APFS firmlinks and case-insensitive volumes can alias a mount.
            let visible = mount
                .strip_prefix("/System/Volumes/Data")
                .map(|p| Path::new("/").join(p))
                .unwrap_or_else(|_| mount.to_owned());

            if key.starts_with(mount.to_str()?.to_lowercase())
                || key.starts_with(visible.to_str()?.to_lowercase())
            {
                return None;
            }
        }
    }
    Some(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_caption(path: &Path) -> Option<LocalInput> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::fs::File;
    let full = std::path::absolute(path).ok()?;
    #[cfg(target_os = "linux")]
    on_local_mount(
        &full,
        &std::fs::read_to_string("/proc/self/mountinfo").ok()?,
    )?;
    #[cfg(target_os = "macos")]
    let full = {
        let full = if full.starts_with("/var") || full.starts_with("/tmp") {
            Path::new("/private").join(full.strip_prefix("/").ok()?)
        } else {
            full
        };
        on_local_mount(&full)?;
        full
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut dir = open("/", flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    for part in full.parent()?.strip_prefix("/").ok()?.iter() {
        dir = openat(&dir, part, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    }
    let file = File::from(openat(dir, full.file_name()?, flags, Mode::empty()).ok()?);
    #[cfg(target_os = "macos")]
    if rustix::fs::fstatfs(&file).ok()?.f_flags & 0x1000 == 0 {
        return None;
    }
    let before = file.metadata().ok()?;
    before.is_file().then_some(LocalInput { file, before })
}

#[cfg(windows)]
fn open_caption(path: &Path) -> Option<LocalInput> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let full = std::path::absolute(path).ok()?;
    // Hold every directory without write/delete sharing while opening the
    // next component. Open the reparse point itself, never its target.
    let mut locks = Vec::new();
    for dir in full
        .parent()?
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip(1)
    {
        let handle = std::fs::File::options()
            .read(true)
            .share_mode(1)
            .custom_flags(0x02200000)
            .open(dir)
            .ok()?;
        let meta = handle.metadata().ok()?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return None;
        }
        locks.push(handle);
    }
    LocalInput::open(&full)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn open_caption(_: &Path) -> Option<LocalInput> {
    None
}

fn read(path: &Path, remaining: &mut u64) -> Option<String> {
    if !local_path(path)
        || !caption(path)
        || path.to_str()?.ends_with("/.")
        || path.to_str()?.ends_with(['/', '\\'])
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || sanitize_external_text(path.to_str()?, 4096) != path.to_str()?
    {
        return None;
    }
    let input = open_caption(path)?;
    let cap = (*remaining).min(FILE_BYTES);
    if input.before.len() > cap {
        return None;
    }
    let mut raw = String::new();
    let n = (&input.file).take(cap + 1).read_to_string(&mut raw).ok()? as u64;
    if n != input.before.len() {
        return None;
    }
    let now = input.file.metadata().ok()?;
    if now.len() != n || now.modified().ok()? != input.before.modified().ok()? {
        return None;
    }
    *remaining -= n;
    Some(raw)
}

pub(super) fn find(query: &str, paths: &[PathBuf], limit: usize) -> Result<Vec<Hit>> {
    let mut remaining = BATCH_BYTES;
    let mut seen = HashSet::new();
    let terms = caption_tokens(query);
    let mut ranked = Vec::new();
    for path in paths {
        if !seen.insert(path.as_os_str()) {
            continue;
        }
        if seen.len() > 64 {
            return Err(invalid("expected up to 64 distinct caption files"));
        }
        let raw = read(path, &mut remaining).ok_or_else(|| {
            invalid("expected regular UTF-8 SRT or VTT files up to 2 MiB each, 32 MiB total")
        })?;
        let raw = raw.trim_start_matches('\u{feff}');
        let matches = matching_captions(raw, query, 1024, false, limit);
        if matches.is_empty() && matching_captions(raw, "", 1024, false, 1).is_empty() {
            return Err(invalid("no usable timestamped captions in a supplied file"));
        }
        let mut counts = [0; 2];
        for cue in matches {
            let loose = !caption_tokens(&cue.text)
                .windows(terms.len())
                .any(|w| w == terms);
            let rank = &mut counts[usize::from(loose)];
            let mut hit = Hit::measured(path, "caption", &cue.text);
            hit.start_ms = Some(cue.start_ms);
            hit.end_ms = Some(cue.end_ms);
            ranked.push((loose, *rank, hit));
            *rank += 1;
        }
    }
    // Stable ties favor earlier files. No single lecture can crowd out a later exact phrase.
    ranked.sort_by_key(|(loose, rank, _)| (*loose, *rank));
    Ok(ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, hit)| hit)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::find;
    use std::fs;

    #[test]
    fn lectures_rank_exact_passages_across_files_before_limiting() {
        let d = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &str| {
            let path = d.path().join(name);
            fs::write(&path, data).unwrap();
            path
        };
        let decoy = file(
            "index.vtt",
            "00:01.000 --> 00:02.000\npicture of the column",
        );
        let a = file(
            "one.srt",
            "\u{feff}00:01,001 --> 00:02,003\ncolumn picture\n\n00:10,000 --> 00:12,000\ncolumn picture",
        );
        let b = file(
            "two.VTT",
            "WEBVTT\n\n02:01.040 --> 02:02.109\nColumn\n\n02:02.110 --> 02:03.901\npicture.",
        );
        let paths = [decoy.clone(), a.clone(), a.clone(), b.clone()];
        let hits = find("column picture", &paths, 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].source, a);
        assert_eq!(hits[1].source, b);
        assert_eq!(
            (hits[1].start_ms, hits[1].end_ms),
            (Some(121040), Some(123901))
        );
        let hits = find("column picture", &paths, 25).unwrap();
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[3].source, decoy);
        assert!(find("index", &paths, 25).unwrap().is_empty());
    }

    #[test]
    fn lectures_rank_before_truncating_and_reject_directory_links() {
        let d = tempfile::tempdir().unwrap();
        let good = d.path().join("real");
        fs::create_dir(&good).unwrap();
        let file = good.join("a.vtt");
        fs::write(
            &file,
            "00:01.000 --> 00:02.000\npicture of column\n\n00:30.000 --> 00:32.000\ncolumn picture",
        )
        .unwrap();
        let hits = find("column picture", &[file], 1).unwrap();
        assert_eq!(hits[0].start_ms, Some(30000));
        let link = d.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&good, &link).unwrap();
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_dir(&good, &link) {
            assert_eq!(err.raw_os_error(), Some(1314));
            return;
        }
        assert!(find("column", &[link.join("a.vtt")], 1).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lectures_check_each_mount_before_opening() {
        let table = "1 2 0:1 / / rw - ext4 disk rw\n2 1 0:2 / /mnt/course rw - nfs server rw\n3 1 0:3 / /auto\\040mount rw - autofs none rw";
        let local = |p: &str| super::on_local_mount(std::path::Path::new(p), table).is_some();
        assert!(!local("/mnt/course/lesson.vtt"));
        assert!(!local("/auto mount/lesson.vtt"));
        assert!(local("/mnt/courses/lesson.vtt"));
    }

    #[test]
    fn lectures_validate_even_after_filling_the_page() {
        let d = tempfile::tempdir().unwrap();
        let good = d.path().join("a.srt");
        fs::write(&good, "00:01,000 --> 00:02,000\nalgebra").unwrap();
        let rejects = |other| assert!(find("algebra", &[good.clone(), other], 1).is_err());
        let bad = d.path().join("b.srt");
        for data in [b"invalid".as_slice(), b"\xff"] {
            fs::write(&bad, data).unwrap();
            rejects(bad.clone());
        }
        let media = d.path().join("movie.mp4");
        fs::copy(&good, &media).unwrap();
        rejects(media);
        let mut remaining = 3;
        assert!(super::read(&good, &mut remaining).is_none());
        fs::File::create(&bad)
            .unwrap()
            .set_len(super::FILE_BYTES + 1)
            .unwrap();
        rejects(bad);
        #[cfg(unix)]
        {
            let link = d.path().join("link.vtt");
            std::os::unix::fs::symlink(&good, &link).unwrap();
            rejects(link);
        }
    }

    #[test]
    fn lectures_check_local_spelling_and_file_count() {
        for remote in [
            r"\\server\share\lesson.vtt",
            r"\\?\UNC\server\share\lesson.vtt",
            r"\\.\UNC\server\share\lesson.vtt",
            "//server/share/lesson.vtt",
            r"\/host/file.srt",
        ] {
            assert!(!super::local_path(std::path::Path::new(remote)));
        }
        let d = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..65)
            .map(|i| {
                let p = d.path().join(format!("{i}.vtt"));
                fs::write(&p, "00:01.000 --> 00:02.000\nmatrix").unwrap();
                p
            })
            .collect();
        assert!(find("matrix", &files, 1).is_err());
        let mut valid = files[..64].to_vec();
        valid.push(files[0].clone());
        assert_eq!(find("matrix", &valid, 1).unwrap().len(), 1);
        #[cfg(unix)]
        {
            let slash = std::path::PathBuf::from(format!("{}/", files[0].display()));
            let mut paths = [files[0].clone(), slash];
            assert!(find("matrix", &paths, 1).is_err());
            paths.reverse();
            assert!(find("matrix", &paths, 1).is_err());
        }
    }

    #[test]
    fn lectures_enforce_combined_and_individual_bytes() {
        let d = tempfile::tempdir().unwrap();
        let cap = super::FILE_BYTES as usize;
        let mut data = b"00:01.000 --> 00:02.000\nmatrix\n\n".to_vec();
        data.resize(cap + 1, b' ');
        let mut paths = Vec::new();
        for i in 0..17 {
            let path = d.path().join(format!("{i}.vtt"));
            fs::write(&path, &data[..if i < 15 { cap } else { cap / 2 }]).unwrap();
            paths.push(path);
        }
        paths.push(paths[0].clone());
        assert!(find("matrix", &paths, 1).is_ok());
        fs::write(&paths[16], &data[..cap / 2 + 1]).unwrap();
        assert!(find("matrix", &paths, 1).is_err());
        fs::write(&paths[0], data).unwrap();
        assert!(find("matrix", &paths[..1], 1).is_err());
    }
}
