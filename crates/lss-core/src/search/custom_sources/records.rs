//! A fixed public JSON snapshot. Only this local parser receives search terms.
use super::{
    CustomSourceSpec, HashSet, LssError, Result, SearchHit, Value, sanitize_external_text,
};
use crate::search::{contains_term, web::strip_simple_html_tags};
use crate::security::validate_url_syntax;
use url::Url;

pub(super) fn endpoint(spec: &CustomSourceSpec) -> Result<Url> {
    let invalid = || LssError::InvalidArgument {
        field: "records".into(),
        message: concat!(
            "Use fixed public HTTPS without query, fragment, credentials, headers or browser. ",
            "Select fields with /JSON/Pointers."
        )
        .into(),
    };
    let url = super::feed::endpoint(spec).map_err(|_| invalid())?;
    let paths = [
        &spec.item_selector,
        &spec.title_selector,
        &spec.link_selector,
        &spec.snippet_selector,
    ];
    if !public(&url)
        || paths.into_iter().flatten().any(|p| {
            !p.starts_with('/')
                || p.len() > 256
                || p.contains(char::is_control)
                || p.match_indices('~')
                    .any(|(at, _)| !p[at + 1..].starts_with(['0', '1']))
        })
    {
        return Err(invalid());
    }
    Ok(url)
}

fn public(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("");
    url.scheme() == "https"
        && host.contains('.')
        && !host.ends_with('.')
        && !host.ends_with(".onion")
        && validate_url_syntax(url.as_str(), false).is_ok()
}

// A JSON Pointer must have a single meaning, including below the selected array.
struct Unique(Value);
impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        use serde::de::{self, MapAccess, SeqAccess};
        struct Node;
        impl<'de> de::Visitor<'de> for Node {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("unambiguous catalog JSON")
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<Unique, M::Error> {
                let mut out = serde_json::Map::new();
                while let Some((key, Unique(v))) = map.next_entry::<String, Unique>()? {
                    if out.insert(key, v).is_some() {
                        return Err(de::Error::custom("duplicate catalog key"));
                    }
                }
                Ok(Unique(Value::Object(out)))
            }
            fn visit_seq<S: SeqAccess<'de>>(
                self,
                mut seq: S,
            ) -> std::result::Result<Unique, S::Error> {
                let mut rows = Vec::new();
                while let Some(Unique(v)) = seq.next_element()? {
                    rows.push(v);
                }
                Ok(Unique(Value::Array(rows)))
            }
            fn visit_str<E>(self, value: &str) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::from(value)))
            }
            // Selectors only consume strings, arrays and objects. Keep scalar slots for array indexes.
            fn visit_bool<E>(self, _: bool) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_unit<E>(self) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
        }
        de.deserialize_any(Node)
    }
}

fn collection<'a>(root: &'a Value, selector: Option<&str>) -> Option<&'a Vec<Value>> {
    if let Some(path) = selector {
        return root.pointer(path)?.as_array();
    }
    if let Some(rows) = root.as_array() {
        return Some(rows);
    }
    let mut candidates = [
        "items", "results", "data", "records", "features", "entries", "docs", "hits",
    ]
    .into_iter()
    .filter_map(|k| root.get(k)?.as_array());
    let rows = candidates.next()?;
    candidates.next().is_none().then_some(rows)
}

fn field<'a>(row: &'a Value, path: &Option<String>, defaults: &[&str]) -> Option<&'a str> {
    let read = |p: &str| {
        row.pointer(p)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match path {
        Some(p) => read(p),
        None => defaults.iter().find_map(|p| read(p)),
    }
}

pub(super) fn parse(
    spec: &CustomSourceSpec,
    base: &Url,
    body: &str,
    query: &str,
    limit: usize,
) -> Option<Vec<SearchHit>> {
    if query.len() > 4096 || limit == 0 {
        return None;
    }
    let query = query.to_lowercase();
    let terms: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .take(33)
        .collect();
    if terms.is_empty() || terms.len() > 32 {
        return None;
    }
    let Unique(root) = serde_json::from_str(body).ok()?;
    let rows = collection(&root, spec.item_selector.as_deref())?;
    if rows.len() > 50_000 {
        return None;
    }
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    let mut usable = false;
    for (index, row) in rows.iter().enumerate() {
        if hits.len() == limit.min(50) {
            break;
        }
        let Some(label) = field(
            row,
            &spec.title_selector,
            &[
                "/title",
                "/name",
                "/label",
                "/properties/title",
                "/properties/name",
            ],
        ) else {
            continue;
        };
        let Some(link) = field(
            row,
            &spec.link_selector,
            &["/url", "/link", "/href", "/html_url", "/properties/url"],
        ) else {
            continue;
        };
        if link.len() > 2048
            || link.contains(['\\', ' '])
            || link.contains(char::is_control)
            || !(link.starts_with("https://") || (link.starts_with('/') && !link.starts_with("//")))
        {
            continue;
        }
        let Ok(url) = base.join(link) else { continue };
        if url.as_str().len() > 2048 || !public(&url) {
            continue;
        }
        let title = sanitize_external_text(&strip_simple_html_tags(label), 320);
        if title.trim().is_empty() {
            continue;
        }
        let summary = field(
            row,
            &spec.snippet_selector,
            &[
                "/description",
                "/summary",
                "/snippet",
                "/properties/place",
                "/properties/description",
            ],
        );
        if spec.snippet_selector.is_some() && summary.is_none() {
            continue;
        }
        let snippet =
            sanitize_external_text(&strip_simple_html_tags(summary.unwrap_or_default()), 600);
        usable = true;
        let text = format!("{title} {snippet}").to_lowercase();
        if terms.iter().all(|term| contains_term(&text, term)) && seen.insert(url.clone()) {
            hits.push(SearchHit {
                title,
                snippet,
                url: url.to_string(),
                source: spec.name.clone(),
                category: spec.category.clone(),
                published_at: None,
                author: None,
                score: 0.0,
                decisions: Default::default(),
                meta: [
                    ("catalog".into(), Value::from(base.as_str())),
                    ("record_index".into(), Value::from(index)),
                ]
                .into(),
            });
        }
    }
    (usable || rows.is_empty()).then_some(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> CustomSourceSpec {
        serde_json::from_str(
            r#"{"name":"example","kind":"records","url_template":"https://example.com/items"}"#,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn both_filters_fetch_the_same_url_and_refuse_redirects() {
        let mut requests = Vec::new();
        for (term, status) in [("north", 200), ("south", 200), ("north", 302)] {
            let hits = super::super::fixed_catalog(&spec(), term, 3, async |url| {
                requests.push(url.to_string());
                Some(crate::http::FetchedBody {
                    final_url: url.to_string(),
                    status,
                    content_type: "application/json".into(),
                    bytes: br#"[{"title":"north","url":"/a"},{"title":"south","url":"/b"}]"#
                        .to_vec(),
                })
            })
            .await;
            if status == 200 {
                assert_eq!(hits.unwrap()[0].title, term);
            } else {
                assert!(hits.is_err());
            }
        }
        assert_eq!(requests, ["https://example.com/items"; 3]);
    }

    #[test]
    fn search_terms_have_no_place_in_the_snapshot_request() {
        let mut s = spec();
        for term in ["private search", "second sentinel"] {
            assert_eq!(s.build_query_url(term), "https://example.com/items");
            assert_eq!(endpoint(&s).unwrap().as_str(), s.url_template);
        }
        for url in [
            "https://example.org/{query}",
            "http://example.org",
            "https://example.org/?token=fake",
            "https://example.org/#part",
            "https://user:pass@example.org",
            "https://127.0.0.1",
            "https://localhost.",
            "https://hidden.onion",
        ] {
            s.url_template = url.into();
            assert!(endpoint(&s).is_err());
        }
        s = spec();
        s.use_browser = true;
        assert!(endpoint(&s).is_err());
        s.use_browser = false;
        s.headers.insert("x-search".into(), "term".into());
        assert!(endpoint(&s).is_err());
        s.headers.clear();
        for path in ["bad", "/key~", "/data/~2"] {
            s.title_selector = Some(path.into());
            assert!(endpoint(&s).is_err());
        }
    }

    #[test]
    fn geojson_and_late_rows_only_claim_links_after_matching() {
        let s = spec();
        let url = endpoint(&s).unwrap();
        let body = r#"{"features":[
          {"title":"ignored","url":"/a"},
          {"title":"Fault map","url":"file:///etc/file"},
          {"title":"Fault map","url":"https://[::1]/"},
          {"title":"Fault map","url":"https://user:pass@example.org"},
          {"title":"Fault map","url":"https://localhost./"},
          {"properties":{"title":"FAULT lines","place":"Regional map","url":"/a"}},
          {"title":"Fault map","link":"/a"},
          {"name":"Fault map 2","href":"https://example.org/b"}
        ]}"#;
        let hits = parse(&s, &url, body, "map fault", 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://example.com/a");
        assert_eq!(hits[0].meta["record_index"], 5);
        assert_eq!(parse(&s, &url, body, "map fault", 10).unwrap().len(), 2);
        assert!(parse(&s, &url, body, "example", 10).unwrap().is_empty());
    }

    #[test]
    fn only_explicit_pointers_disambiguate_nested_data() {
        let mut s = spec();
        let u = endpoint(&s).unwrap();
        for bad in ["{", "<html>", "{}", "[{}]", r#"{"items":[],"data":[]}"#] {
            assert!(parse(&s, &u, bad, "label", 1).is_none());
        }
        assert!(parse(&s, &u, "[]", "label", 1).unwrap().is_empty());
        for bad in [
            r#"{"items":[{"title":"label","url":"/a"}],"items":[]}"#,
            r#"[{"title":"a","title":"label","url":"/b"}]"#,
        ] {
            assert!(parse(&s, &u, bad, "label", 1).is_none());
        }
        for zero in ["[{}]", r#"[{"title":"label","url":"/a"}]"#] {
            assert!(parse(&s, &u, zero, "label", 0).is_none());
        }
        let data = r#"{"box":{"a/b":[{"meta":[{"~key":"東京"}],"landing":"/b","info":{"text":"survey"}}]}}"#;
        s.item_selector = Some("/box/a~1b".into());
        s.title_selector = Some("/meta/0/~0key".into());
        s.link_selector = Some("/landing".into());
        s.snippet_selector = Some("/info/text".into());
        assert_eq!(
            parse(&s, &u, data, "東京 survey", 1).unwrap()[0].title,
            "東京"
        );
        s.link_selector = Some("/missing".into());
        assert!(parse(&s, &u, data, "東京", 1).is_none());
    }
}
