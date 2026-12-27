//! Search pinned library paths. A file listing makes no claim about model contents.
use super::{CAD, SearchHit, Value, hit, json, repository};
use std::collections::BTreeMap;
use url::Url;

const FORMATS: [&str; 4] = ["step", "stp", "fcstd", "stl"];

// Keep runs of digits intact. NEMA17, NEMA-17 and NEMA_17 agree, but M30 is not M3.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let digits = |i: usize| s.as_bytes().get(i).is_some_and(u8::is_ascii_digit);
    for (i, c) in s.char_indices() {
        // A decimal size is one token, including in comma-decimal catalogs.
        if matches!(c, '.' | ',') && i > start && digits(i - 1) && digits(i + 1) {
            continue;
        }
        if !c.is_alphanumeric() || digits(start) != c.is_ascii_digit() {
            if start < i {
                out.push(&s[start..i]);
            }
            start = if c.is_alphanumeric() {
                i
            } else {
                i + c.len_utf8()
            };
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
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
    let mut groups: Vec<Vec<&str>> = Vec::new();
    for group in query
        .split_whitespace()
        .map(tokens)
        .filter(|g| !g.is_empty())
    {
        // Keep a spaced size prefix next to its digits, but leave descriptive
        // terms such as "bearing 608ZZ" free to match a different path segment.
        if let Some(prev) = groups.last_mut()
            && let [prefix] = prev.as_slice()
            && (matches!(*prefix, "nema" | "din" | "iso" | "iec" | "en" | "sae")
                || (prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic()))
            && group[0].as_bytes()[0].is_ascii_digit()
        {
            prev.extend(group);
        } else {
            groups.push(group);
        }
    }
    let exact = tokens(&query);
    let coverage = |terms: &[&str]| {
        groups
            .iter()
            .filter(|group| terms.windows(group.len()).any(|w| w == group.as_slice()))
            .count()
    };
    let mut sizes = BTreeMap::new();
    let mut variants = BTreeMap::new();
    for (path, blob, row) in repository::blobs(data)? {
        let size = row["size"].as_u64()?;
        if size > (1u64 << 53) - 1 || sizes.insert(blob, size).is_some_and(|old| old != size) {
            return None;
        }
        let Some((stem, ext)) = path.rsplit_once('.') else {
            continue;
        };
        let Some(rank) = FORMATS.iter().position(|s| ext.eq_ignore_ascii_case(s)) else {
            continue;
        };
        let min_size = if FORMATS[rank] == "stl" { 85 } else { 1 };
        if stem.ends_with('/')
            || stem.is_empty()
            || path.len() > 400
            || path.trim() != path
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || super::super::clean(path, 400) != path
        {
            return None;
        }
        if size < min_size || filter.is_some_and(|f| f != FORMATS[rank]) {
            continue;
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
        let missing = groups.len() - coverage(&terms);
        // A group such as M3 must not bridge a directory separator.
        let mut path_terms = Vec::new();
        if missing != 0 {
            for part in lower.split('/') {
                path_terms.extend(tokens(part));
                path_terms.push("");
            }
        }
        if missing == 0 || coverage(&path_terms) == groups.len() {
            ranked.push((missing, terms != exact, name.len(), choice));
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
        json!({"path":path,"type":"blob","mode":"100755","sha":format!("a{size:039x}"),"size":size})
    }

    #[test]
    fn combine_formats_without_blurring_sizes() {
        let mut link = blob("M3.stl", 98);
        link["mode"] = json!("120000");
        let tree = json!({"truncated":false,"tree":[link,blob("M30.step",90),
            {"path":"M","mode":"040000","type":"tree","sha":"d".repeat(40)},
            blob("M3.5.step",92),blob("M3,2.stp",93),blob("M/3.step",67),
            blob("M3.50.step",35),
            blob("M3x12.step",90), blob("M3x12.fcstd",99), blob("M3x12.STL",85),
            blob("NEMA_17.fcstd",90),blob("NEMA17.STL",84),blob("NEMA17.step",0),
            blob("NEMA17.step.bak",900), blob("NEMA117.stp",200)]});
        let find = |q, f| parts("a/b", "commit", &tree, q, f, 1).unwrap();
        assert_eq!(find("M3.5", None)[0].title, "M3.5.step");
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

    #[test]
    fn spaced_part_numbers_do_not_borrow_dimensions() {
        let tree = json!({"truncated":false,"tree":[
            blob("M30x3.step",30),blob("M3x12.step",33),blob("NEMA23-17.step",34),
            blob("NEMA_17_motor.step",35),
            blob("M3x14.step",36)]});
        for query in ["M3", "M-3", "M 3"] {
            for limit in [1, 2] {
                let rows = parts("a/b", "commit", &tree, query, None, limit).unwrap();
                assert_eq!(rows.len(), limit);
                assert_eq!(rows[0].title, "M3x12.step");
                assert!(rows.iter().all(|h| !h.title.starts_with("M30x3")));
            }
        }
        assert_eq!(
            parts("a/b", "commit", &tree, "NEMA 17", None, 1).unwrap()[0].title,
            "NEMA_17_motor.step"
        );
    }

    #[test]
    fn prefer_part_in_filename_over_folder_only_hits() {
        let tree = json!({"truncated":false,"tree":[
            {"path":"Bearing","mode":"040000","type":"tree","sha":"a".repeat(40)},
            {"path":"Bearing/608ZZ","mode":"040000","type":"tree","sha":"b".repeat(40)},
            blob("Bearing/608ZZ.step",30),blob("Bearing/608ZZ/1.step",33)]});
        for q in ["608ZZ bearing", "bearing 608ZZ"] {
            assert_eq!(
                parts("a/b", "commit", &tree, q, None, 1).unwrap()[0].title,
                "Bearing/608ZZ.step"
            );
        }
    }

    #[test]
    fn filter_cannot_hide_invalid_metadata() {
        let gear = blob("gear.step", 150);
        let mut copy = blob("shaft.stl", 151);
        copy["sha"] = gear["sha"].clone();
        for bad in [copy, blob("gear.stl", 1 << 53)] {
            let tree = json!({"truncated":false,"tree":[gear, bad]});
            assert!(parts("a/b", "commit", &tree, "gear", Some("step"), 1).is_none());
        }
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
            search(CAD, "608ZZ", 1, async |url| {
                let payload = if url.contains("/commits?") {
                    &head
                } else {
                    &tree
                };
                body("https://other.example".into(), payload.to_string())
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
