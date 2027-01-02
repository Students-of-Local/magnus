//! Public terminology. A candidate from text search is not a confirmed identity.
use super::{SearchHit, Url, Value, clean, hit, json};
use std::collections::HashMap;

const CELLS: &str = "builtin:cells";
const TAXA: &str = "builtin:taxa";
const OLS: &str = "https://www.ebi.ac.uk/ols4/api";

pub(crate) fn selected(source: &str) -> bool {
    source.starts_with(CELLS) || source.starts_with(TAXA)
}

struct Lookup {
    prefix: &'static str,
    ontology: &'static str,
    id: Option<String>,
}

impl Lookup {
    fn valid_number(&self, n: &str) -> bool {
        n.bytes().all(|b| b.is_ascii_digit())
            && if self.prefix == "CL" {
                n.len() == 7
            } else {
                (1..=10).contains(&n.len()) && !n.starts_with('0')
            }
    }

    fn new(source: &str, q: &str) -> Option<Self> {
        let (prefix, ontology) = match source {
            CELLS => ("CL", "cl"),
            TAXA => ("NCBITaxon", "ncbitaxon"),
            _ => return None,
        };
        let mut lookup = Self {
            prefix,
            ontology,
            id: None,
        };
        if let Some((key, n)) = q.split_once([':', '_']) {
            if !key.eq_ignore_ascii_case(prefix) || !lookup.valid_number(n) {
                return None;
            }
            lookup.id = Some(format!("{prefix}:{n}"));
        } else if q.len() > 160
            || !q.chars().any(char::is_alphabetic)
            || q.split_whitespace().count() > 16
            || !q.char_indices().all(|(i, c)| {
                c.is_alphanumeric()
                    || " '-.(),’".contains(c)
                    || (c == '+'
                        && source == CELLS
                        && q[..i].ends_with(char::is_alphanumeric)
                        && (i + 1 == q.len()
                            || q[i + 1..].starts_with([' ', ',', ')'])
                            || q[i + 1..].starts_with(char::is_alphanumeric)))
            })
            || ["cl", "ncbitaxon"].iter().any(|key| {
                q.to_ascii_lowercase()
                    .strip_prefix(key)
                    .is_some_and(|s| s.is_empty() || !s.starts_with(char::is_alphabetic))
            })
        {
            return None;
        }
        Some(lookup)
    }
}

pub(super) fn request(source: &str, q: &str) -> Option<String> {
    let lookup = Lookup::new(source, q)?;
    let fields = if lookup.id.is_some() {
        "obo_id"
    } else {
        "label,synonym,obo_id,short_form"
    };
    let mut url = Url::parse(&format!("{OLS}/search")).ok()?;
    url.query_pairs_mut()
        .append_pair("q", lookup.id.as_deref().unwrap_or(q))
        .append_pair("ontology", lookup.ontology)
        .append_pair("type", "class")
        .append_pair("queryFields", fields)
        .append_pair("obsoletes", "false")
        // Exclude imported classes, such as Gene Ontology entries bundled with CL.
        .append_pair("local", "true")
        .append_pair("rows", "32");
    // Prefix expansion can bury an exact ID behind hundreds of longer numbers.
    if lookup.id.is_some() {
        url.query_pairs_mut().append_pair("exact", "true");
    }
    Some(url.into())
}

pub(super) fn parse(source: &str, q: &str, data: &Value) -> Option<Vec<SearchHit>> {
    let lookup = Lookup::new(source, q)?;
    let query = q.to_lowercase();
    let response = &data["response"];
    let docs = response["docs"].as_array()?;
    let total = response["numFound"].as_u64()?;
    if docs.len() > 32 || docs.len() as u64 > total || (docs.is_empty() && total != 0) {
        return None;
    }
    let mut candidates = Vec::new();
    let mut records = HashMap::new();
    for row in docs {
        let id = row["obo_id"].as_str()?;
        let (prefix, n) = id.split_once(':')?;
        let key = format!("{prefix}_{n}");
        if prefix != lookup.prefix
            || !lookup.valid_number(n)
            || row["ontology_name"] != lookup.ontology
            || row["type"] != "class"
            || row["short_form"] != key
            || row["iri"] != format!("http://purl.obolibrary.org/obo/{key}")
        {
            return None;
        }
        let mut obsolete = false;
        for flag in ["is_obsolete", "obsolete"]
            .iter()
            .filter_map(|k| row.get(k))
        {
            obsolete |= flag.as_bool()?;
        }
        let label = if obsolete {
            None
        } else {
            Some(row["label"].as_str()?.trim())
        };
        let (status, definition) = records.entry(id).or_insert((label, String::new()));
        if *status != label {
            return None;
        }
        let Some(label) = label else { continue };
        if label.is_empty() || label.len() > 384 || label.contains(char::is_control) {
            return None;
        }
        if lookup.id.as_ref().is_some_and(|wanted| wanted != id) {
            continue;
        }
        if definition.is_empty()
            && let Some(d) = row["description"][0].as_str()
        {
            *definition = clean(d, 410);
        }
        let matches = |field: &str| {
            row[field].as_array().is_some_and(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .any(|s| s.to_lowercase() == query)
            })
        };
        let (rank, reason) = if lookup.id.is_some() {
            (0, "identifier")
        } else if label.to_lowercase() == query {
            (1, "label")
        } else if matches("exact_synonyms") {
            (2, "exact_synonym")
        } else if matches("related_synonyms") {
            (3, "related_synonym")
        } else {
            (4, "candidate")
        };
        let url = format!(
            "{OLS}/ontologies/{}/terms/http%253A%252F%252Fpurl.obolibrary.org%252Fobo%252F{key}",
            lookup.ontology
        );
        let summary = format!("{id} ({reason}).");
        let mut h = hit(source, lookup.ontology, label, url, &summary)?;
        h.meta.insert("obo_id".into(), json!(id));
        h.meta.insert("match_kind".into(), json!(reason));
        h.meta.insert("ontology".into(), json!(lookup.ontology));
        candidates.push((rank, id, h));
    }
    candidates.sort_by_key(|(rank, ..)| *rank);
    Some(
        candidates
            .into_iter()
            .filter_map(|(_, id, mut h)| {
                let (_, definition) = records.remove(id)?;
                if !definition.is_empty() {
                    h.snippet.push(' ');
                    h.snippet.push_str(&definition);
                }
                Some(h)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FetchedBody;

    fn cell(n: &str, label: &str) -> Value {
        json!({"obo_id":format!("CL:{n}"),"ontology_name":"cl","type":"class","short_form":format!("CL_{n}"),
            "iri":format!("http://purl.obolibrary.org/obo/CL_{n}"),"label":label})
    }
    fn docs(rows: Vec<Value>) -> Value {
        json!({"response":{"numFound":rows.len(),"docs":rows}})
    }

    #[test]
    fn exact_names_and_scoped_synonyms_rank_before_related_leads() {
        let mut related = cell("0000001", "one");
        related["related_synonyms"] = json!(["RBC"]);
        let mut exact = cell("0000232", "erythrocyte");
        exact["exact_synonyms"] = json!(["RBC"]);
        let mut other = cell("0000003", "three");
        other["synonym"] = json!(["RBC"]);
        let entries = docs(vec![
            other,
            related,
            exact.clone(),
            exact,
            cell("0000004", "rbc"),
        ]);
        let hits = parse(CELLS, "RBC", &entries).unwrap();
        assert_eq!(
            hits.iter()
                .map(|h| h.meta["match_kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["label", "exact_synonym", "related_synonym", "candidate"]
        );
        let one = parse(CELLS, "cl_0000232", &entries).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].meta["obo_id"], "CL:0000232");
        assert!(one[0].url.ends_with("obo%252FCL_0000232"));
        assert!(parse(CELLS, "CL:0000012", &entries).unwrap().is_empty());
    }

    #[test]
    fn restrict_public_lookups_even_with_permissive_config() {
        for source in [CELLS, TAXA] {
            for cap in [4096, 8_000_000] {
                let mut net = crate::config::NetworkConfig {
                    allow_private_urls: true,
                    max_redirects: 8,
                    max_body_bytes: cap,
                    ..Default::default()
                };
                crate::search::reference_limits(source, &mut net);
                assert!(!net.allow_private_urls);
                assert_eq!(net.max_redirects, 0);
                assert_eq!(net.max_body_bytes, cap.min(1_000_000));
            }
        }
    }

    #[test]
    fn identifier_queries_do_not_expand_into_prefix_matches() {
        for (source, id) in [(CELLS, "cl_0000232"), (TAXA, "NCBITaxon:4932")] {
            let url = request(source, id).unwrap();
            assert!(url.contains("&queryFields=obo_id&"));
            assert!(url.contains("&exact=true"));
        }
        for name in ["CD4+ T cell", "CD8+ T cell", "CD4+CD8+ T cell"] {
            assert!(super::super::plan(&[CELLS.into()], name).unwrap());
            assert!(request(CELLS, name).unwrap().contains("%2B+T+cell&"));
        }
        assert!(
            request(CELLS, "CD4+CD8+ T cell")
                .unwrap()
                .contains("CD4%2BCD8%2B+T+cell")
        );
        for q in ["+CD4", "CD4++", "CD4 +T cell", "CD4+site:example.org"] {
            assert!(request(CELLS, q).is_none());
        }
        let name = request(TAXA, "baker's yeast").unwrap();
        assert!(name.contains("&queryFields=label%2Csynonym"));
        assert!(!name.contains("&exact=true"));
    }

    #[test]
    fn refuse_inconsistent_references() {
        let row = cell("0000232", "erythrocyte");
        for key in ["iri", "type", "short_form", "obo_id", "ontology_name"] {
            let mut bad = row.clone();
            bad[key] = json!("other");
            assert!(parse(CELLS, "red blood cell", &docs(vec![bad])).is_none());
        }
        for key in ["is_obsolete", "obsolete"] {
            for value in [json!(true), json!(false), json!(null), json!("false")] {
                let mut marked = row.clone();
                marked[key] = value.clone();
                assert_eq!(
                    parse(CELLS, "RBC", &docs(vec![marked])).map(|hits| hits.len()),
                    value.as_bool().map(|old| usize::from(!old))
                );
            }
        }
        let other = cell("0000232", "conflict");
        let mut pair = vec![row.clone(), other];
        for _ in 0..2 {
            assert!(parse(CELLS, "RBC", &docs(pair.clone())).is_none());
            pair.reverse();
        }
        assert!(parse(CELLS, "RBC", &docs(vec![])).unwrap().is_empty());
        assert!(parse(CELLS, "RBC", &docs(vec![row; 33])).is_none());
        assert!(parse(CELLS, "RBC", &json!({})).is_none());
    }

    #[test]
    fn keep_definitions_but_reject_conflicting_status_in_both_orders() {
        let row = cell("0000232", "erythrocyte");
        let mut detail = row.clone();
        detail["description"] = json!(["Sample definition."]);
        for mut pair in [vec![row.clone(), detail.clone()], vec![detail, row]] {
            let hits = parse(CELLS, "RBC", &docs(pair.clone())).unwrap();
            assert_eq!(hits.len(), 1);
            assert!(hits[0].snippet.ends_with("Sample definition."));
            for i in 0..2 {
                pair[i]["obsolete"] = json!(true);
                assert!(parse(CELLS, "RBC", &docs(pair.clone())).is_none());
                pair[i]["obsolete"] = json!(false);
            }
        }
    }

    #[tokio::test]
    async fn invalid_lookups_never_contact_the_transport() {
        use crate::{
            config::Config,
            error::LssError,
            search::{SearchOptions, meta_search},
        };
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let mut cfg = Config::default();
        cfg.proxy.tor_socks_url = format!("socks5h://{}", proxy.local_addr().unwrap());
        let opts = SearchOptions {
            sources: vec![CELLS.into()],
            use_tor: true,
            source_timeout_ms: 400,
            ..Default::default()
        };
        let reject = async |q: &str, o: &SearchOptions| {
            let reply = meta_search(q, &cfg, None, o).await;
            assert!(
                matches!(reply, Err(LssError::InvalidArgument { .. })),
                "{q}"
            );
            assert_eq!(
                proxy.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        };
        for q in [
            "CL:234",
            "cl_0000232 extra",
            "CL 0000232",
            "CL0000232",
            "NCBITaxon:4932",
            "https://example.org",
            "user@example.org",
            &"a".repeat(161),
            "CD4+ T cell site:example.org",
        ] {
            reject(q, &opts).await;
        }
        let mut bad = opts.clone();
        bad.with_highlights = true;
        reject("RBC", &bad).await;
        bad.with_highlights = false;
        bad.rerank_with_liquid = true;
        reject("RBC", &bad).await;
        bad.rerank_with_liquid = false;
        bad.sources.push("ddg".into());
        reject("RBC", &bad).await;
        // The first connection probes the local proxy. The second carries the request.
        let _ = meta_search("CD4+CD8+ T cell", &cfg, None, &opts).await;
        drop(proxy.accept().unwrap());
        drop(proxy.accept().unwrap());
    }

    #[tokio::test]
    async fn validate_before_dispatch_and_never_follow_a_different_origin() {
        assert!(super::super::plan(&[CELLS.into(), TAXA.into()], "yeast").is_err());
        for q in ["CL:0000232", "NCBITaxon:04932", "NCBITaxon:4932#"] {
            assert!(request(TAXA, q).is_none());
        }
        let url = request(TAXA, "baker's yeast").unwrap();
        assert!(url.starts_with(
            "https://www.ebi.ac.uk/ols4/api/search?q=baker%27s+yeast&ontology=ncbitaxon&"
        ));
        assert!(url.contains("&local=true&"));
        let row = json!({"obo_id":"NCBITaxon:4932","ontology_name":"ncbitaxon","type":"class",
            "short_form":"NCBITaxon_4932","iri":"http://purl.obolibrary.org/obo/NCBITaxon_4932",
            "exact_synonyms":["baker's yeast"],"label":"Saccharomyces cerevisiae"});
        let hit = &parse(TAXA, "baker's yeast", &docs(vec![row.clone()])).unwrap()[0];
        assert_eq!(hit.meta["match_kind"], "exact_synonym");
        assert_eq!(hit.meta["obo_id"], "NCBITaxon:4932");
        for (status, changed) in [(200, true), (302, false), (503, false), (200, false)] {
            let mut called = false;
            let result = super::super::search(TAXA, "ncbitaxon_4932", 1, async |u| {
                called = true;
                assert!(u.contains("q=NCBITaxon%3A4932&"));
                Ok(FetchedBody {
                    final_url: if changed {
                        "https://example.org/".into()
                    } else {
                        u
                    },
                    status,
                    content_type: "application/json".into(),
                    bytes: docs(vec![row.clone()]).to_string().into_bytes(),
                })
            })
            .await;
            assert!(called);
            if status == 200 && !changed {
                assert_eq!(result.unwrap()[0].meta["obo_id"], "NCBITaxon:4932");
            } else {
                assert!(result.is_err());
            }
        }
    }
}
