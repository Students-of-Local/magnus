use super::{SearchHit, Url, hit, json};
use serde::Deserialize;
use std::collections::HashSet;

pub(super) fn safe_path(name: &str) -> bool {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
        '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    name.len() <= 384
        && !name.contains(['\\', '%', '?', '#', ':'])
        && !name.chars().any(hidden)
        && name
            .split('/')
            .all(|s| s.trim() == s && !matches!(s, "" | "." | ".."))
}

#[derive(Clone, Copy)]
pub(super) struct Kind(&'static [&'static str]);

impl Kind {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(Self(match s {
            "image" => &[
                "jpg", "jpeg", "png", "gif", "webp", "tif", "tiff", "svg", "avif", "heic", "dng",
                "cr2", "nef", "arw", "exr",
            ],
            "audio" => &[
                "wav", "flac", "ogg", "opus", "mp3", "m4a", "aif", "aiff", "aac",
            ],
            "video" => &[
                "mov", "mp4", "m4v", "webm", "mkv", "ogv", "mpeg", "mpg", "avi", "mxf",
            ],
            "3d" => &[
                "obj", "stl", "3mf", "glb", "gltf", "ply", "fbx", "blend", "step", "stp", "usdz",
                "usd", "usda", "usdc", "dae",
            ],
            "project" => &[
                "psd", "xcf", "kra", "ora", "blend", "aep", "prproj", "drp", "kdenlive", "fcpxml",
                "aup3", "als", "rpp", "flp",
            ],
            _ => return None,
        }))
    }

    pub(super) fn matches(self, name: &str) -> bool {
        visible(name)
            && name
                .rsplit('/')
                .next()
                .and_then(|s| s.rsplit_once('.'))
                .is_some_and(|(_, ext)| self.0.iter().any(|v| v.eq_ignore_ascii_case(ext)))
    }
}

fn visible(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.ends_with("_thumb.jpg")
        && !lower
            .split('/')
            .any(|p| p.starts_with('.') || p.ends_with(".thumbs") || p.starts_with("__ia_thumb."))
}

// Flattened fields require object form, including on nested records.
#[derive(Deserialize)]
struct Access {
    #[serde(default, deserialize_with = "flag")]
    is_dark: bool,
    #[serde(default, deserialize_with = "flag")]
    private: bool,
    #[serde(default, rename = "access-restricted-item", deserialize_with = "flag")]
    restricted: bool,
}

impl Access {
    fn blocked(&self) -> bool {
        self.is_dark || self.private || self.restricted
    }
}

#[derive(Deserialize)]
struct Listing {
    metadata: Item,
    files: Vec<File>,
    files_count: usize,
    #[serde(flatten)]
    access: Access,
    #[serde(default, deserialize_with = "identifier")]
    identifier: Option<String>,
    error: Option<serde_json::Value>,
}

fn identifier<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(!matches!(
        serde_json::Value::deserialize(d)?,
        serde_json::Value::Bool(false)
    ))
}

#[derive(Deserialize)]
struct Item {
    identifier: String,
    #[serde(flatten)]
    access: Access,
}

#[derive(Deserialize)]
struct File {
    name: String,
    #[serde(flatten)]
    access: Access,
    format: Option<String>,
    source: Option<String>,
    original: Option<String>,
}

pub(super) fn listing(id: &str, kind: Kind, raw: &[u8]) -> Option<Vec<SearchHit>> {
    let item: Listing = serde_json::from_slice(raw).ok()?;
    if item.metadata.identifier != id
        || item.files_count != item.files.len()
        || item.files.len() > 10_000
        || item.identifier.as_deref().is_some_and(|v| v != id)
        || item.access.blocked()
        || item.metadata.access.blocked()
        || item.error.is_some()
    {
        return None;
    }
    let mut names = HashSet::new();
    let mut originals = HashSet::new();
    let mut rows = vec![];
    for file in &item.files {
        let name = file.name.as_str();
        if !safe_path(name)
            || file.original.as_deref().is_some_and(|p| !safe_path(p))
            || !names.insert(name)
        {
            return None;
        }
        if file.access.blocked()
            || !visible(name)
            || file
                .format
                .as_deref()
                .is_some_and(|f| f.to_ascii_lowercase().contains("thumbnail"))
        {
            continue;
        }
        let rank = match file.source.as_deref() {
            Some("original") if file.original.is_none() => {
                if ["image", "video", "audio", "project", "3d"]
                    .iter()
                    .any(|k| Kind::parse(k).is_some_and(|v| v.matches(name)))
                {
                    originals.insert(name);
                }
                0
            }
            Some("derivative") => 1,
            _ => 2,
        };
        if kind.matches(name) {
            rows.push((rank, file));
        }
    }
    let base = Url::parse(&format!("https://archive.org/download/{id}")).ok()?;
    let link = |name: &str| -> Option<String> {
        let mut url = base.clone();
        url.path_segments_mut().ok()?.extend(name.split('/'));
        Some(url.into())
    };
    rows.sort_by_key(|row| row.0);
    rows.into_iter().take(50).map(|(rank,file)|{
        let role=["original","derivative","unknown"][rank];
        let mut h=hit(super::rights::SOURCE,"media_file",&file.name,link(&file.name)?,
            &format!("Archive file source: {role}. Item metadata cannot establish authorship or file rights."))?;
        h.meta.insert("reported_source".into(),json!(role));
        h.meta.insert("item_url".into(),json!(format!("https://archive.org/details/{id}")));
        if rank==1 && let Some(parent)=file.original.as_deref().filter(|p|originals.contains(p)){
            h.meta.insert("reported_original_url".into(),json!(link(parent)?));
        }
        Some(h)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::super::rights::{decode, request};
    use super::*;
    use serde_json::Value;
    const Q: &str = "files demo video";
    fn data(files: Vec<Value>) -> Value {
        json!({"metadata":{"identifier":"demo"},"files_count":files.len(),"files":files})
    }
    fn parse(v: &Value) -> Option<Vec<SearchHit>> {
        decode(Q, &serde_json::to_vec(v).unwrap())
    }
    #[test]
    fn files_are_local_filters() {
        for bad in [
            "files ../example audio",
            "files demo unknown",
            "files demo video extra",
            "files demo",
            "files demo?x image",
        ] {
            assert!(request(bad).is_none());
        }
        for (kind, path) in [
            ("image", "a.TIFF"),
            ("video", "a.MP4"),
            ("audio", "a.Flac"),
            ("3d", "sub/abc.3MF"),
            ("project", "edit.prproj"),
        ] {
            assert_eq!(
                request(&format!("files demo {kind}")).unwrap(),
                "https://archive.org/metadata/demo"
            );
            let k = Kind::parse(kind).unwrap();
            assert!(k.matches(path));
            for bad in [
                ".mp4",
                "__ia_thumb.jpg",
                "art_full_thumb.JPG",
                "a.thumbs/a.jpg",
                "folder.mp4/x",
                "hidden/.file.flac",
                "a.mp4.exe",
            ] {
                assert!(!k.matches(bad));
            }
        }
    }

    #[test]
    fn only_visible_direct_originals() {
        let mut files = vec![
            json!({"name":"source/one ü.wav","source":"original"}),
            json!({"name":"private.mov","private":"true","source":"original"}),
            json!({"name":"unknown.mov"}),
            json!({"name":"first.mp4","source":"derivative","original":"source/one ü.wav"}),
        ];
        for (i, parent) in [
            "private.mov",
            "missing.mov",
            "first.mp4",
            "unknown.mov",
            "another/missing.mov",
        ]
        .iter()
        .enumerate()
        {
            files.push(json!({"name":format!("{i}.mp4"),"source":"derivative","original":parent}));
        }
        let hits = parse(&data(files)).unwrap();
        assert_eq!(hits.len(), 7);
        assert_eq!(
            hits[0].meta["reported_original_url"],
            "https://archive.org/download/demo/source/one%20%C3%BC.wav"
        );
        assert!(
            hits[1..]
                .iter()
                .all(|h| !h.meta.contains_key("reported_original_url"))
        );
        assert_eq!(hits.last().unwrap().meta["reported_source"], "unknown");
    }

    #[test]
    fn reject_unsafe_original_paths_even_on_excluded_files() {
        for parent in ["../x", "/x", "a/%2e%2e/b", "a//b"] {
            for name in ["clip.mp4", "excluded.wav"] {
                let listing = data(vec![
                    json!({"name":"ok.mp4","source":"original"}),
                    json!({"name":name,"source":"derivative","original":parent}),
                ]);
                assert!(parse(&listing).is_none(), "{name} referencing {parent}");
            }
        }
    }

    #[test]
    fn check_whole_listing_before_limiting() {
        for n in [49, 50, 51, 9999, 10000, 10001] {
            let mut v = data(
                (0..n)
                    .map(|i| json!({"name":format!("{i}.mp4"),"source":"derivative"}))
                    .collect(),
            );
            v["files"][n - 1]["source"] = json!("original");
            let Some(hits) = parse(&v) else {
                assert_eq!(n, 10001);
                continue;
            };
            assert!(n <= 10000);
            assert_eq!(hits.len(), n.min(50));
            assert_eq!(hits[0].title, format!("{}.mp4", n - 1));
            for bad in ["0.mp4", "../unsafe"] {
                v["files"][n - 1]["name"] = json!(bad);
                assert!(parse(&v).is_none());
            }
        }
    }

    #[test]
    fn require_objects_and_check_both_identity_and_access_levels() {
        for bad in [
            json!([
                ["demo", false, false],
                [["a.mp4", false, "original", null]],
                1,
                false,
                false,
                null
            ]),
            json!({"metadata":["demo"],"files_count":0,"files":[]}),
            json!({"metadata":{"identifier":"demo"},"files_count":1,"files":[["a.mp4"]]}),
        ] {
            assert!(parse(&bad).is_none());
        }
        let mut v = data(vec![json!({"name":"a.mp4"})]);
        for (path, key, val) in [
            ("", "identifier", json!("other")),
            ("", "identifier", json!(null)),
            ("", "access-restricted-item", json!(true)),
            ("/metadata", "is_dark", json!(true)),
        ] {
            let mut changed = v.clone();
            changed.pointer_mut(path).unwrap()[key] = val;
            assert!(parse(&changed).is_none());
        }
        v["files"][0] = json!({"name":"preview.jpg","format":"Thumbnail","source":"derivative"});
        assert!(
            decode("files demo image", &serde_json::to_vec(&v).unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reject_ambiguous_or_unavailable_items() {
        let v = data(vec![]);
        assert!(parse(&v).unwrap().is_empty());
        for (path, value) in [
            ("/metadata/identifier", json!("other")),
            ("/metadata/access-restricted-item", json!("true")),
            ("/private", json!(true)),
            ("/is_dark", json!(1)),
            ("/error", json!("gone")),
            ("/files_count", json!(1)),
        ] {
            let mut changed = v.clone();
            let (prefix, key) = path.rsplit_once('/').unwrap();
            changed.pointer_mut(prefix).unwrap()[key] = value;
            assert!(parse(&changed).is_none());
        }
        assert!(decode(Q,br#"{"metadata":{"identifier":"other","identifier":"demo"},"files":[],"files_count":0}"#).is_none());
    }
}
