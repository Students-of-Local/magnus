//! One public catalog per request. Construct citations from verified identifiers.
use super::{SearchHit, Url, Value, clean, hit, json};
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};

const WHO: &str = "builtin:who";
const CDC: &str = "builtin:cdc";
const CHEM: &str = "builtin:pubchem";
const GHO: &str = "https://ghoapi.azureedge.net/api";

pub(crate) fn selected(s: &str) -> bool {
    [WHO, CDC, CHEM].iter().any(|p| s.starts_with(p))
}

pub(super) async fn reserve(source: &str) {
    if source == CHEM {
        static LAST: Mutex<Option<Instant>> = Mutex::const_new(None);
        let mut last = LAST.lock().await;
        if let Some(t) = *last {
            tokio::time::sleep_until(t + Duration::from_millis(260)).await;
        }
        *last = Some(Instant::now());
    }
}

fn code(s: &str) -> bool {
    s.len() <= 80
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn cid(q: &str) -> Option<u64> {
    let id = q.split_whitespace().last()?;
    let n: u64 = id.parse().ok()?;
    (n > 0 && n <= u32::MAX.into() && id == n.to_string()).then_some(n)
}

fn text(s: &str, max: usize) -> Option<&str> {
    (!s.is_empty() && s.len() <= max && !s.chars().any(char::is_control) && clean(s, max) == s)
        .then_some(s)
}

fn observation(q: &str) -> Option<(&str, &str, u64)> {
    if q.starts_with("topic ") {
        return None;
    }
    let mut it = q.split_whitespace();
    let (id, country, year) = (it.next()?, it.next()?, it.next()?);
    (it.next().is_none()
        && code(id)
        && !id.eq_ignore_ascii_case("Indicator")
        && country.len() == 3
        && country.bytes().all(|c| c.is_ascii_uppercase())
        && year.len() == 4
        && !year.starts_with('0')
        && year.bytes().all(|c| c.is_ascii_digit()))
    .then_some((id, country, year.parse().ok()?))
}

pub(super) fn request(source: &str, q: &str) -> Option<String> {
    text(q, 160)?;
    let first = q.split_whitespace().next()?;
    let plain = q.chars().any(char::is_alphanumeric)
        && q.chars()
            .all(|c| c.is_alphanumeric() || " .,_()-".contains(c));
    match source {
        WHO => {
            if let Some((id, cc, year)) = observation(q) {
                let mut url = Url::parse(&format!("{GHO}/{id}")).ok()?;
                url.query_pairs_mut()
                    .append_pair(
                        "$filter",
                        &format!("SpatialDim eq '{cc}' and TimeDim eq {year}"),
                    )
                    .append_pair("$top", "25");
                return Some(url.into());
            }
            // Scan the entire selector, including displaced or non-ASCII years.
            // Ordinary acronym topics and vitamin names like D3 still work.
            let selector = first.contains('_')
                || first.chars().any(char::is_numeric)
                || q.split_whitespace().skip(1).enumerate().any(|(i, word)| {
                    let vitamin = i == 0
                        && first.eq_ignore_ascii_case("vitamin")
                        && word.starts_with(|c: char| c.is_ascii_alphabetic())
                        && word.len() > 1
                        && word[1..].bytes().all(|b| b.is_ascii_digit());
                    !word.chars().any(char::is_alphanumeric)
                        || word.eq_ignore_ascii_case("yyyy")
                        || (!vitamin && word.chars().any(char::is_numeric))
                });
            if !plain || (first != q && !q.starts_with("topic ") && selector) {
                return None;
            }
            Some(format!("{GHO}/Indicator"))
        }
        CDC if plain => {
            let mut url = Url::parse("https://api.us.socrata.com/api/catalog/v1").ok()?;
            url.query_pairs_mut()
                .append_pair("domains", "data.cdc.gov")
                .append_pair("search_context", "data.cdc.gov")
                .append_pair("only", "datasets")
                .append_pair("q", q)
                .append_pair("limit", "12");
            Some(url.into())
        }
        CHEM => {
            let mut url = Url::parse("https://pubchem.ncbi.nlm.nih.gov/rest/pug/compound/").ok()?;
            let mut path = url.path_segments_mut().ok()?;
            path.pop_if_empty();
            if first.eq_ignore_ascii_case("cid") {
                if q.split_whitespace().count() != 2 {
                    return None;
                }
                path.push("cid").push(&cid(q)?.to_string());
            } else if plain
                && q.chars().any(char::is_alphabetic)
                && !q.split(|c: char| !c.is_alphanumeric()).any(|word| {
                    word.get(..3).is_some_and(|prefix| {
                        prefix.eq_ignore_ascii_case("cid")
                            && !word[3..].starts_with(char::is_alphabetic)
                    })
                })
            {
                path.push("name").push(q);
            } else {
                return None;
            }
            path.extend([
                "property",
                "Title,MolecularFormula,MolecularWeight,InChIKey",
                "JSON",
            ]);
            drop(path);
            Some(url.into())
        }
        _ => None,
    }
}

fn indicators(q: &str, rows: &[Value]) -> Option<Vec<SearchHit>> {
    let topic = q.strip_prefix("topic ");
    let q = topic.unwrap_or(q);
    let mut exact = None;
    let terms: Vec<_> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut codes = std::collections::HashSet::new();
    let mut matches = Vec::new();
    for r in rows {
        let id = r["IndicatorCode"].as_str()?;
        if !code(id) || !codes.insert(id.to_ascii_lowercase()) {
            return None;
        }
        let title = text(r["IndicatorName"].as_str()?, 8192)?;
        if title.trim().is_empty() {
            return None;
        }
        let name = title.to_lowercase();
        let by_id = topic.is_none() && id.eq_ignore_ascii_case(q);
        if by_id
            || ((topic.is_some() || !q.contains('_'))
                && !terms.is_empty()
                && terms.iter().all(|t| super::super::contains_term(&name, t)))
        {
            let mut h = hit(
                WHO,
                "indicator",
                title,
                format!("{GHO}/{id}"),
                &format!("WHO indicator {id}. Check the definition and reporting units."),
            )?;
            h.meta.insert("indicator".into(), json!(id));
            h.meta.insert("indicator_name".into(), json!(title));
            if by_id {
                if exact.replace(h).is_some() {
                    return None;
                }
            } else {
                matches.push(h);
            }
        }
    }
    if let Some(h) = exact {
        return Some(vec![h]);
    }
    matches.sort_by_key(|h| (!h.title.eq_ignore_ascii_case(q), h.title.len()));
    Some(matches)
}

fn observed(r: &Value, id: &str, cc: &str, year: u64) -> Option<SearchHit> {
    if r["IndicatorCode"] != id
        || r["SpatialDimType"] != "COUNTRY"
        || r["SpatialDim"] != cc
        || r["TimeDimType"] != "YEAR"
        || r["TimeDim"] != year
    {
        return None;
    }
    let row = r["Id"].as_u64()?;
    let value = text(r["Value"].as_str()?, 180)?;
    let mut dims = Vec::new();
    for key in ["Dim1", "Dim2", "Dim3", "DataSourceDim"] {
        let kind = &r[format!("{key}Type")];
        if !r[key].is_null() || !kind.is_null() {
            dims.push(format!(
                "{}={}",
                text(kind.as_str()?, 60)?,
                text(r[key].as_str()?, 80)?
            ));
        }
    }
    let mut h = hit(
        WHO,
        "observation",
        &format!("{id} {cc} {year} {}", dims.join(", ")),
        format!("{GHO}/{id}?%24filter=Id%20eq%20{row}"),
        &format!("WHO reported {value}. Sample only. Verify units and subgroup definitions."),
    )?;
    for key in ["Low", "High"] {
        if !r[key].is_null() {
            let bound = r[key].as_number()?;
            h.snippet.push_str(&format!(" {key} {bound}."));
            h.meta.insert(key.to_lowercase(), r[key].clone());
        }
    }
    h.meta.extend([
        ("indicator".into(), json!(id)),
        ("country".into(), json!(cc)),
        ("year".into(), json!(year)),
        ("dimensions".into(), json!(dims)),
        ("reported".into(), json!(value)),
        ("sample".into(), json!(true)),
    ]);
    Some(h)
}

fn dataset(r: &Value) -> Option<SearchHit> {
    let item = &r["resource"];
    let id = item["id"].as_str()?;
    if r["metadata"]["domain"] != "data.cdc.gov"
        || item["type"] != "dataset"
        || id.len() != 9
        || !id.bytes().enumerate().all(|(i, c)| {
            if i == 4 {
                c == b'-'
            } else {
                c.is_ascii_lowercase() || c.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let mut h = hit(
        CDC,
        "dataset",
        item["name"].as_str()?,
        format!("https://data.cdc.gov/d/{id}"),
        &format!(
            "CDC catalog sample. {}",
            item["description"].as_str().unwrap_or("")
        ),
    )?;
    h.meta.insert("sample".into(), json!(true));
    h.meta.insert("dataset_id".into(), json!(id));
    h.meta.insert(
        "schema_url".into(),
        json!(format!("https://data.cdc.gov/api/views/{id}.json")),
    );
    h.meta.insert(
        "data_url".into(),
        json!(format!("https://data.cdc.gov/resource/{id}.json")),
    );
    if let Some(t) = item["data_updated_at"].as_str() {
        h.meta.insert(
            "data_updated_at".into(),
            json!(chrono::DateTime::parse_from_rfc3339(t).ok()?.to_rfc3339()),
        );
    }
    Some(h)
}

fn compound(r: &Value, exact: Option<u64>) -> Option<SearchHit> {
    let id = r["CID"].as_u64()?;
    if id == 0 || id > u32::MAX.into() || exact.is_some_and(|n| n != id) {
        return None;
    }
    let formula = text(r["MolecularFormula"].as_str()?, 128)?;
    let weight = text(r["MolecularWeight"].as_str()?, 40)?;
    let key = text(r["InChIKey"].as_str()?, 27)?;
    let mass = weight.parse::<f64>().ok()?;
    if !mass.is_finite()
        || mass <= 0.0
        || key.len() != 27
        || !key.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 14 | 25) {
                c == b'-'
            } else {
                c.is_ascii_uppercase()
            }
        })
    {
        return None;
    }
    let mut h = hit(
        CHEM,
        "compound",
        r["Title"].as_str()?,
        format!("https://pubchem.ncbi.nlm.nih.gov/compound/{id}"),
        &format!(
            "PubChem {}CID {id}. Formula {formula}. Molecular weight {weight}. InChIKey {key}.",
            if exact.is_none() { "candidate, " } else { "" }
        ),
    )?;
    h.meta.extend([
        ("cid".into(), json!(id)),
        ("formula".into(), json!(formula)),
        ("molecular_weight".into(), json!(weight)),
        ("inchikey".into(), json!(key)),
        ("candidate".into(), json!(exact.is_none())),
    ]);
    Some(h)
}

// Identical citation URLs cannot identify two distinct records in the same sample.
fn unique_hits(
    rows: &[Value],
    mut convert: impl FnMut(&Value) -> Option<SearchHit>,
) -> Option<Vec<SearchHit>> {
    let mut citations = std::collections::HashSet::new();
    rows.iter()
        .map(|row| {
            let h = convert(row)?;
            citations.insert(h.url.clone()).then_some(h)
        })
        .collect()
}

pub(super) fn parse(source: &str, q: &str, body: &[u8]) -> Option<Vec<SearchHit>> {
    if body.len() > 1_000_000 {
        return None;
    }
    let d: Value = serde_json::from_slice(body).ok()?;
    if !d["error"].is_null() {
        return None;
    }
    match source {
        WHO => {
            let rows = d["value"].as_array()?;
            if let Some((id, cc, yr)) = observation(q) {
                let more = match d.get("@odata.nextLink") {
                    None => false,
                    Some(Value::String(link)) if !link.trim().is_empty() => true,
                    _ => return None,
                };
                if rows.len() > 25 || (more && rows.len() < 25) {
                    return None;
                }
                if let Some(count) = d.get("@odata.count") {
                    let total = count.as_u64()?;
                    if rows.len() != total.min(25) as usize || (more && total <= 25) {
                        return None;
                    }
                }
                unique_hits(rows, |r| observed(r, id, cc, yr))
            } else {
                if d.get("@odata.nextLink").is_some()
                    || rows.len() > 10000
                    || d.get("@odata.count")
                        .is_some_and(|v| v.as_u64() != Some(rows.len() as u64))
                {
                    return None;
                }
                indicators(q, rows)
            }
        }
        CDC => {
            let rows = d["results"].as_array()?;
            let count = d["resultSetSize"].as_u64()?;
            if rows.len() != count.min(12) as usize {
                return None;
            }
            unique_hits(rows, dataset)
        }
        CHEM => {
            let rows = d["PropertyTable"]["Properties"].as_array()?;
            let exact = if q.split_whitespace().next()?.eq_ignore_ascii_case("cid") {
                Some(cid(q)?)
            } else {
                None
            };
            if rows.len() > 50 || (exact.is_some() && rows.len() != 1) {
                return None;
            }
            unique_hits(rows, |r| compound(r, exact))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FetchedBody, plan, search};
    use super::*;

    #[test]
    fn validate_before_fetch() {
        for (src, q) in [
            (WHO, "DTP3 usa 2019"),
            (WHO, "WHOSIS_000001 CAN"),
            (WHO, "WHOSIS_000001 CAN 0000"),
            (WHO, "WHOSIS_000001 US 2020"),
            (WHO, "../CAN CAN 2019"),
            (CDC, "q&domains=evil"),
            (CHEM, "water CID 2519"),
            (CHEM, "water CID 0"),
            (CHEM, "water CID 962 CID 2519"),
            (CHEM, "water cid2519"),
            (CHEM, "CID 0"),
            (CHEM, "CID 02"),
            (CHEM, "CID 42,43"),
            (CHEM, "CID 4294967296"),
            (CHEM, "CID2519"),
            (CHEM, "/name/abc"),
            ("builtin:whoever", "topic"),
        ] {
            assert!(plan(&[src.into()], q).is_err(), "{q}");
        }
        assert!(plan(&[WHO.into(), CDC.into()], "topic").is_err());
        assert!(request(CDC, &"a".repeat(161)).is_none());
        assert_eq!(
            request(WHO, "birth expectancy").unwrap(),
            format!("{GHO}/Indicator")
        );
        assert!(request(WHO, "anc4 CAN 2019").unwrap().contains("/anc4?"));
        assert!(
            request(CHEM, "citric acid")
                .unwrap()
                .contains("/name/citric%20acid/")
        );
        assert!(
            request(CDC, "survey")
                .unwrap()
                .contains("domains=data.cdc.gov&")
        );
    }

    #[test]
    fn check_catalog_and_observation_scope() {
        let data=br#"{"value":[{"IndicatorCode":"TEST_1","IndicatorName":"Life expectancy at birth (years)"}]}"#;
        for q in ["birth expectancy", "TEST_1"] {
            assert_eq!(parse(WHO, q, data).unwrap()[0].meta["indicator"], "TEST_1");
        }
        assert!(parse(WHO, "birth income", data).unwrap().is_empty());
        assert!(parse(WHO, "birth", br#"{"value":[],"@odata.nextLink":"next"}"#).is_none());
        let mut row = json!({"Id":77,"IndicatorCode":"TEST_1","SpatialDim":"CAN","SpatialDimType":"COUNTRY","TimeDimType":"YEAR","TimeDim":2019,"Dim1":"A","Dim1Type":"SEX","Dim2":"B","Dim2Type":"AGE","Value":"42 [41-43]"});
        let lookup = |r: &Value| {
            parse(
                WHO,
                "TEST_1 CAN 2019",
                json!({"value":[r]}).to_string().as_bytes(),
            )
        };
        let hits = lookup(&row).unwrap();
        assert_eq!(hits[0].meta["dimensions"], json!(["SEX=A", "AGE=B"]));
        assert_eq!(hits[0].meta["reported"], "42 [41-43]");
        assert_eq!(hits[0].meta["sample"], true);
        assert!(hits[0].url.ends_with("Id%20eq%2077"));
        for (key, value) in [
            ("SpatialDim", json!("USA")),
            ("IndicatorCode", json!("TEST_2")),
            ("SpatialDimType", json!("REGION")),
            ("TimeDim", json!(2020)),
            ("Dim1Type", Value::Null),
        ] {
            let old = row[key].take();
            row[key] = value;
            assert!(lookup(&row).is_none());
            row[key] = old;
        }
    }

    #[tokio::test]
    async fn catalog_links_never_use_supplied_destinations() {
        let mut r = json!({"resource":{"id":"abcd-1234","name":"Survey","type":"dataset","data_updated_at":"2020-05-02T12:00:00Z"},"metadata":{"domain":"data.cdc.gov"},"permalink":"https://example.org/"});
        let h = dataset(&r).unwrap();
        assert_eq!(h.url, "https://data.cdc.gov/d/abcd-1234");
        assert_eq!(
            h.meta["data_url"],
            "https://data.cdc.gov/resource/abcd-1234.json"
        );
        assert_eq!(h.meta["sample"], true);
        r["resource"]["type"] = json!("chart");
        assert!(dataset(&r).is_none());
        r["resource"]["type"] = json!("dataset");
        r["metadata"]["domain"] = json!("other");
        assert!(dataset(&r).is_none());
        r["metadata"]["domain"] = json!("data.cdc.gov");
        r["resource"]["id"] = json!("../x-1234");
        assert!(dataset(&r).is_none());
        assert!(
            search(CDC, "survey", 2, async |_| Ok(FetchedBody {
                status: 200,
                final_url: "https://example.org/".into(),
                content_type: "application/json".into(),
                bytes: br#"{"resultSetSize":0,"results":[]}"#.to_vec()
            }))
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn simultaneous_lookups_share_one_pacing_window() {
        let calls = std::cell::RefCell::new(Vec::new());
        futures::future::join_all((0..5).map(|_| {
            search(CHEM, "water", 1, async |url| {
                calls.borrow_mut().push(Instant::now());
                Ok(FetchedBody {
                    final_url: url,
                    status: 200,
                    content_type: "application/json".into(),
                    bytes: br#"{"PropertyTable":{"Properties":[]}}"#.to_vec(),
                })
            })
        }))
        .await;
        let times = calls.into_inner();
        assert_eq!(times.len(), 5);
        assert!(times[4].duration_since(times[0]) >= Duration::from_secs(1));
    }

    #[tokio::test]
    async fn failures_are_not_empty_results() {
        assert!(
            search(WHO, "birth", 5, async |_| Err(
                super::super::LssError::Upstream {
                    provider: WHO.into(),
                    message: "timeout".into()
                }
            ))
            .await
            .is_err()
        );
        let q = "topic DTP3 coverage";
        assert!(plan(&[WHO.into()], q).is_ok());
        let bytes =
            br#"{"value":[{"IndicatorCode":"TEST_1","IndicatorName":"Reported DTP3 coverage"}]}"#;
        assert_eq!(parse(WHO, q, bytes).unwrap().len(), 1);
    }

    #[test]
    fn indicator_words_are_not_substrings() {
        let sample = json!({"IndicatorCode":"X", "IndicatorName":"Female mortality among women in Spain under 50"});
        for q in [
            "male mortality",
            "men",
            "pain",
            "topic mortality under 5",
            "topic ---",
        ] {
            assert!(
                indicators(q, std::slice::from_ref(&sample))
                    .unwrap()
                    .is_empty(),
                "{q}"
            );
        }
        assert_eq!(indicators("WOMEN, mortality", &[sample]).unwrap().len(), 1);
    }

    #[test]
    fn indicator_codes_are_unique_across_the_whole_page() {
        let a = json!({"IndicatorCode":"TEST_1", "IndicatorName":"Life expectancy (years)"});
        let b = json!({"IndicatorCode":"test_1", "IndicatorName":"Life expectancy (months)"});
        assert!(indicators("topic years", &[a, b]).is_none());
    }

    #[test]
    fn indicator_units_survive_display_truncation() {
        let title = format!("{} (months)", "Life expectancy ".repeat(30));
        let row = json!({"IndicatorCode":"TEST_1", "IndicatorName":title});
        let hits = indicators("months", &[row]).unwrap();
        assert_eq!(hits[0].meta["indicator_name"], title);
    }

    #[test]
    fn validate_complete_index_even_after_an_exact_code() {
        let a = json!({"IndicatorCode":"DTP3","IndicatorName":"DTP3 coverage"});
        let b = json!({"IndicatorCode":"DTP3_2","IndicatorName":"Regional DTP3 coverage"});
        let topic = |q: &str, rows: Value, count: Value| {
            parse(
                WHO,
                q,
                json!({"value":rows,"@odata.count":count})
                    .to_string()
                    .as_bytes(),
            )
        };
        assert_eq!(
            topic("topic DTP3", json!([a, b]), json!(2)).unwrap().len(),
            2
        );
        assert_eq!(topic("DTP3", json!([a, b]), json!(2)).unwrap().len(), 1);
        for count in [json!(2), json!(0), json!("1"), json!(-1), json!(null)] {
            assert!(topic("missing", json!([a]), count).is_none());
        }
        for rows in [json!([a, {}]), json!([{}, a]), json!([a, a])] {
            assert!(topic("DTP3", rows, json!(2)).is_none());
        }
    }

    #[test]
    fn retain_separate_reported_bounds_without_inventing_missing_ones() {
        let row = json!({"Id":77,"IndicatorCode":"TEST_1","SpatialDim":"CAN","SpatialDimType":"COUNTRY","TimeDimType":"YEAR","TimeDim":2019,"Value":"42","Low":41,"High":43});
        let hits = parse(
            WHO,
            "TEST_1 CAN 2019",
            json!({"value":[row]}).to_string().as_bytes(),
        )
        .unwrap();
        assert_eq!(hits[0].meta["reported"], "42");
        assert_eq!(hits[0].meta["low"], 41);
        assert_eq!(hits[0].meta["high"], 43);
        assert!(hits[0].snippet.contains("Low 41") && hits[0].snippet.contains("High 43"));
    }

    #[test]
    fn observation_page_requires_consistent_counts_and_unique_citations() {
        let row = |id| json!({"Id":id,"IndicatorCode":"abc","SpatialDim":"CAN","SpatialDimType":"COUNTRY","TimeDimType":"YEAR","TimeDim":2019,"Value":"42"});
        let lookup = |rows: Vec<Value>, count: Value| {
            parse(
                WHO,
                "abc CAN 2019",
                json!({"value":rows, "@odata.count":count})
                    .to_string()
                    .as_bytes(),
            )
        };
        for count in [json!(3), json!(-1), json!("0"), Value::Null] {
            assert!(lookup(vec![], count).is_none());
        }
        assert!(lookup(vec![], json!(0)).unwrap().is_empty());
        for (size, total, ok) in [
            (2, 1, false),
            (2, 3, false),
            (2, 2, true),
            (24, 26, false),
            (25, 26, true),
            (26, 26, false),
        ] {
            assert_eq!(
                lookup((0..size).map(row).collect(), json!(total)).is_some(),
                ok,
                "{size}/{total}"
            );
        }
        for link in [json!(false), json!({}), json!(""), json!("  ")] {
            let page = json!({"value": (1..=25).map(row).collect::<Vec<_>>(), "@odata.count":26, "@odata.nextLink":link});
            assert!(parse(WHO, "abc CAN 2019", page.to_string().as_bytes()).is_none());
        }
        let mut other = row(77);
        other["Value"] = json!("84");
        assert!(lookup(vec![row(77), other], json!(2)).is_none());
        assert!(
            parse(
                WHO,
                "abc CAN 2019",
                br#"{"value":[],"@odata.nextLink":"more"}"#
            )
            .is_none()
        );
    }

    #[test]
    fn catalog_sample_respects_the_requested_limit() {
        let row = |id| json!({"resource":{"id":format!("abcd-{id:04}"),"name":"Survey","type":"dataset"},"metadata":{"domain":"data.cdc.gov"}});
        for (size, total, ok) in [
            (1, 1, true),
            (12, 12, true),
            (12, 13, true),
            (11, 13, false),
            (13, 13, false),
        ] {
            let rows: Vec<_> = (0..size).map(row).collect();
            let body = json!({"results":rows,"resultSetSize":total}).to_string();
            assert_eq!(
                parse(CDC, "survey", body.as_bytes()).is_some(),
                ok,
                "{size}/{total}"
            );
        }
        let repeat = json!({"results":[row(1),row(1)],"resultSetSize":2}).to_string();
        assert!(parse(CDC, "survey", repeat.as_bytes()).is_none());
    }

    #[test]
    fn distinguish_observation_typos_from_topics() {
        assert!(request(WHO, "abc CAN 2019").unwrap().contains("/abc?"));
        for q in [
            "abc can 2019",
            "abc CA 2019",
            "abc 2019",
            "abc CAN 201x",
            "abc CAN ２０１９",
            "abc CAN ----",
            "abc CAN YYYY",
            "abc CAN - 2019",
            "abc 2019 CAN",
            "abc C AN 2019",
            "abc CAN USA 2019",
            "abc CAN -19",
            "abc CAN xx19",
            "abc CAN 2019 extra",
            "abc 123 2019",
        ] {
            assert!(plan(&[WHO.into()], q).is_err(), "{q}");
        }
        for q in [
            "new HIV infections",
            "vitamin D3 deficiency",
            "topic abc CA 2019",
            "topic HIV 2019",
            "new HIV infections in children",
        ] {
            assert_eq!(request(WHO, q).unwrap(), format!("{GHO}/Indicator"));
        }
    }

    #[test]
    fn reject_partial_or_inconsistent_catalog_pages() {
        for bad in [json!(3), json!("0"), json!(-1), json!(null)] {
            assert!(
                parse(
                    CDC,
                    "survey",
                    json!({"results":[],"resultSetSize":bad})
                        .to_string()
                        .as_bytes()
                )
                .is_none()
            );
        }
        assert!(
            parse(CDC, "survey", br#"{"resultSetSize":0,"results":[]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn malformed_lowercase_selector_does_not_retry_as_topic() {
        for q in [
            "anc4 CAN 19",
            "anc4 CA 2019",
            "anc4 CAN",
            "abc CAN 19",
            "anc4 can 2019",
        ] {
            assert!(plan(&[WHO.into()], q).is_err(), "{q}");
        }
        assert!(plan(&[WHO.into()], "topic anc4 coverage").is_ok());
    }

    #[test]
    fn names_are_candidates_and_cids_must_agree() {
        let row = |n| json!({"CID":n,"Title":"Reference","MolecularFormula":"H2O","MolecularWeight":"18.015","InChIKey":"XLYOFNOQVPJJNP-UHFFFAOYSA-N"});
        let lookup = |query: &str, rows: Vec<Value>| {
            parse(
                CHEM,
                query,
                json!({"PropertyTable":{"Properties":rows}})
                    .to_string()
                    .as_bytes(),
            )
        };
        let mut other = row(962);
        other["MolecularFormula"] = json!("CO2");
        other["InChIKey"] = json!("CURLTUGMZLYLDI-UHFFFAOYSA-N");
        assert!(lookup("water", vec![row(962), other]).is_none());
        assert_eq!(
            lookup("water", vec![row(962)]).unwrap()[0].meta["candidate"],
            true
        );
        let hits = lookup("water", vec![row(962), row(963)]).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.meta["candidate"] == true));
        assert_eq!(
            lookup("CID 962", vec![row(962)]).unwrap()[0].meta["candidate"],
            false
        );
        assert!(lookup("CID 962", vec![row(963)]).is_none());
        assert!(lookup("CID 962", vec![row(962), row(963)]).is_none());
        assert_eq!(
            lookup("water", (1..=50).map(row).collect()).unwrap().len(),
            50
        );
        assert!(lookup("water", (1..=51).map(row).collect()).is_none());
        let mut padded =
            serde_json::to_vec(&json!({"PropertyTable":{"Properties":[row(962)]}})).unwrap();
        padded.resize(1_000_000, b' ');
        assert!(parse(CHEM, "water", &padded).is_some());
        padded.push(b' ');
        assert!(parse(CHEM, "water", &padded).is_none());
    }
}
