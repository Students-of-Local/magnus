use serde_json::json;
use std::time::Duration;
use tokio::process::Command;

use crate::config::{BrowserConfig, NetworkConfig};
use crate::crawl::urlencoding_component;
use crate::error::{LssError, Result};
use crate::http::build_client;

/// Summary of available browser escalation tiers detected on this host or configured by env/config.
#[derive(Debug, Clone)]
pub struct DetectedBrowserTier {
    pub kind: String,
    pub target: String,
}

/// Public rendering never discovers a personal browser session or the retired extension.
fn automatic_lsu(
    cfg: &BrowserConfig,
    private: bool,
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> Option<String> {
    if private || !cfg.auto_detect_local || cfg.chrome_bin.as_deref().is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    lookup("lsu").or_else(|| lookup("lsc"))
}

fn is_lsu(bin: &str) -> bool {
    let name = std::path::Path::new(bin)
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    name.eq_ignore_ascii_case("lsu")
        || name.eq_ignore_ascii_case("local-studio-use")
        || name.eq_ignore_ascii_case("lsc")
        || name.eq_ignore_ascii_case("local-studio-computer-cli")
}

fn cli_kind(bin: &str) -> &'static str {
    let _ = bin;
    "local_studio_use"
}

/// Report the first non-private renderer in the same order used by the crawler.
pub fn detect_available_browser(cfg: &BrowserConfig) -> Option<DetectedBrowserTier> {
    let tier = |kind: &str, target: &str| {
        Some(DetectedBrowserTier {
            kind: kind.into(),
            target: target.into(),
        })
    };
    if let Some(url) = cfg.browserless_url.as_deref().filter(|s| !s.is_empty()) {
        return tier("browserless_cdp", url);
    }
    if let Some(bin) = cfg
        .local_studio_browser_bin
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        return tier(cli_kind(bin), bin);
    }
    if let Some(bin) = automatic_lsu(cfg, false, find_in_path) {
        return tier("local_studio_use", &bin);
    }
    if let Some(chrome) = chromium(cfg) {
        return tier("headless_chromium", &chrome);
    }
    tier(
        "custom_renderer",
        cfg.renderer_url.as_deref().filter(|s| !s.is_empty())?,
    )
}

fn chromium(cfg: &BrowserConfig) -> Option<String> {
    cfg.chrome_bin
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            cfg.auto_detect_local
                .then(find_local_chromium_binary)
                .flatten()
        })
}

/// Find a clean headless-capable Chromium-based browser on PATH or standard OS install paths.
/// Explicitly avoids touching Helium or user-specific default profiles.
pub fn find_local_chromium_binary() -> Option<String> {
    #[allow(unused_mut)]
    let mut candidates: Vec<String> = vec![
        "chromium".into(),
        "chromium-browser".into(),
        "google-chrome-stable".into(),
        "google-chrome".into(),
        "chrome".into(),
        "brave-browser".into(),
        "brave".into(),
        "microsoft-edge".into(),
        "msedge".into(),
        "/usr/bin/chromium".into(),
        "/usr/bin/google-chrome-stable".into(),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
        "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser".into(),
    ];

    #[cfg(windows)]
    {
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(env_key) {
                let base = std::path::PathBuf::from(root);
                for rel in [
                    r"Google\Chrome\Application\chrome.exe",
                    r"Microsoft\Edge\Application\msedge.exe",
                    r"BraveSoftware\Brave-Browser\Application\brave.exe",
                ] {
                    candidates.push(base.join(rel).to_string_lossy().into_owned());
                }
            }
        }
    }

    for candidate in candidates {
        let p = std::path::Path::new(&candidate);
        if p.is_absolute() {
            if p.is_file() {
                return Some(candidate);
            }
        } else if let Some(found) = find_in_path(&candidate) {
            // Ensure symlink doesn't point at Helium personal browser.
            let resolved = std::fs::canonicalize(&found)
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !resolved.contains("helium") {
                return Some(found);
            }
        }
    }
    None
}

fn find_in_path(bin: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{bin}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

/// Try the configured service or CLI, then local rendering and the HTTP renderer.
/// Never attempts to solve CAPTCHAs or anti-bot challenges.
/// Rendering is an explicit public operation. Private reads stay in the native client.
pub async fn fetch_via_browser_escalation(
    url: &str,
    browser_cfg: &BrowserConfig,
    net: &NetworkConfig,
) -> Result<Option<(String, String)>> {
    fetch_via_browser_escalation_with_transport(url, browser_cfg, net, None, net.private_mode).await
}

pub async fn fetch_via_browser_escalation_with_transport(
    url: &str,
    browser_cfg: &BrowserConfig,
    net: &NetworkConfig,
    proxy_url: Option<&str>,
    private_mode: bool,
) -> Result<Option<(String, String)>> {
    // A browser or service can make additional connections outside the
    // caller's transport. This check also covers direct library callers.
    if private_mode || net.private_mode {
        return Err(LssError::Config(
            "rendering is unavailable on private routes. Remove --browser to read the page with native HTTP".into(),
        ));
    }
    // Callers may use the renderer directly, including on trusted local
    // networks. Authority credentials never belong in a renderer payload.
    let invalid = || {
        LssError::Config(
            "rendering requires an allowed HTTP(S) page without embedded credentials".into(),
        )
    };
    let target =
        crate::security::validate_url_syntax(url, net.allow_private_urls).map_err(|_| invalid())?;
    if !target.username().is_empty()
        || target.password().is_some()
        || target
            .host_str()
            .is_some_and(|host| host.trim_end_matches('.').ends_with(".onion"))
    {
        return Err(invalid());
    }
    let url = target.as_str();
    let direct = proxy_url.is_none();
    if let Some(raw) = proxy_url {
        // The only proxy-capable tier is local Chromium, whose command
        // line is visible to other processes. Never put credentials there.
        let valid = url::Url::parse(raw).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h")
                && raw
                    .strip_prefix(u.scheme())
                    .is_some_and(|rest| rest.starts_with("://") && !rest.starts_with(":///"))
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && matches!(u.path(), "" | "/")
                && u.query().is_none()
                && u.fragment().is_none()
        });
        if !valid || raw.contains(['@', ';', ',', '\\']) || raw.chars().any(char::is_whitespace) {
            return Err(LssError::Config(
                "local rendering requires a single proxy without credentials".into(),
            ));
        }
    }
    if direct
        && let Some(base) = browser_cfg
            .browserless_url
            .as_deref()
            .filter(|s| !s.is_empty())
    {
        let html =
            fetch_via_browserless(url, base, browser_cfg.browserless_token.as_deref(), net).await?;
        return Ok(Some((html, "browserless_cdp".to_string())));
    }

    // The CLI and HTTP renderer cannot enforce a requested proxy.
    if direct
        && let Some(bin) = browser_cfg
            .local_studio_browser_bin
            .as_deref()
            .filter(|s| !s.is_empty())
    {
        let text = fetch_via_local_studio_use(url, bin, net).await?;
        return Ok(Some((text, cli_kind(bin).to_string())));
    }

    if let Some(bin) = automatic_lsu(browser_cfg, !direct, find_in_path)
        && let Ok(html) = fetch_via_local_studio_use(url, &bin, net).await
        && !html.trim().is_empty()
    {
        return Ok(Some((html, "local_studio_use".into())));
    }

    if let Some(chrome) = chromium(browser_cfg)
        && let Ok(html) = fetch_via_headless_chromium(url, &chrome, proxy_url, net).await
        && html.len() > 200
    {
        return Ok(Some((html, "headless_chromium".to_string())));
    }

    // Tier 5: Generic HTTP renderer (e.g. Lightpanda / Splash)
    if direct
        && let Some(renderer) = browser_cfg
            .renderer_url
            .as_deref()
            .filter(|s| !s.is_empty())
    {
        let html = fetch_via_custom_renderer(url, renderer, net).await?;
        return Ok(Some((html, "custom_renderer".to_string())));
    }

    Ok(None)
}

async fn fetch_via_browserless(
    target_url: &str,
    browserless_base: &str,
    token: Option<&str>,
    net: &NetworkConfig,
) -> Result<String> {
    let mut local_net = net.clone();
    local_net.allow_private_urls = true;
    local_net.max_redirects = 0;
    let client = build_client(&local_net, None)?;

    let mut endpoint = format!("{}/content", browserless_base.trim_end_matches('/'));
    if let Some(tok) = token.filter(|s| !s.is_empty()) {
        endpoint.push_str("?token=");
        endpoint.push_str(&urlencoding_component(tok));
    }

    let payload = json!({
        "url": target_url,
        "rejectResourceTypes": ["image", "media", "font", "stylesheet"],
        "gotoOptions": {
            "waitUntil": "networkidle2",
            "timeout": (net.timeout_secs.max(10) * 1000)
        }
    });

    let request = client
        .post(&endpoint)
        .json(&payload)
        .timeout(Duration::from_secs(
            net.timeout_secs.max(15).saturating_add(5),
        ));
    renderer_body(request, "browserless", net.max_body_bytes).await
}

// Keep request URLs, query tokens and response fragments out of errors.
// Check the decoded stream even for compressed bodies without a length.
async fn renderer_body(
    request: reqwest::RequestBuilder,
    provider: &str,
    limit: usize,
) -> Result<String> {
    let fail = |message: &str| LssError::Upstream {
        provider: provider.into(),
        message: message.into(),
    };
    let mut resp = request
        .send()
        .await
        .map_err(|_| fail("renderer request failed"))?;
    if !matches!(resp.status().as_u16(), 200 | 201 | 203)
        || resp.headers().contains_key(reqwest::header::CONTENT_RANGE)
    {
        return Err(fail(&format!(
            "renderer did not return a complete page (HTTP {})",
            resp.status().as_u16()
        )));
    }
    let large = || fail("renderer response exceeds the page byte limit");
    if resp.content_length().is_some_and(|n| n > limit as u64) {
        return Err(large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| fail("incomplete renderer response"))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(large());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| fail("invalid UTF-8 in renderer response"))
}

async fn fetch_via_headless_chromium(
    target_url: &str,
    chrome_bin: &str,
    proxy_url: Option<&str>,
    net: &NetworkConfig,
) -> Result<String> {
    // Chromium needs a short profile path for its Unix socket.
    let mut builder = tempfile::Builder::new();
    builder.prefix("lss-c-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let profile = if cfg!(unix) && std::path::Path::new("/tmp").is_dir() {
        builder.tempdir_in("/tmp")
    } else {
        builder.tempdir()
    }
    .map_err(|_| LssError::Config("could not isolate renderer profile".into()))?;
    let profile_dir = profile.path();
    let mut cmd = Command::new(chrome_bin);
    #[cfg(unix)]
    {
        cmd.env("TMPDIR", profile_dir);
        cmd.env("XDG_RUNTIME_DIR", profile_dir);
    }
    cmd.args([
        "--headless=new",
        "--incognito",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-gpu",
        "--disable-extensions",
        "--disable-background-networking",
        "--disable-sync",
        "--metrics-recording-only",
        "--mute-audio",
        "--blink-settings=imagesEnabled=false",
        "--window-size=1280,900",
        "--virtual-time-budget=5500",
        "--dump-dom",
    ]);
    cmd.arg(format!("--user-data-dir={}", profile_dir.display()));
    if let Some(proxy) = proxy_url.filter(|s| !s.is_empty()) {
        // Chromium accepts socks5:// (and routes DNS through socks5 by default when proxy-server is socks5://).
        let normalized = proxy.replacen("socks5h://", "socks5://", 1);
        cmd.arg(format!("--proxy-server={normalized}"));
        // Chromium otherwise connects directly to loopback for both
        // the navigation and any subresources, even with a manual proxy.
        cmd.arg("--proxy-bypass-list=<-loopback>");
    }
    cmd.arg(target_url);
    renderer_process(
        &mut cmd,
        "headless_chromium",
        net.timeout_secs.clamp(8, 25),
        net.max_body_bytes,
    )
    .await
}

async fn renderer_process(
    command: &mut Command,
    provider: &str,
    seconds: u64,
    limit: usize,
) -> Result<String> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let fail = |detail: &str| LssError::Upstream {
        provider: provider.into(),
        message: detail.into(),
    };
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| LssError::ToolMissing {
            tool: provider.into(),
            hint: "check the configured renderer".into(),
        })?;
    let pipe = child
        .stdout
        .take()
        .ok_or_else(|| fail("missing renderer output"))?;
    let response = async {
        let mut bytes = Vec::new();
        pipe.take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| fail("incomplete renderer output"))?;
        if bytes.len() > limit {
            return Err(fail("renderer response exceeds the page byte limit"));
        }
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err(fail("renderer did not finish successfully"));
        }
        String::from_utf8(bytes).map_err(|_| fail("invalid UTF-8 in renderer output"))
    };
    tokio::time::timeout(Duration::from_secs(seconds), response)
        .await
        .map_err(|_| fail("renderer timed out"))?
}

async fn fetch_via_custom_renderer(
    target_url: &str,
    renderer_base: &str,
    net: &NetworkConfig,
) -> Result<String> {
    let mut local_net = net.clone();
    local_net.allow_private_urls = true;
    local_net.max_redirects = 0;
    let client = build_client(&local_net, None)?;

    let encoded = urlencoding_component(target_url);
    let endpoint = if renderer_base.contains("{url}") {
        renderer_base.replace("{url}", &encoded)
    } else if renderer_base.contains('?') {
        format!("{renderer_base}&url={encoded}")
    } else {
        format!("{renderer_base}?url={encoded}")
    };

    let request = client
        .get(&endpoint)
        .timeout(Duration::from_secs(net.timeout_secs.max(15)));
    renderer_body(request, "custom_renderer", net.max_body_bytes).await
}

async fn fetch_via_local_studio_use(
    target_url: &str,
    bin: &str,
    net: &NetworkConfig,
) -> Result<String> {
    let base = std::path::Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin)
        .to_ascii_lowercase();
    let mut command = Command::new(bin);
    if is_lsu(bin) {
        // The extractor expects the rendered DOM, including links, structure and metadata.
        // Keep the URL out of the script even when it contains quotes or newlines.
        let budget = net.timeout_secs.max(15).saturating_sub(2).min(3600) * 1000;
        let script = format!(
            "return await withTab(process.env.LSS_RENDER_TARGET, p => p.eval({}))",
            serde_json::to_string(include_str!("settle.js")).unwrap()
        );
        command.env("LSS_RENDER_TARGET", target_url).args([
            "repl",
            "--timeout",
            &budget.to_string(),
            "-e",
            &script,
        ]);
    } else if base == "ardia" || base == "ardia.exe" {
        command.args(["browse", target_url]);
    } else {
        command.args(["read", target_url]);
    }
    renderer_process(
        &mut command,
        "local-studio-use",
        net.timeout_secs.max(15),
        net.max_body_bytes,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn local_renderers_reject_partial_or_unbounded_output() {
        for (script, ok) in [
            ("printf view", true),
            ("printf views", false),
            ("printf view; exit 1", false),
            ("printf '\\377'", false),
        ] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            let result = renderer_process(&mut command, "fixture", 4, 4).await;
            if ok {
                assert_eq!(result.unwrap(), "view");
            } else {
                assert!(!result.unwrap_err().to_string().contains("view"));
            }
        }
    }

    #[tokio::test]
    async fn renderer_http_refuses_disclosure_redirects_and_partial_bodies() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        let bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sink = bad.local_addr().unwrap();
        let target = "https://example.org/?target-value";
        let net = NetworkConfig {
            max_body_bytes: 4,
            timeout_secs: 1,
            ..Default::default()
        };
        let recorder = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", recorder.local_addr().unwrap());
        let cfg = BrowserConfig {
            browserless_url: Some(base.clone()),
            auto_detect_local: false,
            ..Default::default()
        };
        for url in [
            "https://user:target-value@example.org/",
            "file:///target-value",
            "http://private.onion./?target-value",
            "http://user:target-value@127.0.0.1/",
        ] {
            let allowed = NetworkConfig {
                allow_private_urls: true,
                ..net.clone()
            };
            let error = tokio::time::timeout(
                Duration::from_secs(2),
                fetch_via_browser_escalation(url, &cfg, &allowed),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(matches!(error, LssError::Config(_)) && !error.to_string().contains("value"));
        }
        for (private, proxy) in [
            (true, None),
            (true, Some("socks5h://127.0.0.1:9050")),
            (false, Some("http://example:proxy-value@127.0.0.1:1")),
        ] {
            let error =
                fetch_via_browser_escalation_with_transport(target, &cfg, &net, proxy, private)
                    .await
                    .unwrap_err();
            assert!(!error.to_string().contains("value"));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(50), recorder.accept())
                .await
                .is_err()
        );

        for browserless in [false, true] {
            let cfg = BrowserConfig {
                browserless_url: browserless.then(|| base.clone()),
                browserless_token: Some("token-value".into()),
                renderer_url: Some(base.clone()),
                auto_detect_local: false,
                ..Default::default()
            };
            let proxy = Some("http://127.0.0.1:1");
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(2),
                    fetch_via_browser_escalation_with_transport(target, &cfg, &net, proxy, false)
                )
                .await
                .unwrap()
                .unwrap()
                .is_none()
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(50), recorder.accept())
                    .await
                    .is_err()
            );
            for (expected, reply) in [
                (Some("abcd"), b"203 Non-Authoritative Information\r\nContent-Length: 4\r\n\r\nabcd".to_vec()),
                (None, b"200 OK\r\nContent-Length: 1\r\n\r\n\xff".to_vec()),
                (None, b"200 OK\r\nContent-Range: bytes 0-1/4\r\nContent-Length: 2\r\n\r\nab".to_vec()),
                (
                    Some("abcd"),
                    b"200 OK\r\nContent-Length: 4\r\n\r\nabcd".to_vec(),
                ),
                (None, b"200 OK\r\nContent-Length: 5\r\n\r\nabcde".to_vec()),
                (
                    Some("abcd"),
                    b"200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n2\r\ncd\r\n0\r\n\r\n"
                        .to_vec(),
                ),
                (
                    None,
                    b"200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n"
                        .to_vec(),
                ),
                (None, b"200 OK\r\nContent-Length: 4\r\n\r\nab".to_vec()),
                (
                    None,
                    b"206 Partial Content\r\nContent-Length: 2\r\n\r\nab".to_vec(),
                ),
                (
                    None,
                    format!(
                        "307 Redirect\r\nLocation: http://{sink}/elsewhere\r\nContent-Length: 0\r\n\r\n"
                    ).into_bytes(),
                ),
            ] {
                let service = async {
                    let (stream, _) = recorder.accept().await.unwrap();
                    let mut conn = BufReader::new(stream);
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        assert!(conn.read_line(&mut line).await.unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(v) = line.to_lowercase().strip_prefix("content-length: ") {
                            length = v.trim().parse::<usize>().unwrap();
                        }
                    }
                    conn.read_exact(&mut vec![0; length]).await.unwrap();
                    conn.write_all(&[&b"HTTP/1.1 "[..], &reply].concat())
                        .await
                        .unwrap();
                };
                let reader = async {
                    fetch_via_browser_escalation(target, &cfg, &net).await.map(|page|page.unwrap().0)
                };
                let ((), result) = tokio::time::timeout(Duration::from_secs(4), async {
                    tokio::join!(service, reader)
                })
                .await
                .unwrap();
                match expected {
                    Some(text) => assert_eq!(result.unwrap(), text),
                    None => {
                        let message = result.unwrap_err().to_string();
                        assert!(!message.contains("value"));
                        if reply.ends_with(&[0xff]) { assert!(message.contains("invalid UTF-8")); }
                        if reply.starts_with(b"200 OK\r\nContent-Range") { assert!(message.contains("complete page")); }
                    }
                }
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(50), bad.accept())
                .await
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn private_library_calls_never_launch_a_renderer() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("local-render");
        std::fs::write(&bin, "#!/bin/sh\nprintf x >> \"$0.calls\"\necho rendered\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cfg = BrowserConfig {
            local_studio_browser_bin: Some(bin.display().to_string()),
            auto_detect_local: false,
            ..Default::default()
        };
        let url = "https://example.org/";
        let net = NetworkConfig::default();
        let private_net = NetworkConfig {
            private_mode: true,
            ..Default::default()
        };
        assert!(
            fetch_via_browser_escalation("https://user:secret@example.org/", &cfg, &net)
                .await
                .is_err()
        );
        for (n, proxy, private) in [
            (&net, None, true),
            (&net, Some("socks5h://127.0.0.1:9050"), true),
            (&private_net, None, false),
        ] {
            assert!(
                fetch_via_browser_escalation_with_transport(url, &cfg, n, proxy, private)
                    .await
                    .is_err()
            );
        }
        assert!(!bin.with_extension("calls").exists());
        assert!(
            fetch_via_browser_escalation(url, &cfg, &net)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(std::fs::read(bin.with_extension("calls")).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn automatic_rendering_respects_transport_and_fallback() {
        use std::os::unix::fs::PermissionsExt;
        // A child test gets its own PATH. Other tests can discover browsers concurrently.
        if let Ok(mode) = std::env::var("LSS_TEST_RENDER_CASE") {
            let proxy = (mode == "proxy").then_some("socks5h://127.0.0.1:1234");
            let (html, kind) = fetch_via_browser_escalation_with_transport(
                "https://example.org/",
                &BrowserConfig::default(),
                &NetworkConfig::default(),
                proxy,
                false,
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(
                kind,
                if mode == "auto" {
                    "local_studio_use"
                } else {
                    "headless_chromium"
                }
            );
            assert_eq!(
                html.contains("--proxy-server=socks5://127.0.0.1:1234"),
                proxy.is_some()
            );
            assert_eq!(
                html.contains("--proxy-bypass-list=<-loopback>"),
                proxy.is_some()
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (name, script) in [
            (
                "lsu",
                r#"echo called > "$PATH/called"
[ "$LSS_TEST_RENDER_CASE" != fallback ] || exit 1
echo '<main>LSU</main>'"#,
            ),
            ("chromium", r#"printf '%0250d %s' 0 "$*""#),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        for mode in ["proxy", "auto", "fallback"] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "crawl::browser::tests::automatic_rendering_respects_transport_and_fallback",
                ])
                .env("PATH", dir.path())
                .env("LSS_TEST_RENDER_CASE", mode)
                .output()
                .await
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && stdout.contains("1 passed"),
                "{stdout}"
            );
            let called = dir.path().join("called");
            assert_eq!(called.exists(), mode != "proxy");
            if called.exists() {
                std::fs::remove_file(called).unwrap();
            }
        }
    }

    #[test]
    fn public_auto_rendering_prefers_lsu_falls_back_to_lsc_and_preserves_explicit_chrome() {
        let mut cfg = BrowserConfig::default();
        assert_eq!(
            automatic_lsu(&cfg, false, |name| Some(name.into())).as_deref(),
            Some("lsu")
        );
        assert_eq!(
            automatic_lsu(&cfg, false, |name| (name == "lsc").then(|| name.into())).as_deref(),
            Some("lsc")
        );
        assert!(automatic_lsu(&cfg, true, |_| panic!("private lookup")).is_none());
        cfg.chrome_bin = Some("pinned".into());
        assert!(automatic_lsu(&cfg, false, |_| panic!("unexpected lookup")).is_none());
        assert_eq!(detect_available_browser(&cfg).unwrap().target, "pinned");
        cfg.auto_detect_local = false;
        cfg.chrome_bin = None;
        assert!(automatic_lsu(&cfg, false, |_| panic!("disabled lookup")).is_none());
        cfg.local_studio_browser_bin = Some("LSU.CMD".into());
        assert_eq!(
            detect_available_browser(&cfg).unwrap().kind,
            "local_studio_use"
        );
        assert!(is_lsu("lsu"));
        assert!(is_lsu("local-studio-use"));
        assert!(is_lsu("LSC.CMD"));
        assert!(!is_lsu("local-studio-computer"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lsu_returns_rendered_markup_and_keeps_the_url_out_of_code() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("lsu");
        std::fs::write(
            &bin,
            r#"#!/bin/sh
set -eu
test "$1" = repl && test "$2" = --timeout && test "$4" = -e || exit 1
case "$5" in *unique-marker*) exit 2;; *document.documentElement.outerHTML*) :;; *) exit 3;; esac
printf '%s' "$5" > "$0.script"
test "$LSS_RENDER_TARGET" = "https://example.org/unique-marker?x='"
printf '<main><h1>Title</h1><a href="/more">Read</a></main>'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let html = fetch_via_local_studio_use(
            "https://example.org/unique-marker?x='",
            bin.to_str().unwrap(),
            &NetworkConfig::default(),
        )
        .await
        .unwrap();
        let script = std::fs::read_to_string(bin.with_extension("script")).unwrap();
        assert!(script.contains(&serde_json::to_string(include_str!("settle.js")).unwrap()));
        assert!(html.contains("<h1>Title</h1>") && html.contains("href="));
    }
}
