//! Optional historical evidence. Only an exact public page may reach the archive.
use super::{
    Config, Instant, ResolvedTransport, ScrapeOptions, ScrapeResult, Url, allow_recovery,
    build_client_with_privacy, build_scrape_result,
};
use crate::http::pace_url;
use chrono::{NaiveDateTime, Utc};
use reqwest::{Client, header};
use std::time::Duration;

pub(super) const ARCHIVE: &str = "https://web.archive.org";
const INDEX_CAP: usize = 64 * 1024;
const PAGE_CAP: usize = 8 * 1024 * 1024;

fn eligible(page: &Url) -> bool {
    let Some(name) = page.domain() else {
        return false;
    };
    name.contains('.')
        && !name.ends_with('.')
        && !matches!(
            name.rsplit('.').next(),
            Some("onion" | "local" | "internal" | "localhost" | "lan" | "home" | "arpa")
        )
        && page.port().is_none()
        && page.query().is_none()
        && page.fragment().is_none()
        && page.username().is_empty()
        && page.password().is_none()
        && !page.path().contains('*')
        && !page.path().to_lowercase().contains("%2a")
        && matches!(page.scheme(), "http" | "https")
}

pub(super) async fn page(
    target: &Url,
    route: &ResolvedTransport,
    cfg: &Config,
    opts: &ScrapeOptions,
    started: Instant,
    service: &str,
) -> Option<ScrapeResult> {
    if !allow_recovery(opts, route)
        || !eligible(target)
        || cfg.network.private_mode
        || opts.private_mode
        || opts.use_tor
    {
        return None;
    }
    // The live route may have allowed local destinations. Never share one.
    if cfg.network.allow_private_urls {
        crate::security::validate_remote_url(target.as_str(), false)
            .await
            .ok()?;
    }
    let mut net = cfg.network.clone();
    net.max_redirects = 0;
    net.allow_private_urls = false;
    let client = build_client_with_privacy(&net, route.proxy_url.as_deref(), false).ok()?;
    let mut index = Url::parse(&format!("{service}/cdx/search/cdx")).ok()?;
    index.query_pairs_mut().extend_pairs([
        ("url", target.as_str()),
        ("matchType", "exact"),
        ("output", "json"),
        ("fl", "timestamp,original,statuscode"),
        ("filter", "statuscode:200"),
        ("limit", "-1"),
    ]);
    let (_, rows) = read(&client, &index, net.max_body_bytes.min(INDEX_CAP)).await?;
    let stamp = capture(&rows, target)?;
    // Never use an untrusted CDX field as the next request's destination.
    let snapshot = Url::parse(&format!("{service}/web/{stamp}id_/{target}")).ok()?;
    let (mime, html) = read(&client, &snapshot, net.max_body_bytes.min(PAGE_CAP)).await?;
    if !matches!(mime.as_str(), "text/html" | "application/xhtml+xml") || html.trim().is_empty() {
        return None;
    }
    build_scrape_result(
        target.as_str(),
        snapshot.as_str(),
        200,
        &mime,
        &html,
        "wayback_archive_recovery",
        false,
        true,
        opts.max_markdown_chars,
        opts.include_raw_html,
        started,
    )
    .ok()
}

fn capture(rows: &str, target: &Url) -> Option<String> {
    let [header, [stamp, original, status]]: [[String; 3]; 2] = serde_json::from_str(rows).ok()?;
    if header != ["timestamp", "original", "statuscode"]
        || original != target.as_str()
        || status != "200"
        || stamp.len() != 14
        || !stamp.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let when = NaiveDateTime::parse_from_str(&stamp, "%Y%m%d%H%M%S").ok()?;
    (stamp.as_str() >= "19960101000000" && when <= Utc::now().naive_utc()).then_some(stamp)
}

async fn read(client: &Client, url: &Url, cap: usize) -> Option<(String, String)> {
    pace_url(
        url.as_str(),
        Duration::from_millis(100),
        Duration::from_secs(5),
    )
    .await
    .ok()?;
    let mut resp = client.get(url.clone()).send().await.ok()?;
    if resp.status() != reqwest::StatusCode::OK
        || resp.url() != url
        || resp.headers().contains_key(header::CONTENT_RANGE)
        || resp.headers().contains_key(header::CONTENT_ENCODING)
        || resp.content_length().is_some_and(|n| n > cap as u64)
    {
        return None;
    }
    let mime = resp
        .headers()
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if chunk.len() > cap - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some((mime, String::from_utf8(bytes).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Uri, response::Response};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    const TARGET: &str = "https://pub.example/a%20b";
    const ROWS: &str = r#"[["timestamp","original","statuscode"],["20240229030405","https://pub.example/a%20b","200"]]"#;

    #[test]
    fn require_an_exact_successful_capture_with_real_date() {
        let target = Url::parse(TARGET).unwrap();
        assert_eq!(capture(ROWS, &target).unwrap(), "20240229030405");
        for (from, to) in [
            ("https:", "http:"),
            ("pub.example", "elsewhere.example"),
            ("%20b", "b"),
            ("200", "404"),
            ("20240229", "20230229"),
            ("030405", "03/405"),
            ("2024", "9999"),
            ("original", "title"),
            ("]]", "],[]]"),
        ] {
            assert!(capture(&ROWS.replace(from, to), &target).is_none());
        }
    }

    fn response(status: u16, body: String) -> Response {
        let chunks = futures::stream::iter([Ok::<_, std::io::Error>(body)]);
        Response::builder()
            .status(status)
            .header("content-type", "text/html; charset=UTF-8")
            .header("location", "http://archive.invalid/follow")
            .body(Body::from_stream(chunks))
            .unwrap()
    }

    #[tokio::test]
    async fn only_verified_reads_reach_the_snapshot_through_the_selected_proxy() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut route = ResolvedTransport {
            label: "proxy".into(),
            proxy_url: Some(format!("http://{}", listener.local_addr().unwrap())),
            private_mode: false,
            via_tor: false,
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        let requests = log.clone();
        let bodies = Arc::new(Mutex::new(VecDeque::new()));
        let queue = bodies.clone();
        let app = Router::new().fallback(move |uri: Uri| {
            requests.lock().unwrap().push(uri.to_string());
            let reply = queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| response(500, String::new()));
            async { reply }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut cfg = Config::default();
        cfg.network.max_body_bytes = 256;
        let opts = ScrapeOptions {
            fallback_archive: true,
            ..Default::default()
        };
        let target = Url::parse(TARGET).unwrap();
        let read = |url: Url, route: ResolvedTransport| {
            let (cfg, opts) = (&cfg, &opts);
            async move {
                page(
                    &url,
                    &route,
                    cfg,
                    opts,
                    Instant::now(),
                    "http://archive.invalid",
                )
                .await
            }
        };
        for url in [
            "http://127.0.0.1/",
            "http://machine/",
            "http://n.onion./",
            "http://x.lan/",
            "https://pub.example:8443/",
            "https://name@pub.example/",
            "https://pub.example/*",
            "https://pub.example/?q",
            "https://pub.example/#a",
        ] {
            assert!(
                read(Url::parse(url).unwrap(), route.clone())
                    .await
                    .is_none()
            );
        }
        route.private_mode = true;
        assert!(read(target.clone(), route.clone()).await.is_none());
        route.private_mode = false;
        assert!(log.lock().unwrap().is_empty());
        let index = || response(200, format!("{ROWS:256}"));
        let html = r#"<p>Historical evidence</p><a href="/reports/data.html">Data</a><a href="guide.html">Guide</a>"#;
        let mut partial = response(200, html.into());
        partial
            .headers_mut()
            .insert(header::CONTENT_RANGE, "bytes 0-8/15".parse().unwrap());
        for replies in [
            vec![response(200, ROWS.replace("pub.example", "other.example"))],
            vec![response(200, format!("{ROWS:257}"))],
            vec![response(302, String::new())],
            vec![index(), response(200, format!("{html:257}"))],
            vec![index(), partial],
            vec![index(), response(302, String::new())],
            vec![index(), response(206, html.into())],
        ] {
            let expected = replies.len();
            *bodies.lock().unwrap() = replies.into();
            assert!(read(target.clone(), route.clone()).await.is_none());
            assert_eq!(std::mem::take(&mut *log.lock().unwrap()).len(), expected);
        }
        bodies
            .lock()
            .unwrap()
            .extend([index(), response(200, format!("{html:256}"))]);
        let found = read(target, route).await.unwrap();
        server.abort();
        assert!(found.used_archive_fallback && found.untrusted_source);
        assert!(found.markdown.contains("Historical evidence"));
        assert_eq!(found.url, TARGET);
        assert!(
            found
                .links
                .iter()
                .any(|s| s == "https://pub.example/reports/data.html")
        );
        assert!(
            found
                .links
                .iter()
                .any(|s| s == "https://pub.example/guide.html")
        );
        assert!(
            found
                .markdown
                .contains("https://pub.example/reports/data.html")
        );
        let calls = log.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].starts_with(
            "http://archive.invalid/cdx/search/cdx?url=https%3A%2F%2Fpub.example%2Fa%2520b&"
        ));
        assert_eq!(
            calls[1],
            format!("http://archive.invalid/web/20240229030405id_/{TARGET}")
        );
        assert_eq!(found.final_url, calls[1]);
    }
}
