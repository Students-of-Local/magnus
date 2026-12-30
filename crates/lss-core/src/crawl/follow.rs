//! User-directed public HTML navigation. No browser state or page-supplied form data.
use super::markdown::passive::{MAX_BYTES, blocks};
use crate::config::NetworkConfig;
use crate::error::{LssError, Result};
use crate::http::{FetchedBody, build_client, fetch_bounded};
use crate::security::{UNTRUSTED_DATA_NOTICE, validate_url_syntax};
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, io::Read, time::Duration};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    url: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Step {
    Link {
        link: String,
    },
    Form {
        form: String,
        fields: Vec<(String, String)>,
    },
}

fn error(message: &str) -> LssError {
    LssError::Config(format!("follow: {message}"))
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    items.next().filter(|_| items.next().is_none())
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("static CSS")
}

fn visible(el: ElementRef<'_>) -> bool {
    std::iter::once(el)
        .chain(el.ancestors().filter_map(ElementRef::wrap))
        .all(|n| {
            !matches!(
                n.value().name(),
                "template" | "noscript" | "script" | "style" | "datalist"
            ) && n.attr("hidden").is_none()
                && n.attr("inert").is_none()
                && !n
                    .attr("aria-hidden")
                    .is_some_and(|a| a.trim().eq_ignore_ascii_case("true"))
        })
}

// Disabled controls do not submit values. A link remains navigable even in a disabled fieldset.
fn enabled(el: ElementRef<'_>) -> bool {
    visible(el)
        && el.attr("disabled").is_none()
        && !el.ancestors().filter_map(ElementRef::wrap).any(|n| {
            matches!(n.value().name(), "optgroup" | "fieldset" | "select")
                && n.attr("disabled").is_some()
        })
}

fn search(doc: &Html, base: &Url, id: &str, fields: &[(String, String)]) -> Option<Url> {
    if doc.select(&selector("[form]")).next().is_some() {
        return None;
    }
    let form = unique(
        doc.select(&selector("[id]"))
            .filter(|n| n.attr("id") == Some(id)),
    )?;
    if form.value().name() != "form"
        || !visible(form)
        || !form
            .attr("method")
            .unwrap_or("get")
            .eq_ignore_ascii_case("get")
    {
        return None;
    }
    let mut url = base.join(form.attr("action").unwrap_or("")).ok()?;
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let mut names = HashSet::new();
    for control in form.select(&selector(
        "input,select,textarea,button,object,keygen,output",
    )) {
        if !enabled(control) {
            return None;
        }
        let kind = control
            .attr("type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if control.attr("name").is_none()
            && (matches!(control.value().name(), "input" | "button") && kind == "submit"
                || control.value().name() == "button" && kind.is_empty())
            && control.attr("formaction").is_none()
            && control.attr("formmethod").is_none()
        {
            continue;
        }
        let name = control.attr("name")?;
        if name.trim().is_empty()
            || !names.insert(name)
            || control.attr("readonly").is_some()
            || control.attr("dirname").is_some()
        {
            return None;
        }
        let (_, value) = unique(fields.iter().filter(|(k, _)| k == name))?;
        match control.value().name() {
            "input" if matches!(kind.as_str(), "" | "text" | "search") => (),
            "select" if control.attr("multiple").is_none() => {
                let option = unique(
                    control
                        .select(&selector("option"))
                        .filter(|o| o.attr("value") == Some(value.as_str())),
                )?;
                if !enabled(option) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if names.len() != fields.len() {
        return None;
    }
    url.query_pairs_mut().extend_pairs(fields);
    Some(url)
}

fn next(html: &str, base: &Url, step: &Step) -> Option<Url> {
    let doc = Html::parse_document(html);
    if doc.select(&selector("base")).next().is_some() {
        return None;
    }
    let url = match step {
        Step::Link { link } => {
            if link.trim().is_empty() {
                return None;
            }
            let mut found = None;
            for node in doc.select(&selector("a[href]")).filter(|n| visible(*n)) {
                let label = blocks(&node.html())?.join(" ");
                if label.split_whitespace().eq(link.split_whitespace())
                    && found.replace(node).is_some()
                {
                    return None;
                }
            }
            let node = found?;
            let href = node.attr("href")?;
            let reference = href.trim_matches(|c: char| c <= ' ');
            if reference.is_empty() || reference.starts_with('#') || node.attr("download").is_some()
            {
                return None;
            }
            base.join(href).ok()?
        }
        Step::Form { form, fields } => search(&doc, base, form, fields)?,
    };
    (url.origin() == base.origin() && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

async fn walk<F: Future<Output = Result<FetchedBody>>>(
    plan: Plan,
    mut fetch: impl FnMut(String) -> F,
) -> Result<Value> {
    let mut url = validate_url_syntax(&plan.url, false).map_err(|_| error("invalid seed"))?;
    if !(1..=6).contains(&plan.steps.len())
        || url.scheme() != "https"
        || crate::http::read_targets(std::iter::once(&url.to_string())).is_empty()
    {
        return Err(error("expected HTTPS and 1 to 6 steps"));
    }
    let mut urls = Vec::new();
    for step in plan.steps.iter().map(Some).chain([None]) {
        url.set_fragment(None);
        if url.as_str().len() > 8192 || urls.iter().any(|u: &String| u == url.as_str()) {
            return Err(error("loop or long URL"));
        }
        let response = fetch(url.to_string())
            .await
            .map_err(|_| error("request failed"))?;
        if response.status != 200
            || response.final_url != url.as_str()
            || response.bytes.len() >= MAX_BYTES
            || !response
                .content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/html")
        {
            return Err(error("expected a complete HTML page"));
        }
        urls.push(url.to_string());
        let html = std::str::from_utf8(&response.bytes).map_err(|_| error("expected UTF-8"))?;
        let text = blocks(html).ok_or_else(|| error("unsupported HTML"))?;
        if let Some(step) = step {
            url = next(html, &url, step).ok_or_else(|| {
                error(&format!(
                    "step {} missing, ambiguous or unsupported",
                    urls.len()
                ))
            })?;
        } else {
            let text = text.join("\n");
            let mut chars = text.chars();
            let excerpt: String = chars.by_ref().take(8000).collect();
            return Ok(
                json!({"urls":urls,"text":excerpt,"clipped":chars.next().is_some(),"notice":UNTRUSTED_DATA_NOTICE}),
            );
        }
    }
    unreachable!()
}

fn parse(data: &[u8]) -> Result<Plan> {
    // Serde structs may also decode positional sequences. Check shape separately,
    // then decode the original bytes so duplicate keys still fail.
    let invalid = || error("invalid JSON plan");
    let shape: Value = serde_json::from_slice(data).map_err(|_| invalid())?;
    if !shape
        .get("steps")
        .and_then(Value::as_array)
        .is_some_and(|v| v.iter().all(Value::is_object))
    {
        return Err(invalid());
    }
    let plan: Plan = serde_json::from_slice(data).map_err(|_| invalid())?;
    for step in &plan.steps {
        match step {
            Step::Link { link } if link.trim().is_empty() => return Err(invalid()),
            Step::Form { form, fields } => {
                let mut seen = HashSet::new();
                if form.trim().is_empty()
                    || !(1..=32).contains(&fields.len())
                    || fields
                        .iter()
                        .any(|(name, _)| name.trim().is_empty() || !seen.insert(name))
                {
                    return Err(invalid());
                }
            }
            _ => (),
        }
    }
    Ok(plan)
}

fn navigation_network(network: &NetworkConfig) -> NetworkConfig {
    let mut net = network.clone();
    net.allow_private_urls = false;
    net.max_redirects = 0;
    net.max_body_bytes = net.max_body_bytes.min(MAX_BYTES);
    net
}

pub async fn run(network: &NetworkConfig, input: impl Read) -> Result<Value> {
    if network.private_mode {
        return Err(error("public mode only"));
    }
    let mut data = Vec::new();
    input
        .take(16385)
        .read_to_end(&mut data)
        .map_err(|_| error("cannot read plan"))?;
    if data.len() > 16384 {
        return Err(error("plan exceeds 16 KiB"));
    }
    let plan = parse(&data)?;
    let net = navigation_network(network);
    let client = build_client(&net, None)?;
    let (client, net) = (&client, &net);
    tokio::time::timeout(
        Duration::from_secs(45),
        walk(plan, |u| async move {
            let body = fetch_bounded(client, &u, net, None).await?;
            if body.bytes.len() >= net.max_body_bytes {
                return Err(error("page limit"));
            }
            Ok(body)
        }),
    )
    .await
    .map_err(|_| error("navigation timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: &str = "https://catalog.example/";
    const FORM: &str = r#"<form id="find" action="/results"><input name=q type=search><select name=period><option value=d>Daily</option></select><button>Search</button></form>"#;
    fn plan() -> Plan {
        serde_json::from_value(json!({"url":START,"steps":[{"link":"Data catalog"},{"form":"find","fields":[["period","d"],["q","café & wind"]]},{"link":"Record"}]})).unwrap()
    }

    #[tokio::test]
    async fn menu_form_record() {
        let mut calls = vec![];
        let pages = [
            "<nav><a href='/search'>Data <b>catalog</b></a></nav>",
            FORM,
            "<a href='/42'>Record</a>",
            "<script>bad()</script><p>Wind readings</p>",
        ];
        let result = walk(plan(), |url| {
            let bytes = pages[calls.len()].as_bytes().to_vec();
            calls.push(url.clone());
            std::future::ready(Ok(FetchedBody {
                final_url: url,
                status: 200,
                content_type: "text/html".into(),
                bytes,
            }))
        })
        .await
        .unwrap();
        assert_eq!(
            calls,
            [
                START,
                "https://catalog.example/search",
                "https://catalog.example/results?period=d&q=caf%C3%A9+%26+wind",
                "https://catalog.example/42"
            ]
        );
        assert_eq!(result["urls"], json!(calls));
        assert_eq!(result["text"], "Wind readings");
        assert_eq!(result["clipped"], false);
    }

    #[tokio::test]
    async fn transport_stops_at_the_first_redirect() {
        use axum::{Router, response::Redirect, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new().fallback(get(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            async { Redirect::temporary("/target") }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut net = navigation_network(&NetworkConfig::default());
        assert!(!net.allow_private_urls);
        net.allow_private_urls = true; // only the loopback test server
        let client = build_client(&net, None).unwrap();
        assert!(fetch_bounded(&client, &url, &net, None).await.is_err());
        server.abort();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn stops_before_second_request() {
        for (status, html) in [
            (302, "redirect"),
            (
                200,
                "<a disabled href='/a'>Data catalog</a><a href='/b'>Data catalog</a>",
            ),
            (
                200,
                "<div disabled><a href='/a'>Data catalog</a></div><a href='/b'>Data catalog</a>",
            ),
            (
                200,
                "<fieldset disabled><a href='/a'>Data catalog</a></fieldset><a href='/b'>Data catalog</a>",
            ),
            (200, "<a href='/'>Data catalog</a>"),
            (200, "<a href='//other.example'>Data catalog</a>"),
            (
                200,
                "<a href='/a'>Data catalog</a><a href='/b'>Data catalog</a>",
            ),
        ] {
            let mut calls = vec![];
            let result = walk(plan(), |url| {
                calls.push(url.clone());
                std::future::ready(Ok(FetchedBody {
                    final_url: url,
                    status,
                    content_type: "text/html".into(),
                    bytes: html.as_bytes().to_vec(),
                }))
            })
            .await;
            assert!(result.is_err());
            assert_eq!(calls, [START]);
        }
    }

    #[test]
    fn disabled_attributes_do_not_change_menu_link_targets() {
        let base = Url::parse(START).unwrap();
        let step = Step::Link {
            link: "Catalog".into(),
        };
        for menu in [
            "<a disabled href='/a'>Catalog</a>",
            "<div disabled><a href='/a'>Catalog</a></div>",
            "<fieldset disabled><a href='/a'>Catalog</a></fieldset>",
        ] {
            assert_eq!(next(menu, &base, &step).unwrap().path(), "/a");
            let duplicate = format!("{menu}<a href='/b'>Catalog</a>");
            assert!(next(&duplicate, &base, &step).is_none());
        }
    }

    #[test]
    fn rejects_ambiguous_or_implicit_fields() {
        let base = Url::parse(START).unwrap();
        for altered in [
            FORM.replace("form id", "form method=post id"),
            FORM.replace("/results", "/results?mode=delete"),
            FORM.replace("/results", "//other.example"),
            FORM.replace("value=d", "value=x"),
            FORM.replace("value=d", "disabled value=d"),
            FORM.replace("<option", "<optgroup disabled><option")
                .replace("</option>", "</option></optgroup>"),
            FORM.replace("<input", "<fieldset disabled><input")
                .replace("<select", "</fieldset><select"),
            FORM.replace("name=q", "form=elsewhere name=q"),
            FORM.replace("type=search", "type=password"),
            FORM.replace("<button>", "<input type=hidden name=t><button>"),
            format!("{FORM}<input type=hidden form=find>"),
            format!("<base href='/bad'>{FORM}"),
            FORM.replace("name=q", "name=period"),
            FORM.replace(
                "<input name=q type=search>",
                "<datalist><input name=q></datalist>",
            ),
            FORM.replace("<select", "<datalist><select")
                .replace("</select>", "</select></datalist>"),
        ] {
            assert!(
                next(&altered, &base, &plan().steps[1]).is_none(),
                "{altered}"
            );
        }
    }

    #[test]
    fn labels_and_url_whitespace() {
        let base = Url::parse("https://catalog.example/menu/").unwrap();
        let resolve = |html: &str, link: &str| {
            next(html, &base, &Step::Link { link: link.into() }).map(|u| u.path().to_owned())
        };
        let big = format!(
            "<table>{}<tr><td><a href='/record'>Record</a></td></tr></table>",
            "<tr><td>Other</td></tr>".repeat(13000)
        );
        assert_eq!(resolve(&big, "Record").unwrap(), "/record");
        let menu = "<a href='/a'>Data<br>catalog</a><a href='/b'>Data<b>catalog</b></a>";
        assert_eq!(resolve(menu, "Data catalog").unwrap(), "/a");
        assert_eq!(resolve(menu, "Datacatalog").unwrap(), "/b");
        let hidden = "<a href='&#160;/results'>Catalog<span hidden>old</span><b inert>new</b></a>";
        assert_eq!(resolve(hidden, "Catalog").unwrap(), "/menu/%C2%A0/results");
        assert!(resolve(&format!("{hidden}<a href='/b'>Catalog</a>"), "Catalog").is_none());
    }

    #[test]
    fn plans_require_objects_and_unique_fields() {
        for raw in [
            r#"["https://catalog.example/",[{"link":"Catalog"}]]"#,
            r#"{"url":"https://catalog.example/","steps":[["Catalog"]]}"#,
            r#"{"url":"https://catalog.example/","steps":[{"form":"find","fields":[["q","a"],["q","b"]]}]}"#,
            r#"{"url":"a","url":"b","steps":[]}"#,
        ] {
            assert!(parse(raw.as_bytes()).is_err(), "{raw}");
        }
    }

    #[tokio::test]
    async fn rejects_before_navigation() {
        let mut net = NetworkConfig::default();
        for bad in [
            b"secret".to_vec(),
            br#"{"url":"https://catalog.example","steps":[{"link":"go","extra":1}]}"#.to_vec(),
        ] {
            assert!(
                !run(&net, &bad[..])
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("secret")
            );
        }
        let mut large = br#"{"url":"https://catalog.example","steps":[{"link":"go"}]}"#.to_vec();
        large.resize(16385, b' ');
        assert!(
            run(&net, &large[..])
                .await
                .unwrap_err()
                .to_string()
                .contains("16 KiB")
        );
        net.private_mode = true;
        assert!(
            run(
                &net,
                &br#"{"url":"https://catalog.example","steps":[{"link":"go"}]}"#[..]
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("public mode only")
        );
    }
}
