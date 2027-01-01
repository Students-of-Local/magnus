use super::*;

fn compact(raw: &str) -> String {
    raw.replace(|c: char| c == '-' || c.is_whitespace(), "")
}

fn isbn(raw: &str) -> Option<String> {
    if raw.len() > 40 || raw.starts_with('-') || raw.ends_with('-') {
        return None;
    }
    let code = compact(raw).to_ascii_uppercase();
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

// ISBN-10 and ISBN-13 can share a checksum-valid ten-digit prefix.
// Choose the longest syntactically applicable group before validating it.
fn isbn_with_title(raw: &str) -> bool {
    let mut candidate = None;
    for end in raw
        .char_indices()
        .filter_map(|(i, c)| c.is_whitespace().then_some(i))
        .chain(std::iter::once(raw.len()))
        .take_while(|&i| i <= 40)
    {
        let prefix = &raw[..end];
        if prefix.ends_with(char::is_whitespace) {
            continue;
        }
        let code = compact(prefix);
        let bytes = code.as_bytes();
        let shaped = match bytes.len() {
            10 => {
                bytes[..9].iter().all(u8::is_ascii_digit)
                    && (bytes[9].is_ascii_digit() || bytes[9] == b'x')
            }
            // A terminal X after twelve digits is a malformed continuation.
            // An X in position ten already terminates a valid ISBN-10.
            13 => {
                bytes[..12].iter().all(u8::is_ascii_digit)
                    && (bytes[12] == b'x'
                        || (bytes[12].is_ascii_digit()
                            && (code.starts_with("978") || code.starts_with("979"))))
            }
            _ => false,
        };
        if shaped {
            candidate = Some((prefix, &raw[end..]));
        }
    }
    candidate.is_some_and(|(prefix, title)| {
        isbn(prefix).is_some() && title.chars().any(char::is_alphanumeric)
    })
}

pub(crate) fn source(query: &str) -> Result<Option<&'static str>> {
    if doi(query).is_some() {
        return Ok(Some("openalex"));
    }
    if book(query).is_some() {
        return Ok(Some("openlibrary"));
    }
    let q = query.trim().to_ascii_lowercase();
    let has_title = if let Some(raw) = q.strip_prefix("isbn:") {
        isbn_with_title(raw.trim_start())
    } else if q.starts_with("doi:") || q.starts_with("https://doi.org/") {
        let raw = q
            .strip_prefix("doi:")
            .map(str::trim_start)
            .or_else(|| q.strip_prefix("https://doi.org/"))
            .unwrap_or_default();
        raw.split_once(char::is_whitespace)
            .is_some_and(|(id, title)| {
                id.starts_with("10.")
                    && doi(id).is_some()
                    && title.chars().any(char::is_alphanumeric)
            })
    } else {
        return Ok(None);
    };
    if !has_title {
        return Err(LssError::InvalidArgument {
            field: "query".into(),
            message: "Check the ISBN checksum or DOI syntax.".into(),
        });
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
            "doi:doi:10.1000/ab optics",
            "https://doi.org/10.1000/ab #",
            "ISBN: 9780306406157 - -",
            "ISBN: 9780306404 153 ?",
            "ISBN: 978 0 306 404 157",
            "ISBN: 978 0 306 404 157 optics",
        ] {
            assert!(source(q).is_err(), "{q:?}");
        }
    }

    #[test]
    fn mixed_titles_after_exact_codes() {
        for q in [
            "ISBN: 0-8044-2957-X 300",
            "ISBN: 0306406152 300",
            "ISBN: 080442957X 451",
            "ISBN: 080442957X 1-2-3",
            "ISBN: 080442957X XXX",
            "ISBN: 9780306404 153 optics",
            "ISBN: 9780306406157 XXX",
            "ISBN: 978-0-306-40615-7 1-2-3",
        ] {
            assert!(matches!(source(q), Ok(None)), "{q}");
        }
    }

    #[test]
    fn padded_labels_with_titles() {
        for (label, id) in [("doi:", "10.1000/ab"), ("ISBN:", "0306406152")] {
            let q = format!("{label}{}{id} optics", " ".repeat(231));
            assert!(matches!(source(&q), Ok(None)), "{q}");
        }
    }

    #[test]
    fn blank_pdf_preserves_doi() {
        let v = json!({"results":[{"title":"Right","doi":"10.1000/ab","best_oa_location":{"pdf_url":""}}]});
        assert_eq!(
            paper(v, "10.1000/ab", 1)[0].url,
            "https://doi.org/10.1000/ab"
        );
    }

    #[test]
    fn provider_requests_and_misses() {
        let (url, id) = library_request("ISBN: 0-306-40615-2", 7);
        assert_eq!(url, "https://openlibrary.org/isbn/9780306406157.json");
        assert!(edition_miss(&id, reqwest::StatusCode::NOT_FOUND));
        assert!(!edition_miss(&id, reqwest::StatusCode::TOO_MANY_REQUESTS));
        let (url, id) = library_request("optics", 7);
        assert_eq!(url, "https://openlibrary.org/search.json?q=optics&limit=7");
        assert!(!edition_miss(&id, reqwest::StatusCode::NOT_FOUND));
        let (url, id) = alex_request("doi:10.1000/ab", 7, false);
        assert_eq!(id.as_deref(), Some("10.1000/ab"));
        assert_eq!(
            url.to_ascii_lowercase(),
            "https://api.openalex.org/works?filter=doi:10.1000%2fab&per-page=1"
        );
        assert!(paper(json!({"results":[]}), "10.1000/ab", 7).is_empty());
        let (url, id) = alex_request("10.1000/ab", 7, true);
        assert!(
            id.is_none()
                && url.contains("?search=")
                && url.ends_with("&filter=type:book,is_oa:true")
        );
        assert_eq!(
            alex_request("optics", 7, false),
            (
                "https://api.openalex.org/works?search=optics&per-page=7".into(),
                None
            )
        );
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
