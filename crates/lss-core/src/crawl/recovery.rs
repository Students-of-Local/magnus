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
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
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
    let rows = body(
        open(&client, &index).await?,
        net.max_body_bytes.min(INDEX_CAP),
    )
    .await?;
    let stamp = capture(&rows, target)?;
    // Never use an untrusted CDX field as the next request's destination.
    let snapshot = Url::parse(&format!("{service}/web/{stamp}id_/{target}")).ok()?;
    let replay = open(&client, &snapshot).await?;
    let headers = replay.headers();
    verify_replay(headers, target, &stamp)?;
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    let mime = types
        .next()?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if types.next().is_some() || !matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
        return None;
    }
    let html = body(replay, net.max_body_bytes.min(PAGE_CAP)).await?;
    if html.trim().is_empty() {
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
        || &stamp[12..] >= "60"
    {
        return None;
    }
    let when = NaiveDateTime::parse_from_str(&stamp, "%Y%m%d%H%M%S").ok()?;
    (stamp.as_str() >= "19960101000000" && when <= Utc::now().naive_utc()).then_some(stamp)
}

// RFC 7089 gives a replay both a capture time and a link to its original.
// Accept a conservative subset of Link syntax. Quoted dates can contain commas.
fn verify_replay(headers: &header::HeaderMap, target: &Url, stamp: &str) -> Option<()> {
    use std::sync::LazyLock;
    static PARAM: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"^;\s*([\w.-]+)\s*=\s*(?:"([^"\\]*)"|([\w.-]+))"#).unwrap()
    });
    let when = NaiveDateTime::parse_from_str(stamp, "%Y%m%d%H%M%S").ok()?;
    let mut dates = headers.get_all("memento-datetime").iter();
    if dates.next()?.to_str().ok()? != when.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
        || dates.next().is_some()
    {
        return None;
    }
    for name in [
        "original-url",
        "x-original-url",
        "x-archive-orig-url",
        "x-archive-original-url",
    ] {
        if headers.get_all(name).iter().any(|v| v != target.as_str()) {
            return None;
        }
    }
    let mut original = false;
    for link in headers.get_all(header::LINK) {
        let mut value = link.to_str().ok()?.trim();
        loop {
            let (href, tail) = value.strip_prefix('<')?.split_once('>')?;
            if href.contains('<') {
                return None;
            }
            value = tail.trim_start();
            let mut rel = None;
            while value.starts_with(';') {
                let cap = PARAM.captures(value)?;
                if cap[1].eq_ignore_ascii_case("anchor") {
                    return None;
                }
                if cap[1].eq_ignore_ascii_case("rel") {
                    if rel.is_some() {
                        return None;
                    }
                    rel = cap.get(2).or_else(|| cap.get(3));
                }
                value = value[cap.get(0)?.end()..].trim_start();
            }
            if rel?
                .as_str()
                .split_ascii_whitespace()
                .any(|r| r.eq_ignore_ascii_case("original"))
            {
                if href != target.as_str() {
                    return None;
                }
                original = true;
            }
            if value.is_empty() {
                break;
            }
            value = value.strip_prefix(',')?.trim_start();
        }
    }
    original.then_some(())
}

async fn open(client: &Client, url: &Url) -> Option<reqwest::Response> {
    pace_url(
        url.as_str(),
        Duration::from_millis(100),
        Duration::from_secs(5),
    )
    .await
    .ok()?;
    let resp = client
        .get(url.clone())
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .ok()?;
    // Close-delimited HTTP/1 cannot distinguish successful EOF from truncation.
    let h = resp.headers();
    if matches!(
        resp.version(),
        reqwest::Version::HTTP_10 | reqwest::Version::HTTP_11
    ) {
        let mut transfer = h.get_all(header::TRANSFER_ENCODING).iter();
        if let Some(first) = transfer.next() {
            if resp.version() != reqwest::Version::HTTP_11
                || h.contains_key(header::CONTENT_LENGTH)
                || !first.as_bytes().eq_ignore_ascii_case(b"chunked")
                || transfer.next().is_some()
            {
                return None;
            }
        } else if !h.contains_key(header::CONTENT_LENGTH) || resp.content_length().is_none() {
            return None;
        }
    }
    if resp.status() != reqwest::StatusCode::OK
        || resp.url() != url
        || resp.headers().contains_key(header::CONTENT_RANGE)
        || resp.headers().contains_key(header::CONTENT_ENCODING)
    {
        return None;
    }
    Some(resp)
}

async fn body(mut resp: reqwest::Response, cap: usize) -> Option<String> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if chunk.len() > cap - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).ok()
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
            ("030405", "030460"),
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
            .header("memento-datetime", "Thu, 29 Feb 2024 03:04:05 GMT")
            .header("link", format!(r#"<{TARGET}>; rel="original", <https://archive.invalid/map>; rel="timemap"; type="application/link-format""#))
            .body(Body::from_stream(chunks))
            .unwrap()
    }

    fn interrupted(prefix: &str) -> Response {
        let mut reply = response(200, String::new());
        let start = futures::stream::once(std::future::ready(Ok(prefix.to_owned())));
        let end = futures::stream::once(async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Err(std::io::Error::other("truncated response"))
        });
        *reply.body_mut() = Body::from_stream(futures::StreamExt::chain(start, end));
        reply
    }

    #[tokio::test]
    async fn close_delimited_bodies_cannot_replace_live_evidence() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for missing_frame in [0, 1] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let route = ResolvedTransport {
                label: "proxy".into(),
                proxy_url: Some(format!("http://{}", listener.local_addr().unwrap())),
                private_mode: false,
                via_tor: false,
            };
            let served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = served.clone();
            let server = tokio::spawn(async move {
                for (i, body) in [ROWS, "<p>A complete looking prefix</p>"]
                    .into_iter()
                    .enumerate()
                {
                    let (mut conn, _) = listener.accept().await.unwrap();
                    let mut buf = [0; 4096];
                    let mut n = 0;
                    while !buf[..n].ends_with(b"\r\n\r\n") {
                        let size = conn.read(&mut buf[n..]).await.unwrap();
                        assert_ne!(size, 0);
                        n += size;
                    }
                    let length = if i == missing_frame {
                        String::new()
                    } else {
                        format!("Content-Length: {}\r\n", body.len())
                    };
                    let wire = format!(
                        "HTTP/1.1 200 OK\r\n{length}Content-Type: text/html\r\nConnection: close\r\nMemento-Datetime: Thu, 29 Feb 2024 03:04:05 GMT\r\nLink: <{TARGET}>; rel=original\r\n\r\n{body}"
                    );
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    conn.write_all(wire.as_bytes()).await.unwrap();
                }
            });
            let opts = ScrapeOptions {
                fallback_archive: true,
                ..Default::default()
            };
            let live = crate::error::LssError::Config("unavailable".into());
            let result = super::super::finish_read(
                &Url::parse(TARGET).unwrap(),
                &route,
                &Config::default(),
                &opts,
                Instant::now(),
                Err(live),
                "http://archive.invalid",
            )
            .await;
            server.abort();
            assert!(matches!(result, Err(crate::error::LssError::Config(m)) if m == "unavailable"));
            assert_eq!(
                served.load(std::sync::atomic::Ordering::SeqCst),
                missing_frame + 1
            );
        }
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
            "https://*.pub.example/",
            "https://%2a.pub.example/",
            "https://a*.pub.example/",
            "https://pub.example/%2A",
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
        let mismatch = |key: &'static str, value: &str| {
            let mut reply = response(200, html.into());
            reply.headers_mut().insert(key, value.parse().unwrap());
            reply
        };
        let mut duplicate = response(200, html.into());
        duplicate.headers_mut().append(
            "link",
            "<https://other.example/>; rel=original".parse().unwrap(),
        );
        let mut missing = response(200, html.into());
        missing.headers_mut().remove("memento-datetime");
        let mut no_link = response(200, html.into());
        no_link.headers_mut().remove(header::LINK);
        let mut stalled = mismatch("memento-datetime", "invalid");
        *stalled.body_mut() =
            Body::from_stream(futures::stream::pending::<Result<String, std::io::Error>>());
        *bodies.lock().unwrap() = [index(), stalled].into();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), read(target.clone(), route.clone()))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(std::mem::take(&mut *log.lock().unwrap()).len(), 2);
        for replies in [
            vec![index(), no_link],
            vec![
                index(),
                mismatch("link", "<https://archive.invalid/map>; rel=timemap"),
            ],
            vec![interrupted(ROWS)],
            vec![index(), interrupted(html)],
            vec![index(), missing],
            vec![index(), duplicate],
            vec![
                index(),
                mismatch("memento-datetime", "Thu, 29 Feb 2024 03:04:06 GMT"),
            ],
            vec![
                index(),
                mismatch("x-archive-orig-url", "http://elsewhere.example"),
            ],
            vec![
                index(),
                mismatch("link", r#"<https://other.example>; rel="prev ORIGINAL""#),
            ],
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
        let mut wide = cfg.clone();
        wide.network.max_body_bytes = 16 << 20;
        for (rows, page_len, expected) in [
            (65_537, None, false),
            (65_536, Some(8_388_609), false),
            (65_536, Some(8_388_608), true),
        ] {
            let mut replies = vec![response(
                200,
                format!("{ROWS}{}", " ".repeat(rows - ROWS.len())),
            )];
            if let Some(size) = page_len {
                replies.push(response(
                    200,
                    format!("{html}{}", " ".repeat(size - html.len())),
                ));
            }
            let count = replies.len();
            *bodies.lock().unwrap() = replies.into();
            let found = page(
                &target,
                &route,
                &wide,
                &opts,
                Instant::now(),
                "http://archive.invalid",
            )
            .await;
            assert_eq!(found.is_some(), expected);
            assert_eq!(std::mem::take(&mut *log.lock().unwrap()).len(), count);
        }
        // Drive the same decision used after a live request. An unavailable or
        // mismatched capture must preserve the exact kind of failure.
        use crate::{error::LssError, http::FetchedBody};
        for kind in ["transport", "gate", "missing"] {
            for (enabled, verified) in [(false, false), (true, false), (true, true)] {
                let live = match kind {
                    "transport" => Err(LssError::Config("live failure".into())),
                    _ => Ok(FetchedBody {
                        final_url: TARGET.into(),
                        status: if kind == "gate" { 200 } else { 404 },
                        content_type: "text/html".into(),
                        bytes: if kind == "gate" {
                            b"<div class=g-recaptcha></div>".to_vec()
                        } else {
                            b"<p>Live missing</p>".to_vec()
                        },
                    }),
                };
                if enabled {
                    bodies.lock().unwrap().push_back(index());
                    let replay = if verified {
                        response(200, html.into())
                    } else {
                        mismatch("memento-datetime", "Thu, 29 Feb 2024 03:05:05 GMT")
                    };
                    bodies.lock().unwrap().push_back(replay);
                }
                let options = ScrapeOptions {
                    fallback_archive: enabled,
                    ..Default::default()
                };
                let result = super::super::finish_read(
                    &target,
                    &route,
                    &cfg,
                    &options,
                    Instant::now(),
                    live,
                    "http://archive.invalid",
                )
                .await;
                assert_eq!(
                    std::mem::take(&mut *log.lock().unwrap()).len(),
                    if enabled { 2 } else { 0 }
                );
                match (verified, kind) {
                    (true, _) => assert!(result.unwrap().used_archive_fallback),
                    (_, "transport") => {
                        assert!(matches!(result, Err(LssError::Config(m)) if m == "live failure"))
                    }
                    (_, "gate") => {
                        assert!(matches!(result, Err(LssError::ChallengeBlocked { .. })))
                    }
                    _ => {
                        let live = result.unwrap();
                        assert_eq!((live.status, live.used_archive_fallback), (404, false));
                        assert!(live.markdown.contains("Live missing"));
                    }
                }
            }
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
