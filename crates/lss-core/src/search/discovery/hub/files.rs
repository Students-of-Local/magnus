//! Look up a public repository once. File filters never go into the Hub request.
use super::{SearchHit, Url, Value, hit, json, repo_name};
use serde::Deserialize;
use std::collections::HashSet;

const MAX_FILES: usize = 10_000;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

fn digest(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

struct FileQuery<'a> {
    kind: &'static str,
    repo: &'a str,
    revision: Option<&'a str>,
    filter: &'a str,
}

impl<'a> FileQuery<'a> {
    fn parse(q: &'a str) -> Option<Self> {
        let (input, filter) = match q.split_once('|') {
            None => (q, ""),
            Some((input, filter)) => {
                let filter = filter.trim();
                if filter.is_empty()
                    || filter.len() > 180
                    || filter.split_whitespace().count() > 12
                    || !filter
                        .chars()
                        .all(|c| c.is_alphanumeric() || "-_./ +()".contains(c))
                {
                    return None;
                }
                (input.trim_end(), filter)
            }
        };
        let (kind, id) = input.split_once(' ')?;
        let kind = match kind {
            "model" => "models",
            "dataset" => "datasets",
            "space" => "spaces",
            _ => return None,
        };
        let (repo, revision) = match id.split_once('@') {
            None => (id, None),
            Some((repo, sha)) if digest(sha, 40) => (repo, Some(sha)),
            _ => return None,
        };
        (repo.contains('/') && repo_name(repo)).then_some(Self {
            kind,
            repo,
            revision,
            filter,
        })
    }
}

pub(super) fn request(q: &str) -> Option<String> {
    let plan = FileQuery::parse(q)?;
    let mut url = format!("https://huggingface.co/api/{}/{}", plan.kind, plan.repo);
    if let Some(sha) = plan.revision {
        url.push_str(&format!("/revision/{sha}"));
    }
    Some(format!("{url}?blobs=true"))
}

fn licenses(value: &Value) -> Option<Vec<&str>> {
    let values = match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) if a.len() <= 16 => a.iter().map(Value::as_str).collect::<Option<_>>()?,
        Value::Null => vec![],
        _ => return None,
    };
    values.iter().all(|s| valid_license(s)).then_some(values)
}

fn valid_license(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b))
}

fn safe_path(name: &str) -> bool {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
        '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    name.len() <= 384
        && !name.contains(['\\', '%', '?', '#', ':'])
        && !name.chars().any(hidden)
        && name
            .split('/')
            .all(|s| s.trim() == s && !matches!(s, "" | "." | ".."))
}

// Limit relaxed matches to adjacent whole words within a dotted name component.
// Never turn a path, extension, decimal or punctuation-only filter into a wildcard.
fn split_words(s: &str) -> impl Iterator<Item = &str> + Clone {
    s.split(['-', '_', ' ']).filter(|word| !word.is_empty())
}

fn variant(name: &str, parts: &[&str]) -> bool {
    if parts.len() < 2 {
        return false;
    }
    name.split(['/', '.']).any(|segment| {
        let mut words = split_words(segment);
        while let Some(word) = words.next() {
            if word == parts[0]
                && words
                    .clone()
                    .take(parts.len() - 1)
                    .eq(parts[1..].iter().copied())
            {
                return true;
            }
        }
        false
    })
}

// Flattening the remaining keys forces objects and rules out positional arrays.
// Deserialize identity, access and file fields directly so duplicate keys are errors.
#[derive(Deserialize)]
struct Listing {
    #[serde(flatten)]
    _other: serde::de::IgnoredAny,
    id: String,
    sha: String,
    private: bool,
    gated: bool,
    disabled: bool,
    error: Option<Value>,
    #[serde(rename = "cardData")]
    card: Option<Card>,
    siblings: Vec<File>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct Card {
    #[serde(flatten)]
    _other: serde::de::IgnoredAny,
    #[serde(default)]
    license: Value,
}

#[derive(Deserialize)]
struct File {
    #[serde(flatten)]
    _other: serde::de::IgnoredAny,
    rfilename: String,
    size: u64,
    #[serde(default, deserialize_with = "present_lfs")]
    lfs: Option<Lfs>,
}

#[derive(Deserialize)]
struct Lfs {
    #[serde(flatten)]
    _other: serde::de::IgnoredAny,
    sha256: String,
    size: u64,
}

fn present_lfs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Lfs>, D::Error> {
    Lfs::deserialize(d).map(Some)
}

fn contains_term(name: &str, term: &str) -> bool {
    let bytes = name.as_bytes();
    name.match_indices(term).any(|(i, _)| {
        !(term.as_bytes()[0].is_ascii_digit() && i > 0 && bytes[i - 1].is_ascii_digit()
            || term.as_bytes()[term.len() - 1].is_ascii_digit()
                && bytes.get(i + term.len()).is_some_and(u8::is_ascii_digit))
    })
}

pub(in crate::search::discovery) fn decode(
    source: &str,
    q: &str,
    raw: &[u8],
) -> Option<Vec<SearchHit>> {
    let plan = FileQuery::parse(q)?;
    let data: Listing = serde_json::from_slice(raw).ok()?;
    let sha = data.sha.as_str();
    if data.siblings.len() > MAX_FILES
        || data.id != plan.repo
        || data.error.is_some()
        || data.private
        || data.gated
        || data.disabled
        || !digest(sha, 40)
        || plan.revision.is_some_and(|pin| pin != sha)
    {
        return None;
    }
    let mut licenses = licenses(data.card.as_ref().map_or(&Value::Null, |c| &c.license))?;
    for tag in data
        .tags
        .iter()
        .filter_map(|tag| tag.strip_prefix("license:"))
    {
        if !licenses.contains(&tag) {
            if licenses.len() >= 16 || !valid_license(tag) {
                return None;
            }
            licenses.push(tag);
        }
    }
    let folded = plan.filter.to_lowercase();
    let terms: Vec<_> = folded
        .split_whitespace()
        .map(|term| {
            let parts = if term.starts_with(['-', '_'])
                || term.ends_with(['-', '_'])
                || !term
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            {
                vec![]
            } else {
                split_words(term).collect()
            };
            (term, parts)
        })
        .collect();
    let mut checked = HashSet::new();
    let mut hits = Vec::new();
    for file in &data.siblings {
        let name = file.rfilename.as_str();
        let size = file.size;
        if !checked.insert(name) || size > MAX_SAFE_INTEGER || !safe_path(name) {
            return None;
        }
        let lfs = if let Some(blob) = &file.lfs {
            let hex = blob.sha256.as_str();
            if !digest(hex, 64) || blob.size != size {
                return None;
            }
            Some(hex)
        } else {
            None
        };
        let lower = name.to_lowercase();
        let rank = if name == plan.filter {
            0
        } else if name.rsplit('/').next() == Some(plan.filter) {
            1
        } else if lower == folded {
            2
        } else if lower.rsplit('/').next() == Some(folded.as_str()) {
            3
        } else if terms.iter().all(|(term, _)| contains_term(&lower, term)) {
            4
        } else if terms
            .iter()
            .all(|(term, parts)| contains_term(&lower, term) || variant(&lower, parts))
        {
            5
        } else {
            continue;
        };
        hits.push((rank, name, size, lfs));
    }
    hits.sort_by_key(|row| row.0);
    let prefix = if plan.kind == "models" {
        String::new()
    } else {
        format!("{}/", plan.kind)
    };
    let repo = plan.repo;
    let base = Url::parse(&format!("https://huggingface.co/{prefix}{repo}/blob/{sha}")).ok()?;
    hits.into_iter()
        .take(50)
        .map(|(_, name, size, lfs)| {
            let mut url = base.clone();
            url.path_segments_mut().ok()?.extend(name.split('/'));
            let mut h = hit(
                source,
                "hub_file",
                name,
                url.into(),
                &format!(
                    "{repo} at {sha}. {size} bytes. Check the repository and file terms before use."
                ),
            )?;
            h.meta = [
                ("repo".into(), json!(repo)),
                ("revision".into(), json!(sha)),
                ("path".into(), json!(name)),
                ("bytes".into(), json!(size)),
                ("repository_licenses".into(), json!(licenses)),
            ]
            .into();
            if let Some(hash) = lfs {
                h.meta.insert("reported_sha256".into(), json!(hash));
            }
            Some(h)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FetchedBody;
    const Q: &str = "dataset org/public | test sample";
    const SHA: &str = "0123456789012345678901234567890123456789";
    fn parse(source: &str, q: &str, data: &Value) -> Option<Vec<SearchHit>> {
        decode(source, q, &serde_json::to_vec(data).ok()?)
    }

    fn sample() -> Value {
        json!({"id":"org/public","sha":SHA,"private":false,"gated":false,"disabled":false,"cardData":{"license":["mit"]},
            "siblings":[{"rfilename":"train.parquet","size":80},
                        {"rfilename":"dir/test sample.parquet","size":93,"lfs":{"size":93,"sha256":"e".repeat(64)}}]})
    }
    #[test]
    fn prefer_original_spelling_and_complete_numbers() {
        let mut d = sample();
        d["siblings"] = json!([
          {"rfilename":"MODEL.bin","size":1},{"rfilename":"model.bin","size":2},
          {"rfilename":"a/Weights.bin","size":3},{"rfilename":"b/weights.bin","size":4},
          {"rfilename":"mnist/train_00000-of-00001.parquet","size":5}]);
        for (q, n) in [
            ("model.bin", 2),
            ("MODEL.bin", 1),
            ("weights.bin", 4),
            ("Weights.bin", 3),
        ] {
            let rows = parse("s", &format!("dataset org/public | {q}"), &d).unwrap();
            assert_eq!(rows[0].meta["bytes"], n);
        }
        for q in ["train_0000 parquet", "0000 parquet", "0000-of"] {
            assert!(
                parse("s", &format!("dataset org/public | {q}"), &d)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn require_named_objects_and_preserve_license_tags() {
        let mut d = sample();
        d["cardData"] = Value::Null;
        d["tags"] = json!(["image", "license:mit"]);
        assert_eq!(
            parse("s", Q, &d).unwrap()[0].meta["repository_licenses"],
            json!(["mit"])
        );
        for (pointer, value) in [
            ("/id", json!("org/other")),
            ("/siblings/0", json!(["train.parquet", 80])),
            ("/siblings/1/lfs", json!(["e".repeat(64), 93])),
            ("/cardData", json!(["mit"])),
            ("/siblings/1/rfilename", json!("train\\u{fe0f}.parquet")),
        ] {
            let mut bad = d.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(parse("s", Q, &bad).is_none(), "{pointer}");
        }
    }

    #[test]
    fn raw_metadata_conflicts_fail_closed() {
        for (field, extra) in [
            ("private", "true"),
            ("size", "12"),
            ("sha256", "null"),
            ("license", "null"),
        ] {
            let key = format!(r#""{field}":"#);
            let body = sample()
                .to_string()
                .replacen(&key, &format!("{key}{extra},{key}"), 1);
            assert!(
                crate::search::discovery::parse(
                    super::super::FILES,
                    Q,
                    chrono::Utc::now(),
                    body.as_bytes()
                )
                .is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn separator_variants_preserve_identity_and_boundaries() {
        let mut data = sample();
        data["siblings"] = json!([
            {"rfilename":"pretraining-train_000001.txt","size":1},
            {"rfilename":"mnist/train-00000-of-00001.parquet","size":2},
            {"rfilename":"train__00000 data.csv","size":3},
            {"rfilename":"a/train_00000","size":4},
            {"rfilename":"train_00000","size":5},
        ]);
        let run = |q: &str| parse("s", &format!("dataset org/public | {q}"), &data).unwrap();
        let found = run("train_00000");
        assert_eq!(found[0].meta["bytes"], 5);
        assert_eq!(found[1].meta["bytes"], 4);
        let one = run("train_00000 parquet");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].meta["path"], "mnist/train-00000-of-00001.parquet");
        assert!(one[0].url.ends_with("/mnist/train-00000-of-00001.parquet"));
        assert_eq!(run("TRAIN-00000 csv")[0].meta["bytes"], 3);
        assert!(run("train_0000 parquet").is_empty());
        assert!(run("train.00000").is_empty());
        assert!(run("train/00000").is_empty());
        assert!(run("___").is_empty());
    }

    #[test]
    fn exact_paths_and_revisions() {
        let url = "https://huggingface.co/api/datasets/org/public?blobs=true";
        for q in [Q, "dataset org/public | distinct", "dataset org/public"] {
            assert_eq!(request(q).as_deref(), Some(url));
        }
        for bad in [
            "dataset org/public@",
            "dataset org/public@main",
            "dataset org/public | ",
            "space either",
            "model ../secrets",
            "space some/thing/else",
            "model org/name?token=a",
            "model https://example.org/id",
            "model org%2fother/name",
            "model org/a | x | y",
        ] {
            assert!(request(bad).is_none());
        }
        let q = format!("dataset org/public@{SHA} | sample");
        assert_eq!(
            request(&q).unwrap(),
            format!("https://huggingface.co/api/datasets/org/public/revision/{SHA}?blobs=true")
        );
        let h = parse(super::super::FILES, &q, &sample()).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(
            h[0].url,
            format!(
                "https://huggingface.co/datasets/org/public/blob/{SHA}/dir/test%20sample.parquet"
            )
        );
        assert_eq!(h[0].meta["reported_sha256"], "e".repeat(64));
        let different = q.replace(SHA, &"a".repeat(40));
        assert!(parse("s", &different, &sample()).is_none());
        assert!(
            parse("s", "model org/public | none", &sample())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn ambiguous_metadata_fails_even_past_the_hit_limit() {
        for key in ["private", "gated", "disabled", "id", "sha"] {
            let mut d = sample();
            d[key] = json!(true);
            assert!(parse("s", Q, &d).is_none());
        }
        for bad in [
            "model\u{ad}.bin",
            "../link",
            "/abs",
            "dir//file",
            "dir/./file",
            "a%2Fb",
            "a\\b",
            "t\u{202e}xt",
            "train.parquet",
        ] {
            let mut d = sample();
            d["siblings"][1]["rfilename"] = json!(bad);
            assert!(parse("s", Q, &d).is_none());
        }
        let mut d = sample();
        d["siblings"][1]["lfs"]["sha256"] = json!("h".repeat(64));
        assert!(parse("s", Q, &d).is_none());
        let mut d = sample();
        d["siblings"][0]["size"] = json!(MAX_SAFE_INTEGER + 1);
        assert!(parse("s", Q, &d).is_none());
        let mut d = sample();
        d["siblings"][1]["lfs"]["size"] = json!(3);
        assert!(parse("s", Q, &d).is_none());
        let mut d = sample();
        d["siblings"] = Value::Array(
            (0..MAX_FILES)
                .map(|i| json!({"rfilename":format!("{i}/file.bin"),"size":1}))
                .collect(),
        );
        let q = "model org/public | 9999/file.bin";
        d["siblings"][0]["rfilename"] = json!("x/9999/file.bin");
        assert_eq!(parse("s", q, &d).unwrap()[0].title, "9999/file.bin");
        d["siblings"]
            .as_array_mut()
            .unwrap()
            .push(json!({"rfilename":"end","size":3}));
        assert!(parse("s", q, &d).is_none());
    }

    #[tokio::test]
    async fn file_discovery_stops_at_the_first_response() {
        use super::super::super::{plan, search};
        let source = super::super::FILES;
        assert!(plan(&[source.into(), "web".into()], Q).is_err());
        for (status, size) in [(200, 2_000_000), (200, 2_000_001), (302, 2_000_000)] {
            let mut requests = 0;
            let response = search(source, Q, 1, async |url| {
                requests += 1;
                assert_eq!(url, request(Q).unwrap());
                let mut bytes = sample().to_string().into_bytes();
                bytes.resize(size, b' ');
                Ok(FetchedBody {
                    final_url: url,
                    status,
                    content_type: "application/json".into(),
                    bytes,
                })
            })
            .await;
            assert_eq!(requests, 1);
            assert_eq!(response.is_ok(), status == 200 && size == 2_000_000);
        }
    }
}
