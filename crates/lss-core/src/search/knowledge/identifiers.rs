use super::*;

fn isbn(raw: &str) -> Option<String> {
    if raw.len() > 40 || raw.starts_with('-') || raw.ends_with('-') {
        return None;
    }
    let code = raw
        .replace(|c: char| c == '-' || c.is_whitespace(), "")
        .to_ascii_uppercase();
    let bytes = code.as_bytes();
    let digit = |b: &u8| (b - b'0') as usize;
    let first = match bytes.len() {
        10 if bytes[..9].iter().all(u8::is_ascii_digit) => {
            let check = match bytes[9] {
                b'X' => 10,
                b'0'..=b'9' => digit(&bytes[9]),
                _ => return None,
            };
            let sum = bytes[..9]
                .iter()
                .enumerate()
                .map(|(i, b)| (10 - i) * digit(b))
                .sum::<usize>();
            if !(sum + check).is_multiple_of(11) {
                return None;
            }
            format!("978{}", &code[..9])
        }
        13 if bytes.iter().all(u8::is_ascii_digit)
            && (code.starts_with("978") || code.starts_with("979")) =>
        {
            code[..12].to_owned()
        }
        _ => return None,
    };
    let sum = first
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, b)| [1, 3][i % 2] * digit(b))
        .sum::<usize>();
    let canonical = format!("{first}{}", (10 - sum % 10) % 10);
    (bytes.len() == 10 || code == canonical).then_some(canonical)
}

pub(crate) fn book(query: &str) -> Option<String> {
    let q = query.trim().to_ascii_lowercase();
    if let Some(raw) = q.strip_prefix("isbn:") {
        isbn(raw.trim())
    } else if !q.bytes().all(|b| b.is_ascii_digit() || b == b'x') {
        None
    } else {
        isbn(&q)
    }
}

pub(crate) fn doi(query: &str) -> Option<String> {
    let q = query.trim().to_ascii_lowercase();
    let id = q
        .strip_prefix("doi:")
        .map(str::trim)
        .or_else(|| q.strip_prefix("https://doi.org/"))
        .unwrap_or(&q);
    let (prefix, suffix) = id.strip_prefix("10.")?.split_once('/')?;
    ((4..=9).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_digit())
        && (1..=200).contains(&suffix.len())
        && !suffix.split('/').any(|part| matches!(part, "." | ".."))
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._()/".contains(&b)))
    .then(|| id.to_owned())
}

pub(crate) fn source(query: &str) -> Result<Option<&'static str>> {
    if doi(query).is_some() {
        return Ok(Some("openalex"));
    }
    if book(query).is_some() {
        return Ok(Some("openlibrary"));
    }
    let q = query.trim().to_ascii_lowercase();
    if q.starts_with("isbn:") || q.starts_with("doi:") || q.starts_with("https://doi.org/") {
        // A malformed complete code must not be split into a shorter ID and a title.
        let invalid_code = q.strip_prefix("isbn:").is_some_and(|raw| {
            let code = raw.replace(|c: char| c == '-' || c.is_whitespace(), "");
            matches!(code.len(), 10 | 13) && code.bytes().all(|b| b.is_ascii_digit() || b == b'x')
        });
        let mixed = q
            .split_whitespace()
            .scan(0, |offset, word| {
                let start = q[*offset..].find(word)? + *offset;
                *offset = start + word.len();
                Some(start)
            })
            .skip(1)
            .take_while(|&start| q[..start].trim_end().len() <= 230)
            .any(|start| {
                (book(&q[..start]).is_some() || doi(&q[..start]).is_some())
                    && q[start..].chars().any(char::is_alphanumeric)
            });
        if invalid_code || !mixed {
            return Err(LssError::InvalidArgument {
                field: "query".into(),
                message: "Check the ISBN checksum or DOI syntax.".into(),
            });
        }
    }
    Ok(None)
}

pub(super) fn edition(doc: &Value, requested: &str, limit: usize) -> Vec<SearchHit> {
    let key = doc["key"].as_str().unwrap_or_default();
    let title = doc["title"].as_str().unwrap_or_default().trim();
    let number = key
        .strip_prefix("/books/OL")
        .and_then(|v| v.strip_suffix('M'))
        .unwrap_or_default();
    if limit == 0
        || title.is_empty()
        || !(1..=20).contains(&number.len())
        || !number.bytes().all(|b| b.is_ascii_digit())
        || !["isbn_10", "isbn_13"]
            .iter()
            .filter_map(|k| doc[*k].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .any(|v| isbn(v).as_deref() == Some(requested))
    {
        return vec![];
    }
    vec![SearchHit {
        title: sanitize_external_text(title, 240),
        url: format!("https://openlibrary.org{key}"),
        snippet: format!("ISBN {requested}"),
        source: "openlibrary".into(),
        category: "book_catalog".into(),
        published_at: None,
        author: None,
        score: 0.0,
        decisions: BTreeMap::new(),
        meta: BTreeMap::from([("isbn".into(), Value::from(requested))]),
    }]
}

pub(super) fn paper_url(id: &str) -> String {
    format!(
        "https://api.openalex.org/works?filter=doi:{}&per-page=1",
        urlencoding_component(id)
    )
}

pub(super) fn paper(mut data: Value, requested: &str, limit: usize) -> Vec<SearchHit> {
    let Some(rows) = data.get_mut("results").and_then(Value::as_array_mut) else {
        return vec![];
    };
    rows.retain(|row| row["doi"].as_str().and_then(doi).as_deref() == Some(requested));
    let url = format!("https://doi.org/{requested}");
    for row in rows {
        row["doi"] = Value::from(url.clone());
    }
    let mut hits = parse_openalex_json(&data, limit.min(1), false);
    for h in &mut hits {
        h.meta.insert("doi".into(), Value::from(url.clone()));
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::frontier::plan;
    use serde_json::json;
    #[test]
    fn malformed_catalog_queries_whitespace() {
        for q in [
            "ISBN:\t0306406152 12X",
            "ISBN: 0306406152\t12X",
            "ISBN:\u{a0}0306406152 12X",
        ] {
            assert!(source(q).is_err(), "{q:?}");
        }
    }

    #[test]
    fn malformed_catalog_queries_punctuation() {
        for q in [
            "doi:10.1000/ab ?",
            "https://doi.org/10.1000/ab #",
            "ISBN: 9780306406157 - -",
        ] {
            assert!(source(q).is_err(), "{q:?}");
        }
    }

    #[test]
    fn catalog_routes_are_exact() {
        let raw = ["builtin:frontier".into()];
        for query in [
            "ISBN: 0-306-40615-2",
            "9780306406157",
            "ISBN: 978 0 306 40615 7",
            "ISBN: 0-8044-2957-X",
            "9790306406156",
        ] {
            assert_eq!(plan(&raw, query).unwrap(), ["openlibrary"]);
        }
        for q in [
            "ISBN: 9780306406158",
            "ISBN: 0-306-40615-3",
            "ISBN: 1234",
            "ISBN: 0306406152 12X",
            "doi:10.1000/a/../b",
            "doi:10.1000/a/.",
            "ISBN: 4006381333931",
            "doi:10.12/x",
            "https://doi.org/10.1000/a?secret",
        ] {
            assert!(plan(&raw, q).is_err());
        }
        for q in [
            "10.1038/sdata.2016.18",
            "DOI: 10.1038/SDATA.2016.18",
            "https://doi.org/10.1038/sdata.2016.18",
        ] {
            assert_eq!(plan(&raw, q).unwrap(), ["openalex"]);
        }
        assert!(source("ISBN: 9780306406157 optics").unwrap().is_none());
        for q in [
            "-0306406152",
            "0-8044-2957-X",
            "ISBN: 9780306406157 1984",
            "doi:10.1000/ab 1984",
            "ISBN: 0306406152\toptics",
        ] {
            assert!(source(q).unwrap().is_none(), "{q}");
        }
        assert!(source("algebra books").unwrap().is_none());
        assert!(source("9780306406158").unwrap().is_none());
        assert_eq!(plan(&raw, "arXiv:1706.03762").unwrap(), ["arxiv"]);
    }

    #[test]
    fn edition_requires_compatible_identifier_and_key() {
        let id = "9780306406157";
        let mut v = json!({"title":"Sample","key":"/books/OL123M","isbn_10":["0306406152"]});
        let mut records = edition(&v, id, 1);
        crate::search::frontier::order("0306406152", &mut records);
        assert_eq!(records[0].meta["isbn"], id);
        assert!(edition(&v, "9790306406156", 1).is_empty());
        assert!(edition(&v, id, 0).is_empty());
        assert!(edition(&v, "9780262033848", 1).is_empty());
        let only = json!({"title":"Test","key":"/books/OL45M","isbn_13":["9790306406156","9780306406157"]});
        assert_eq!(edition(&only, "9790306406156", 1).len(), 1);
        assert_eq!(edition(&only, &book("0306406152").unwrap(), 1).len(), 1);
        v["key"] = json!("/books/OL123M/../x");
        assert!(edition(&v, id, 1).is_empty());
        assert_eq!(isbn("080442957X").as_deref(), Some("9780804429573"));
    }

    #[test]
    fn exact_doi_rejects_an_unrelated_first_result() {
        let id = "10.1000/ab";
        assert!(paper(json!([]), id, 1).is_empty());
        assert_eq!(
            paper_url(id).to_ascii_lowercase(),
            "https://api.openalex.org/works?filter=doi:10.1000%2fab&per-page=1"
        );
        let v = json!({"results":[{"title":"Wrong","doi":"https://doi.org/10.1000/abc"},{"title":"Right","doi":"https://doi.org/10.1000/AB"}]});
        assert!(paper(v.clone(), id, 0).is_empty());
        assert!(paper(v.clone(), "10.1000/bad", 1).is_empty());
        let mut hits = paper(v, id, 1);
        crate::search::frontier::order("https://doi.org/10.1000/ab", &mut hits);
        assert_eq!(hits[0].title, "Right");
        assert_eq!(hits[0].meta["doi"], "https://doi.org/10.1000/ab");
    }
}
