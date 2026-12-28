//! Public metadata only. Resolve neither DOI targets nor embedded provider URLs.
use super::{SearchHit, Url, Value, clean, hit, json};

pub(crate) const SOURCE: &str = "builtin:datacite";

enum Lookup<'a> {
    Doi(&'a str),
    Title(Vec<String>),
}

fn doi(s: &str) -> bool {
    let Some((prefix, suffix)) = s.strip_prefix("10.").and_then(|v| v.split_once('/')) else {
        return false;
    };
    (4..=9).contains(&prefix.len())
        && prefix.bytes().all(|c| c.is_ascii_digit())
        && s.len() <= 200
        && suffix.bytes().any(|c| c.is_ascii_alphanumeric())
        && suffix.split('/').all(|p| !matches!(p, "" | "." | ".."))
        && suffix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._;()/".contains(&c))
}

fn lookup(q: &str) -> Option<Lookup<'_>> {
    if q.starts_with("10.") {
        return doi(q).then_some(Lookup::Doi(q));
    }
    if q.len() > 160 || !q.chars().all(|c| c.is_alphanumeric() || " -_".contains(c)) {
        return None;
    }
    let words: Vec<_> = q
        .split([' ', '-', '_'])
        .filter(|v| !v.is_empty())
        .map(str::to_lowercase)
        .collect();
    (1..=12)
        .contains(&words.len())
        .then_some(Lookup::Title(words))
}

pub(super) fn request(q: &str) -> Option<String> {
    let query = match lookup(q)? {
        Lookup::Doi(id) => return Some(format!("https://api.datacite.org/dois/{id}")),
        Lookup::Title(words) => format!(
            "titles.title:({})",
            words
                .iter()
                .map(|w| format!(r#""{w}""#))
                .collect::<Vec<_>>()
                .join(" AND ")
        ),
    };
    let mut url = Url::parse("https://api.datacite.org/dois").ok()?;
    url.query_pairs_mut()
        .append_pair("query", &query)
        .append_pair("resource-type-id", "dataset")
        .append_pair("page[size]", "10")
        .append_pair(
            "fields[dois]",
            "doi,titles,publicationYear,publisher,types,rightsList,version",
        );
    Some(url.into())
}

fn label(value: &Value, max: usize) -> Option<String> {
    let s = clean(value.as_str()?.trim(), max);
    (!s.is_empty()).then_some(s)
}

pub(super) fn parse(q: &str, body: &[u8]) -> Option<Vec<SearchHit>> {
    if body.len() > 1_000_000 {
        return None;
    }
    let d: Value = serde_json::from_slice(body).ok()?;
    if !d["errors"].is_null() || !d["error"].is_null() {
        return None;
    }
    let query = lookup(q)?;
    let (rows, total, description) = match query {
        Lookup::Doi(_) => (std::slice::from_ref(&d["data"]), None, "dataset record"),
        Lookup::Title(_) => {
            let rows = d["data"].as_array()?;
            let count = d["meta"]["total"].as_u64()?;
            if rows.len() != count.min(10) as usize {
                return None;
            }
            (rows.as_slice(), Some(count), "catalog sample")
        }
    };
    let mut hits = Vec::new();
    for r in rows {
        let a = &r["attributes"];
        let id = a["doi"].as_str()?;
        if r["type"] != "dois"
            || !doi(id)
            || !r["id"].as_str()?.eq_ignore_ascii_case(id)
            || a["types"]["resourceTypeGeneral"] != "Dataset"
        {
            return None;
        }
        let titles = a["titles"].as_array()?;
        let first = label(&titles.first()?["title"], 400)?;
        let title = match &query {
            Lookup::Doi(requested) => {
                if !requested.eq_ignore_ascii_case(id) {
                    return None;
                }
                first
            }
            Lookup::Title(terms) => {
                let Some(t) = titles
                    .iter()
                    // Match before clipping for display. A clipped word is not a title token.
                    .filter_map(|t| label(&t["title"], body.len()))
                    .find(|t| {
                        // Split before case conversion, as lookup does. Lowercase may add marks.
                        let mut missing: std::collections::HashSet<_> =
                            terms.iter().map(String::as_str).collect();
                        for token in t
                            .split(|c: char| !c.is_alphanumeric())
                            .filter(|w| !w.is_empty())
                        {
                            missing.remove(token.to_lowercase().as_str());
                            if missing.is_empty() {
                                return true;
                            }
                        }
                        false
                    })
                else {
                    continue;
                };
                t
            }
        };
        let publisher = label(&a["publisher"], 180)?;
        let year = a["publicationYear"].as_u64()?;
        if !(1000..=9999).contains(&year) {
            return None;
        }
        let mut h = hit(
            SOURCE,
            "dataset",
            &title,
            format!("https://doi.org/{id}"),
            &format!(
                "DataCite {description}. {publisher} ({year}). DOI {id}. Check access and reuse terms."
            ),
        )?;
        h.meta.extend([
            ("doi".into(), json!(id)),
            ("publisher".into(), json!(publisher)),
            ("publication_year".into(), json!(year)),
            ("sample".into(), json!(total.is_some())),
        ]);
        if let Some(count) = total {
            h.meta.insert("catalog_total".into(), json!(count));
        }
        if let Some(v) = label(&a["version"], 80) {
            h.meta.insert("version".into(), json!(v));
        }
        if let Some(rights) = a["rightsList"].as_array() {
            let labels: Vec<_> = rights
                .iter()
                .filter_map(|x| label(&x["rights"], 160))
                .take(4)
                .collect();
            if !labels.is_empty() {
                h.meta.insert("reported_rights".into(), json!(labels));
            }
        }
        hits.push(h);
    }
    Some(hits)
}

#[cfg(test)]
mod tests {
    use super::super::{FetchedBody, LssError, plan, search};
    use super::*;

    #[test]
    fn query_is_data_not_catalog_syntax() {
        for invalid in [
            "10.1234/",
            "10.1234/../foo",
            "10.2024/demo?x",
            "10.1234/foo#bar",
            "10.1234/%2f",
            "title:abc",
            "hello*",
            "a+b",
            "rain OR \"snow\"",
            "a&query=b",
            "x/2",
            "  ",
        ] {
            assert!(plan(&[SOURCE.into()], invalid).is_err(), "{invalid}");
        }
        assert!(plan(&[SOURCE.into(), "github".into()], "water").is_err());
        assert!(plan(&[format!("{SOURCE}x")], "water").is_err());
        assert!(!plan(&[], "water").unwrap());
        let url = Url::parse(&request("rain OR snow").unwrap()).unwrap();
        assert_eq!(url.host_str(), Some("api.datacite.org"));
        assert_eq!(
            url.query_pairs().next().unwrap().1,
            r#"titles.title:("rain" AND "or" AND "snow")"#
        );
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "resource-type-id" && v == "dataset")
        );
        let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(fields["page[size]"], "10");
        assert_eq!(
            fields["fields[dois]"],
            "doi,titles,publicationYear,publisher,types,rightsList,version"
        );
    }

    fn record(id: &str, title: &str) -> Value {
        json!({"type":"dois","id":id,"attributes":{"doi":id,"titles":[{"title":title}],
            "publicationYear":2024,"publisher":"Archive","types":{"resourceTypeGeneral":"Dataset"},
            "url":"https://example.org/untrusted"}})
    }
    fn body(rows: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({"meta":{"total":rows.len()},"data":rows})).unwrap()
    }

    #[test]
    fn match_the_full_title_and_preserve_unicode_words() {
        let page = |t: &str| body(vec![record("10.1234/test", t)]);
        let long = format!("{} İstanbul rainfall", "data ".repeat(100));
        for (q, title) in [("rainfall", long.as_str()), ("İstanbul", "İstanbul")] {
            let hits = parse(q, &page(title)).unwrap();
            assert_eq!(hits.len(), 1, "{q}");
            assert!(hits[0].title.chars().count() <= 400);
        }
        let partial = format!("{} rainfall", "a".repeat(395));
        assert!(parse("rain", &page(&partial)).unwrap().is_empty());
    }

    #[tokio::test]
    async fn reject_expansion_before_transport() {
        use crate::{
            config::Config,
            search::{SearchOptions, meta_search},
        };
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let mut cfg = Config::default();
        cfg.proxy.tor_socks_url = format!("socks5h://{}", proxy.local_addr().unwrap());
        for (query, with_highlights, rerank_with_liquid) in [
            ("climate", true, false),
            ("climate", false, true),
            ("climate site:example.org", false, false),
        ] {
            let opts = SearchOptions {
                sources: vec![SOURCE.into()],
                use_tor: true,
                source_timeout_ms: 400,
                with_highlights,
                rerank_with_liquid,
                ..Default::default()
            };
            assert!(matches!(
                meta_search(query, &cfg, None, &opts).await,
                Err(LssError::InvalidArgument { .. })
            ));
            assert_eq!(
                proxy.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }

    #[tokio::test]
    async fn match_within_a_single_translated_title_before_truncation() {
        let mut a = record("10.1234/one", "Rainfall");
        a["attributes"]["titles"]
            .as_array_mut()
            .unwrap()
            .push(json!({"title":"Pacific"}));
        let mut b = record("10.1234/Two", "Precipitación");
        b["attributes"]["titles"]
            .as_array_mut()
            .unwrap()
            .push(json!({"title":"Pacific rainfall"}));
        b["attributes"]["rightsList"] =
            json!([{"rights":"Check attribution","rightsUri":"https://example.org/"}]);
        let bytes = body(vec![a, b]);
        let hits = search(SOURCE, "rainfall Pacific", 1, async |url| {
            Ok(FetchedBody {
                status: 200,
                final_url: url,
                content_type: "application/json".into(),
                bytes,
            })
        })
        .await
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Pacific rainfall");
        assert_eq!(hits[0].url, "https://doi.org/10.1234/Two");
        assert_eq!(hits[0].meta["catalog_total"], 2);
        assert_eq!(
            hits[0].meta["reported_rights"],
            json!(["Check attribution"])
        );
        assert_eq!(hits[0].meta["sample"], true);
    }

    #[test]
    fn check_identity_type_and_bounds() {
        let mut row = record("10.1234/Demo", "Rainfall");
        let q = "10.1234/demo";
        let direct = |record: &Value| serde_json::to_vec(&json!({"data":record})).unwrap();
        let one = direct(&row);
        assert_eq!(
            request(q).unwrap(),
            "https://api.datacite.org/dois/10.1234/demo"
        );
        assert_eq!(parse(q, &one).unwrap()[0].meta["sample"], false);
        assert_eq!(parse(q, &one).unwrap()[0].meta["publisher"], "Archive");
        assert!(parse("10.1234/other", &one).is_none());
        assert!(parse("rain", &body(vec![row.clone()])).unwrap().is_empty());
        assert!(parse("rain", &body(vec![])).unwrap().is_empty());
        assert!(parse(q, &body(vec![row.clone(); 2])).is_none());
        assert!(parse("rainfall", &body(vec![row.clone(); 11])).is_none());
        let mut long = one.clone();
        long.resize(1_000_001, b' ');
        assert!(parse(q, &long).is_none());
        assert!(parse(q, br#"{"meta":{"total":1},"data":[]}"#).is_none());
        row["id"] = json!("10.1234/elsewhere");
        assert!(parse(q, &direct(&row)).is_none());
        row["id"] = json!(q);
        row["attributes"]["types"]["resourceTypeGeneral"] = json!("Text");
        assert!(parse(q, &direct(&row)).is_none());
    }

    #[tokio::test]
    async fn refuse_redirect_and_report_timeout() {
        assert!(
            search(SOURCE, "topic", 2, async |_| Ok(FetchedBody {
                status: 200,
                final_url: "https://example.org".into(),
                content_type: "application/json".into(),
                bytes: body(vec![])
            }))
            .await
            .is_err()
        );
        assert!(
            search(SOURCE, "topic", 2, async |_| Err(LssError::Upstream {
                provider: SOURCE.into(),
                message: "timeout".into()
            }))
            .await
            .is_err()
        );
    }
}
