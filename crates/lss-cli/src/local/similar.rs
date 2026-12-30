//! Offline similarity join. Only row numbers, aggregate counts and scores leave the process.
use serde::{Deserialize, de};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::{self, BufRead, IsTerminal, Read, Write};

const HELP: &str = r#"Pipe {"text":"/passage","threshold":80} then JSONL objects.
Use a JSON Pointer and an integer Jaccard threshold from 50 to 100 (default 80).
Compare lowercase character four-gram sets. Inspect partial and omitted before use.
See docs/datasets.md for limits and scoring."#;
const INVALID: &str = "Check the request, JSONL objects, duplicate keys and input limits.";
const LIMIT: &str = "Text or index limit exceeded. Shorten passages or reduce the corpus.";
type Checked<T> = Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    text: String,
    #[serde(default = "default_threshold")]
    threshold: usize,
}
fn default_threshold() -> usize {
    80
}

// Value alone discards duplicate keys, including in nested objects. Keep only
// strings, structure and booleans needed by the pointer and partial flag.
struct Row(Value);
impl<'de> Deserialize<'de> for Row {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Decode)
    }
}
struct Decode;
impl<'de> de::Visitor<'de> for Decode {
    type Value = Row;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Row, M::Error> {
        let mut obj = serde_json::Map::new();
        while let Some((key, Row(value))) = map.next_entry::<String, Row>()? {
            if obj.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate key"));
            }
        }
        Ok(Row(Value::Object(obj)))
    }
    fn visit_seq<S: de::SeqAccess<'de>>(self, mut seq: S) -> Result<Row, S::Error> {
        let mut items = Vec::new();
        while let Some(Row(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Row(Value::Array(items)))
    }
    fn visit_str<E>(self, s: &str) -> Result<Row, E> {
        Ok(Row(s.into()))
    }
    fn visit_bool<E>(self, b: bool) -> Result<Row, E> {
        Ok(Row(b.into()))
    }
    fn visit_unit<E>(self) -> Result<Row, E> {
        Ok(Row(Value::Null))
    }
    fn visit_f64<E>(self, _: f64) -> Result<Row, E> {
        Ok(Row(Value::Null))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Row, E> {
        Ok(Row(Value::Null))
    }
    fn visit_u64<E>(self, _: u64) -> Result<Row, E> {
        Ok(Row(Value::Null))
    }
}

struct Passage {
    row: usize,
    grams: Vec<u32>,
    parity: [u64; 8],
}
#[derive(Default)]
struct Corpus {
    passages: Vec<Passage>,
    counts: Vec<u32>,
    rows: usize,
    upstream: usize,
    skipped: usize,
    repeats: Vec<[usize; 2]>,
}

fn read(
    input: &mut impl BufRead,
    [max_bytes, max_grams, max_entries]: [usize; 3],
) -> Checked<(Corpus, usize)> {
    let mut buf = Vec::new();
    input
        .take(8193)
        .read_until(b'\n', &mut buf)
        .map_err(|_| INVALID)?;
    if buf.len() > 8192 || !buf.trim_ascii_start().starts_with(b"{") {
        return Err(INVALID);
    }
    let req: Request = serde_json::from_slice(&buf).map_err(|_| INVALID)?;
    let threshold = req.threshold;
    if !(50..=100).contains(&threshold)
        || !req.text.starts_with('/')
        || req
            .text
            .match_indices('~')
            .any(|(i, _)| !matches!(req.text.as_bytes().get(i + 1), Some(b'0' | b'1')))
    {
        return Err(INVALID);
    }
    let mut corpus = Corpus::default();
    let mut ids = HashMap::<[char; 4], u32>::new();
    let mut seen = HashMap::new();
    let (mut bytes, mut normalized, mut total) = (0, 0, 0);
    loop {
        buf.clear();
        let n = input
            .take((1 << 20) + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|_| INVALID)?;
        if n == 0 {
            break;
        }
        corpus.rows += 1;
        bytes += n;
        if n > 1 << 20
            || bytes > 256 << 20
            || corpus.rows > 250_000
            || !buf.trim_ascii_start().starts_with(b"{")
        {
            return Err(INVALID);
        }
        let Row(obj) = serde_json::from_slice(&buf).map_err(|_| INVALID)?;
        corpus.upstream += usize::from(obj.get("partial") == Some(&Value::Bool(true)));
        let Some(s) = obj.pointer(&req.text).and_then(Value::as_str) else {
            corpus.skipped += 1;
            continue;
        };
        let text = s
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        normalized += text.len();
        if text.len() > 65536 || normalized > max_bytes {
            return Err(LIMIT);
        }
        if let Some(&first) = seen.get(&text) {
            if corpus.repeats.len() < 5 {
                corpus.repeats.push([first, corpus.rows]);
            }
            continue;
        }
        let chars: Vec<_> = text.chars().collect();
        let mut grams = Vec::new();
        for g in chars.windows(4) {
            let id = ids.len() as u32;
            grams.push(*ids.entry([g[0], g[1], g[2], g[3]]).or_insert(id));
            if ids.len() > max_grams {
                return Err(LIMIT);
            }
        }
        grams.sort_unstable();
        grams.dedup();
        if grams.len() < 16 {
            corpus.skipped += 1;
            continue;
        }
        total += grams.len();
        if total > max_entries {
            return Err(LIMIT);
        }
        corpus.counts.resize(ids.len(), 0);
        for &g in &grams {
            corpus.counts[g as usize] += 1;
        }
        seen.insert(text, corpus.rows);
        corpus.passages.push(Passage {
            row: corpus.rows,
            grams,
            parity: [0; 8],
        });
    }
    if corpus.passages.is_empty() {
        return Err("Supply text with at least 16 distinct four-grams.");
    }
    Ok((corpus, threshold))
}

fn score(a: &[u32], b: &[u32], t: usize) -> Option<usize> {
    let (mut i, mut j, mut common) = (0, 0, 0);
    let need = ((a.len() + b.len()) * t).div_ceil(100 + t);
    while i < a.len() && j < b.len() {
        if common + (a.len() - i).min(b.len() - j) < need {
            return None;
        }
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                common += 1;
                i += 1;
                j += 1;
            }
        }
    }
    (common >= need).then(|| common * 10000 / (a.len() + b.len() - common))
}

fn compare(mut c: Corpus, t: usize, mut visits: usize, mut work: usize) -> Checked<Value> {
    // All sets share one order. Rare grams come first, ties use first appearance.
    let mut order: Vec<_> = (0..c.counts.len()).collect();
    order.sort_unstable_by_key(|&i| (c.counts[i], i));
    for (rank, i) in order.into_iter().enumerate() {
        c.counts[i] = rank as u32;
    }
    for p in &mut c.passages {
        for g in &mut p.grams {
            *g = c.counts[*g as usize];
            p.parity[(*g as usize / 64) % 8] ^= 1 << (*g % 64);
        }
        p.grams.sort_unstable();
    }
    c.passages.sort_unstable_by_key(|p| (p.grams.len(), p.row));
    let mut index = vec![Vec::<u32>::new(); c.counts.len()];
    let mut marked = vec![usize::MAX; c.passages.len()];
    let mut matches = 0;
    let mut best = Vec::new();
    for (i, p) in c.passages.iter().enumerate() {
        // A qualifying pair needs at least ceil(t * size / 100) shared grams
        // in each set. The first shared gram must lie in both prefixes.
        let min = (t * p.grams.len()).div_ceil(100);
        for (pos, &g) in p.grams[..=p.grams.len() - min].iter().enumerate() {
            let posting = &mut index[g as usize];
            for &id in posting.iter().rev() {
                visits = visits
                    .checked_sub(1)
                    .ok_or("Posting limit exceeded. Reduce the corpus or raise the threshold.")?;
                let j = id as usize;
                let q = &c.passages[j];
                if q.grams.len() < min {
                    break;
                }
                if marked[j] == i {
                    continue;
                }
                marked[j] = i;
                // Each differing bit needs at least one unshared gram. Collisions
                // can only lower this bound on the symmetric difference.
                let distance = p
                    .parity
                    .iter()
                    .zip(&q.parity)
                    .map(|(a, b)| (a ^ b).count_ones() as usize)
                    .sum::<usize>();
                if distance * (100 + t) > (p.grams.len() + q.grams.len()) * (100 - t) {
                    continue;
                }
                work = work
                    .checked_sub(p.grams.len() + q.grams.len())
                    .ok_or("Scoring limit exceeded. Reduce the corpus or raise the threshold.")?;
                if let Some(bp) = score(&p.grams, &q.grams, t) {
                    matches += 1u64;
                    best.push((Reverse(bp), p.row.min(q.row), p.row.max(q.row)));
                    best.sort_unstable();
                    best.truncate(10);
                }
            }
            // Future sets are at least this long, so they need a larger overlap.
            if pos <= p.grams.len() - (2 * t * p.grams.len()).div_ceil(100 + t) {
                posting.push(i as u32);
            }
        }
    }
    let hits: Vec<_> = best
        .into_iter()
        .map(|(Reverse(bp), a, b)| json!({"rows":[a,b],"score_bp":bp}))
        .collect();
    Ok(
        json!({"rows":c.rows,"distinct":c.passages.len(),"skipped":c.skipped,"threshold":t,
       "partial":c.skipped>0||c.upstream>0,"partial_rows":c.upstream,
       "duplicate_rows":c.rows-c.skipped-c.passages.len(),"duplicate_examples":c.repeats,
       "matches":matches,"omitted":matches-hits.len() as u64,"hits":hits}),
    )
}

const CAPS: [usize; 3] = [48 << 20, 1_500_000, 32_000_000];

#[cfg(unix)]
fn blocking(stdin: &io::Stdin) -> bool {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    // F_GETFL takes no third argument. O_NONBLOCK differs by Unix ABI.
    let nonblock = if cfg!(any(target_os = "linux", target_os = "android")) {
        if cfg!(any(
            target_arch = "mips",
            target_arch = "mips64",
            target_arch = "mips32r6",
            target_arch = "mips64r6"
        )) {
            128
        } else if cfg!(any(target_arch = "sparc", target_arch = "sparc64")) {
            0x4000
        } else {
            2048
        }
    } else if cfg!(any(target_os = "solaris", target_os = "illumos")) {
        128
    } else {
        4
    };
    // SAFETY: stdin owns the descriptor for the entire query.
    let flags = unsafe { fcntl(stdin.as_raw_fd(), 3) };
    flags >= 0 && flags & nonblock == 0
}

#[cfg(windows)]
fn blocking(stdin: &io::Stdin) -> bool {
    use std::{
        os::windows::io::{AsRawHandle, RawHandle},
        ptr::null_mut,
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(handle: RawHandle) -> u32;
        fn GetNamedPipeHandleStateW(
            handle: RawHandle,
            state: *mut u32,
            instances: *mut u32,
            max: *mut u32,
            timeout: *mut u32,
            user: *mut u16,
            size: u32,
        ) -> i32;
    }
    let h = stdin.as_raw_handle();
    let mut state = 0;
    // SAFETY: stdin remains open, state is writable and optional outputs are null.
    unsafe {
        match GetFileType(h) {
            1 => true, // disk
            3 => {
                GetNamedPipeHandleStateW(
                    h,
                    &mut state,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                ) != 0
                    && state & 1 == 0
            } // PIPE_NOWAIT
            _ => false,
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn blocking(_: &io::Stdin) -> bool {
    false
}

fn emit(mut out: impl Write, value: impl std::fmt::Display) -> i32 {
    if writeln!(out, "{value}").and_then(|_| out.flush()).is_ok() {
        0
    } else {
        2
    }
}

pub(super) fn run(args: &[std::ffi::OsString]) -> i32 {
    run_json(args, HELP, |mut input| {
        read(&mut input, CAPS).and_then(|(c, t)| compare(c, t, 50_000_000, 1_000_000_000))
    })
}

pub(super) fn run_json(
    args: &[std::ffi::OsString],
    help: &str,
    search: impl FnOnce(io::StdinLock<'static>) -> Checked<Value>,
) -> i32 {
    if args.len() == 1 && args[0] == "--help" {
        return emit(io::stdout().lock(), help);
    }
    let stdin = io::stdin();
    let result = if !args.is_empty() || stdin.is_terminal() || !blocking(&stdin) {
        Err("Use a blocking input stream and no additional arguments.")
    } else {
        search(stdin.lock())
    };
    match result {
        Ok(report) => emit(io::stdout().lock(), report),
        Err(error) => {
            emit(io::stdout().lock(), json!({"error":error}));
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_work_limits_fail_independently() {
        let input = b"{\"text\":\"/v\"}\n{\"v\":\"abcdefghijklmnopqrstu\"}\n{\"v\":\"abcdefghijklmnopqrs\"}";
        let scan = |visits, work| compare(read(&mut &input[..], CAPS).unwrap().0, 80, visits, work);
        assert!(scan(1, usize::MAX).unwrap_err().starts_with("Posting"));
        assert!(scan(usize::MAX, 33).unwrap_err().starts_with("Scoring"));
        assert_eq!(scan(2, 34).unwrap()["matches"], 1);
    }

    #[test]
    fn similar_storage_limits_include_skips_and_repeats() {
        let input = b"{\"text\":\"/v\"}\n{\"v\":\"abcdefghijklmnopqrs\"}\n{\"v\":\"abcdefghijklmnopqrs\"}\n{\"v\":\"a\"}";
        assert!(read(&mut &input[..], [39, 16, 16]).is_ok());
        for caps in [[38, 16, 16], [39, 15, 16], [39, 16, 15]] {
            assert!(matches!(read(&mut &input[..], caps), Err(LIMIT)));
        }
        assert_eq!(emit(&mut [0u8; 1][..], "report"), 2);
    }
}
