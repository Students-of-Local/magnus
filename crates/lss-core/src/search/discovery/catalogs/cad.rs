//! Search pinned library paths. A file listing makes no claim about model contents.
use super::{CAD, SearchHit, Value, hit, json, repository};
use std::collections::BTreeMap;
use url::Url;

const FORMATS: [&str; 4] = ["step", "stp", "fcstd", "stl"];

// Keep runs of digits intact. NEMA17, NEMA-17 and NEMA_17 agree, but M30 is not M3.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for mut part in s.split(|c: char| !c.is_alphanumeric()) {
        while !part.is_empty() {
            let numeric = part.as_bytes()[0].is_ascii_digit();
            let end = part
                .find(|c: char| c.is_ascii_digit() != numeric)
                .unwrap_or(part.len());
            out.push(&part[..end]);
            part = &part[end..];
        }
    }
    out
}

pub(super) fn parts(
    repo: &str,
    commit: &str,
    data: &Value,
    q: &str,
    filter: Option<&str>,
    limit: usize,
) -> Option<Vec<SearchHit>> {
    let query = q.to_lowercase();
    let groups: Vec<_> = query
        .split_whitespace()
        .map(tokens)
        .filter(|v| !v.is_empty())
        .collect();
    let exact = tokens(&query);
    let matches = |terms: &[&str]| {
        groups
            .iter()
            .all(|group| terms.windows(group.len()).any(|w| w == group))
    };
    let mut variants = BTreeMap::new();
    for (path, blob, row) in repository::blobs(data)? {
        let Some((stem, ext)) = path.rsplit_once('.') else {
            continue;
        };
        let Some(rank) = FORMATS.iter().position(|s| ext.eq_ignore_ascii_case(s)) else {
            continue;
        };
        let size = row["size"].as_u64()?;
        let min_size = if FORMATS[rank] == "stl" { 85 } else { 1 };
        if size < min_size || filter.is_some_and(|f| f != FORMATS[rank]) {
            continue;
        }
        if size > (1u64 << 53) - 1
            || stem.ends_with('/')
            || stem.is_empty()
            || path.len() > 400
            || path.trim() != path
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || super::super::clean(path, 400) != path
        {
            return None;
        }
        let choice = (rank, path, blob, size);
        let entry = variants.entry(stem).or_insert(choice);
        *entry = choice.min(*entry);
    }
    let mut ranked = Vec::new();
    for (stem, choice) in variants {
        let lower = stem.to_lowercase();
        let name = lower.rsplit('/').next()?;
        let terms = tokens(name);
        let in_name = matches(&terms);
        if in_name || matches(&tokens(&lower)) {
            ranked.push((!in_name, terms != exact, name.len(), choice));
        }
    }
    ranked.sort_unstable();
    let mut hits = Vec::new();
    for (_, _, _, (rank, path, blob, size)) in ranked.into_iter().take(limit) {
        let mut url = Url::parse(&format!("https://github.com/{repo}/blob/{commit}")).ok()?;
        url.path_segments_mut().ok()?.extend(path.split('/'));
        let mut h = hit(
            CAD,
            "cad_file",
            path,
            url.into(),
            "FreeCAD library listing. Contents and geometry unverified. Check author and terms before use. https://github.com/FreeCAD/FreeCAD-library#license",
        )?;
        h.meta.insert("blob_sha".into(), json!(blob));
        h.meta.insert("bytes".into(), json!(size));
        h.meta.insert("format".into(), json!(FORMATS[rank]));
        hits.push(h);
    }
    Some(hits)
}

#[cfg(test)]
mod tests {
    use super::super::{body_limit, search, search_filtered, tests::body};
    use super::*;

    fn blob(path: &str, size: u64) -> Value {
        json!({"path":path,"type":"blob","mode":"100755","sha":"a".repeat(40),"size":size})
    }

    #[test]
    fn combine_formats_without_blurring_sizes() {
        let mut link = blob("M3.stl", 98);
        link["mode"] = json!("120000");
        let tree = json!({"truncated":false,"tree":[link,blob("M30.step",90),
            blob("M3x12.step",90), blob("M3x12.fcstd",99), blob("M3x12.STL",85),
            blob("NEMA_17.fcstd",90),blob("NEMA17.STL",84),blob("NEMA17.step",0),
            blob("NEMA17.step.bak",900), blob("NEMA117.stp",200)]});
        let find = |q, f| parts("a/b", "commit", &tree, q, f, 1).unwrap();
        assert_eq!(find("M3", None)[0].title, "M3x12.step");
        assert_eq!(find("M3", Some("stl"))[0].title, "M3x12.STL");
        assert_eq!(find("nema17", None)[0].title, "NEMA_17.fcstd");
        assert_eq!(find("nema 17", None)[0].title, "NEMA_17.fcstd");
        assert!(find("M3x1", None).is_empty());
        assert!(find("NEMA17", Some("stl")).is_empty());
        assert_eq!(
            parts("a/b", "commit", &tree, "M3", None, 10).unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn pinned_metadata_only() {
        let api = "https://api.github.com/repos/FreeCAD/FreeCAD-library";
        let head = json!([{"sha":"b".repeat(40),"commit":{"tree":{"sha":"c".repeat(40)}}}]);
        let file = blob("Parts/軸 #608ZZ?.STEP", 902);
        let tree = json!({"sha":"c".repeat(40),"truncated":false,"tree":[
            {"path":"Parts","mode":"040000","type":"tree","sha":"d".repeat(40)},file]});
        let read = async |tree: Value, padding: usize| {
            search_filtered(CAD, "608ZZ", 1, Some("step"), |url| {
                let text = if url == format!("{api}/commits?per_page=1") {
                    head.to_string()
                } else {
                    assert_eq!(
                        url,
                        format!("{api}/git/trees/{}?recursive=1", "c".repeat(40))
                    );
                    tree.to_string() + &" ".repeat(padding)
                };
                async move { body(url, text) }
            })
            .await
        };
        assert_eq!(
            body_limit("builtin:tests", "/git/trees/x", usize::MAX),
            2_000_000
        );
        assert_eq!(body_limit(CAD, "/commits", usize::MAX), 2_000_000);
        assert_eq!(body_limit(CAD, "/git/trees/x", 567), 567);
        let padding = 4 * 1024 * 1024 - tree.to_string().len();
        let hits = read(tree.clone(), padding).await.unwrap();
        assert_eq!(
            hits[0].url,
            format!(
                "https://github.com/FreeCAD/FreeCAD-library/blob/{}/Parts/%E8%BB%B8%20%23608ZZ%3F.STEP",
                "b".repeat(40)
            )
        );
        assert_eq!(hits[0].meta["bytes"], 902);
        assert!(read(tree.clone(), padding + 1).await.is_err());
        for field in ["sha", "truncated", "size", "path", "duplicate", "parent"] {
            let mut bad = tree.clone();
            match field {
                "sha" => bad["sha"] = json!("f".repeat(40)),
                "truncated" => bad["truncated"] = json!(true),
                "size" => bad["tree"][1]["size"] = json!(-1),
                "path" => bad["tree"][1]["path"] = json!("../608ZZ.step"),
                "parent" => bad["tree"][0]["mode"] = json!("120000"),
                _ => bad["tree"].as_array_mut().unwrap().push(file.clone()),
            }
            assert!(read(bad, 0).await.is_err(), "{field}");
        }
        assert!(
            search(CAD, "#?", 1, |_| async { panic!("network") })
                .await
                .is_err()
        );
        assert!(
            search(CAD, "gear", 1, |_| async {
                body("https://other.example".into(), head.to_string())
            })
            .await
            .is_err()
        );
        assert!(
            search(CAD, "gear", 1, |_| async {
                Err(super::super::LssError::Upstream {
                    provider: CAD.into(),
                    message: "timeout".into(),
                })
            })
            .await
            .is_err()
        );
    }
}
