//! Noninteractive helpers. Child diagnostics may contain signed URLs or private search terms.
use crate::error::{LssError, Result};
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const OUTPUT_LIMIT: u64 = 8 << 20;

pub(super) fn push_proxy(args: &mut Vec<String>, proxy: Option<&str>) -> Result<()> {
    let Some(raw) = proxy else {
        return Ok(());
    };
    let invalid =
        || LssError::Config("media helpers require one proxy without embedded credentials".into());
    let (scheme, authority) = raw.split_once("://").ok_or_else(invalid)?;
    if authority
        .strip_suffix('/')
        .unwrap_or(authority)
        .contains('/')
        || raw.contains(['@', '\\', ',', ';'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || !url::Url::parse(raw).is_ok_and(|p| {
            matches!(p.scheme(), "http" | "https" | "socks5" | "socks5h")
                && scheme.eq_ignore_ascii_case(p.scheme())
                && p.host().is_some()
                && p.username().is_empty()
                && p.password().is_none()
                && matches!(p.path(), "" | "/")
                && p.query().is_none()
                && p.fragment().is_none()
        })
    {
        return Err(invalid());
    }
    args.extend([
        "--proxy".into(),
        format!("{}://{authority}", scheme.to_ascii_lowercase()),
    ]);
    Ok(())
}

// Match a language and its variants, never a prefix of another language.
// The downloader treats "all" as a wildcard even without regex punctuation.
pub(super) fn caption_language(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    tag.len() <= 48
        && (2..=8).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic())
        && !primary.eq_ignore_ascii_case("all")
        && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn downloader(bin: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    for key in ["PATH", "SYSTEMROOT", "WINDIR", "TMP", "TEMP", "TMPDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if !args.iter().any(|a| a == "--proxy") {
        for name in ["http_proxy", "https_proxy", "all_proxy", "no_proxy"] {
            for key in [name.to_ascii_uppercase(), name.to_string()] {
                if let Some(value) = std::env::var_os(&key) {
                    cmd.env(key, value);
                }
            }
        }
    }
    cmd.env("YTDLP_NO_PLUGINS", "1")
        .args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--no-cache-dir",
        ])
        .args(args);
    cmd
}

pub(super) async fn run_ytdlp(bin: &str, args: &[String], seconds: u64) -> Result<String> {
    run(downloader(bin, args), "yt-dlp", seconds, true).await
}

pub(super) async fn run_ffmpeg(bin: &str, args: &[&str], seconds: u64) -> Result<()> {
    let mut cmd = Command::new(bin);
    cmd.arg("-nostdin").args(args);
    run(cmd, "ffmpeg", seconds, false).await.map(drop)
}

async fn run(mut cmd: Command, provider: &str, seconds: u64, capture: bool) -> Result<String> {
    let failure = |detail: &str| LssError::Upstream {
        provider: provider.into(),
        message: detail.into(),
    };
    let mut child = cmd
        .env_remove("FFREPORT")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|_| LssError::ToolMissing {
            tool: provider.into(),
            hint: "check the configured media helper".into(),
        })?;
    let finish = async {
        let mut out = Vec::new();
        if capture {
            let pipe = child
                .stdout
                .take()
                .ok_or_else(|| failure("missing output"))?;
            pipe.take(OUTPUT_LIMIT + 1)
                .read_to_end(&mut out)
                .await
                .map_err(|_| failure("incomplete output"))?;
            if out.len() as u64 > OUTPUT_LIMIT {
                return Err(failure("output exceeds 8 MiB"));
            }
        }
        if !child.wait().await.is_ok_and(|s| s.success()) {
            return Err(failure("media helper did not finish successfully"));
        }
        String::from_utf8(out).map_err(|_| failure("invalid UTF-8 in media response"))
    };
    tokio::time::timeout(Duration::from_secs(seconds.clamp(1, 3600)), finish)
        .await
        .map_err(|_| failure("timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, io::Read};
    use tokio::{net::TcpListener, time::timeout};

    #[test]
    fn holding_peer() {
        if let Ok(port) = env::var("LSS_MEDIA_TEST_PORT") {
            let mut peer = std::net::TcpStream::connect((
                std::net::Ipv4Addr::LOCALHOST,
                port.parse::<u16>().unwrap(),
            ))
            .unwrap();
            if env::var_os("FFREPORT").is_some() {
                return;
            }
            peer.set_read_timeout(Some(Duration::from_secs(12)))
                .unwrap();
            let _ = peer.read(&mut [0]);
        }
    }

    async fn stopped(capture: bool, cancel: bool) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args(["--exact", "media::command::tests::holding_peer"])
            .env("FFREPORT", "file=fixture")
            .env(
                "LSS_MEDIA_TEST_PORT",
                listener.local_addr().unwrap().port().to_string(),
            );
        let task = tokio::spawn(run(cmd, "fixture", if cancel { 10 } else { 3 }, capture));
        let (mut peer, _) = listener.accept().await.unwrap();
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            assert!(
                task.await
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("timed out")
            );
        }
        assert!(!matches!(peer.read(&mut [0]).await, Ok(1..)));
    }

    #[tokio::test]
    async fn cancellation_and_deadlines_stop_both_direct_helpers() {
        timeout(Duration::from_secs(8), async {
            tokio::join!(
                stopped(true, true),
                stopped(false, true),
                stopped(true, false),
                stopped(false, false)
            );
        })
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reject_excess_invalid_and_unsuccessful_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture");
        std::fs::write(
            &path,
            r#"#!/bin/sh
set -eu
test "$YTDLP_NO_PLUGINS" = 1
test "$1" = "--ignore-config"
block() { dd if=/dev/zero bs=1048576 count=8 2>/dev/null; }
case "$*" in
    *--dump-*)
        while test "$1" != "--";do shift;done
        test "$#" -eq 2
        case "$2" in
            'https://example.org/clip'|'ytsearch1:valid words'|ytsearch1:after) ;;
            ytsearch1:before) echo bad;;
            *) exit 5;;
        esac
        echo '{"id":"one","title":"Clip"}'
        if test "$2" = ytsearch1:after;then echo bad;fi;;
    *--write-subs*)
        while test "$1" != "--sub-langs";do shift;done
        test "$2" = '(?i)^pt-BR(?:-[a-z0-9]+)*$'
        : > "$0.called"
        while test "$1" != "-o";do shift;done
        printf 'WEBVTT\n\n00:00.000 --> 00:02.000\ntest\n' > "${2%/*}/sub.pt-BR.vtt"
        echo synthetic-diagnostic >&2
        exit 1;;
    *invalid*) printf '\377';;
    *truncated*) printf '\342\202';;
    *flood*) block;printf x;exec sleep 20;;
    *) block >&2;block;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bin = path.to_str().unwrap();
        assert_eq!(
            run_ytdlp(bin, &[], 8).await.unwrap().len(),
            OUTPUT_LIMIT as usize
        );
        for (arg, expected) in [
            ("invalid", "invalid UTF-8 in media response"),
            ("truncated", "invalid UTF-8 in media response"),
            ("flood", "output exceeds 8 MiB"),
        ] {
            assert!(matches!(run_ytdlp(bin, &[arg.into()], 8).await,
                Err(LssError::Upstream { message, .. }) if message == expected));
        }
        let cfg = crate::config::MediaConfig {
            ytdlp_bin: bin.into(),
            ..Default::default()
        };
        let url = "https://example.org/clip";
        assert_eq!(
            crate::media::inspect_media(url, None, &cfg)
                .await
                .unwrap()
                .id,
            "one"
        );
        let search = |q| crate::media::search_media_platform(q, "youtube", 1, None, &cfg);
        assert_eq!(search("valid words").await.unwrap()[0].id, "one");
        for q in ["before", "after"] {
            assert!(
                matches!(search(q).await, Err(LssError::Parse { message, .. }) if message == "invalid media metadata")
            );
        }
        let called = path.with_extension("called");
        for lang in [
            "all",
            " All ",
            "ALL",
            "e",
            "E-us",
            "4",
            "123",
            "fr3",
            "toolonggg",
            "en-",
        ] {
            assert!(
                matches!(crate::media::fetch_transcript(url, lang, None, &cfg).await,
                Err(LssError::InvalidArgument { field, .. }) if field == "lang")
            );
            assert!(!called.exists());
        }
        let err = crate::media::fetch_transcript(url, "pt-BR", None, &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(called.exists());
        assert!(err.contains("did not finish") && !err.contains("synthetic-diagnostic"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn isolate_proxy_settings() {
        use std::os::unix::fs::PermissionsExt;
        if env::var_os("LSS_MEDIA_PROXY_FIXTURE").is_none() {
            let mut test = std::process::Command::new(env::current_exe().unwrap());
            for key in ["http_proxy", "https_proxy", "all_proxy", "no_proxy"] {
                test.env(key, "lower")
                    .env(key.to_ascii_uppercase(), "upper");
            }
            assert!(
                test.env("LSS_MEDIA_PROXY_FIXTURE", "1")
                    .args(["--exact", "media::command::tests::isolate_proxy_settings"])
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("inspect");
        std::fs::write(
            &file,
            r#"#!/bin/sh
set -eu
case "$*" in
    *--proxy*)
        while test "$1" != "--proxy";do shift;done
        test "$2" = "socks5h://127.0.0.1:9050"
        if env | grep -Ei '^(http|https|all|no)_proxy=';then exit 1;fi;;
    *)
        test "$http_proxy$https_proxy$all_proxy$no_proxy" = lowerlowerlowerlower
        test "$HTTP_PROXY$HTTPS_PROXY$ALL_PROXY$NO_PROXY" = upperupperupperupper;;
esac
echo ok
"#,
        )
        .unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        for proxy in [None, Some("SOCKS5h://127.0.0.1:9050")] {
            let mut args = vec![];
            push_proxy(&mut args, proxy).unwrap();
            assert_eq!(
                run_ytdlp(file.to_str().unwrap(), &args, 8).await.unwrap(),
                "ok\n"
            );
        }
    }

    #[test]
    fn caption_filters_require_a_whole_language() {
        for tag in ["en", "pt-BR", "zh-Hant-TW", "es-419", "eng", "zh-Hans-orig"] {
            assert!(caption_language(tag), "{tag}");
        }
        for tag in [
            "e",
            "e-US",
            "1",
            "123",
            "e2",
            "ALL",
            "all-US",
            "-fr",
            "en.*",
            "en,es",
            "en--US",
            "en-",
            "en-123456789",
        ] {
            assert!(!caption_language(tag), "{tag}");
        }
    }

    #[test]
    fn no_credentials_in_arguments_or_errors() {
        for bad in [
            "https:/host.test/?u=://x",
            "https://@host.test",
            "https://host.test/\u{1b}",
            "https:///host.test",
            "http://127.0.0.1/",
        ] {
            assert!(crate::media::validate_media_url(bad).is_err());
        }
        assert!(crate::media::validate_media_url("https://host.test/@channel/clip").is_ok());
        for raw in [
            "socks5h://user:hidden@127.0.0.1:9050",
            "http://host/?key=hidden",
            "http://host/#hidden",
            "http://proxy.test/hidden/..",
            "socks5h://proxy.test/%2e/",
            "socks5h://proxy.test\u{1b}",
        ] {
            let mut args = vec![];
            assert!(
                !push_proxy(&mut args, Some(raw))
                    .unwrap_err()
                    .to_string()
                    .contains("hidden")
            );
            assert!(args.is_empty());
        }
        let mut args = vec![];
        push_proxy(&mut args, Some("SoCKS5H://127.0.0.1:9050")).unwrap();
        assert_eq!(args, ["--proxy", "socks5h://127.0.0.1:9050"]);
    }
}
