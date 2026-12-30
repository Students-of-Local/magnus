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

fn enabled(el: ElementRef<'_>) -> bool {
    std::iter::once(el)
        .chain(el.ancestors().filter_map(ElementRef::wrap))
        .all(|n| {
            !matches!(
                n.value().name(),
                "template" | "noscript" | "script" | "style"
            ) && n.attr("disabled").is_none()
                && n.attr("hidden").is_none()
                && n.attr("inert").is_none()
                && n.attr("aria-hidden") != Some("true")
        })
}

fn search(doc: &Html, base: &Url, id: &str, fields: &[(String, String)]) -> Option<Url> {
    if id.trim().is_empty()
        || fields.is_empty()
        || fields.len() > 32
        || doc.select(&selector("[form]")).next().is_some()
    {
        return None;
    }
    let form = unique(
        doc.select(&selector("[id]"))
            .filter(|n| n.attr("id") == Some(id)),
    )?;
    if form.value().name() != "form"
        || !enabled(form)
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
    if html.matches('<').count() > 8192 {
        return None;
    }
    let doc = Html::parse_document(html);
    if doc.select(&selector("base")).next().is_some() {
        return None;
    }
    let url = match step {
        Step::Link { link } => {
            if link.trim().is_empty() {
                return None;
            }
            let excluded =
                selector("script,style,noscript,template,[hidden],[inert],[aria-hidden=true]");
            let node = unique(doc.select(&selector("a[href]")).filter(|node| {
                enabled(*node)
                    && node.select(&excluded).next().is_none()
                    && node
                        .text()
                        .collect::<String>()
                        .split_whitespace()
                        .eq(link.split_whitespace())
            }))?;
            let href = node.attr("href")?.trim();
            if href.is_empty() || href.starts_with('#') || node.attr("download").is_some() {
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
    let plan = serde_json::from_slice(&data).map_err(|_| error("invalid JSON plan"))?;
    let mut net = network.clone();
    net.allow_private_urls = false;
    net.max_redirects = 0;
    net.max_body_bytes = net.max_body_bytes.min(MAX_BYTES);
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
        serde_json::from_value(json!({"url":START,"steps":[{"link":"Data catalog"},{"form":"find","fields":[["q","café & wind"],["period","d"]]},{"link":"Record"}]})).unwrap()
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
                "https://catalog.example/results?q=caf%C3%A9+%26+wind&period=d",
                "https://catalog.example/42"
            ]
        );
        assert_eq!(result["urls"], json!(calls));
        assert_eq!(result["text"], "Wind readings");
        assert_eq!(result["clipped"], false);
    }

    #[tokio::test]
    async fn stops_before_second_request() {
        for (status, html) in [
            (302, "redirect"),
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
    fn rejects_ambiguous_or_implicit_fields() {
        let base = Url::parse(START).unwrap();
        for altered in [
            FORM.replace("form id", "form method=post id"),
            FORM.replace("/results", "/results?mode=delete"),
            FORM.replace("/results", "//other.example"),
            FORM.replace("value=d", "value=x"),
            FORM.replace("name=q", "form=elsewhere name=q"),
            FORM.replace("type=search", "type=password"),
            FORM.replace("<button>", "<input type=hidden name=t><button>"),
            format!("{FORM}<input type=hidden form=find>"),
            format!("<base href='/bad'>{FORM}"),
            FORM.replace("name=q", "name=period"),
        ] {
            assert!(
                next(&altered, &base, &plan().steps[1]).is_none(),
                "{altered}"
            );
        }
    }

    #[tokio::test]
    async fn rejects_before_navigation() {
        let mut net = NetworkConfig::default();
        for bad in [
            vec![b' '; 16385],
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
