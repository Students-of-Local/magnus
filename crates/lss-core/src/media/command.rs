//! Noninteractive helpers. Child diagnostics may contain signed URLs or private search terms.
use crate::error::{LssError, Result};
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const OUTPUT_LIMIT: u64 = 8 << 20;

pub(super) fn push_proxy(args: &mut Vec<String>, proxy: Option<&str>) -> Result<()> {
    let Some(raw) = proxy else {
        return Ok(());
    };
    if raw.contains(['@', '\\', ',', ';'])
        || raw.chars().any(char::is_whitespace)
        || !url::Url::parse(raw).is_ok_and(|p| {
            matches!(p.scheme(), "http" | "https" | "socks5" | "socks5h")
                && raw
                    .strip_prefix(p.scheme())
                    .and_then(|s| s.strip_prefix("://"))
                    .is_some_and(|v| !v.starts_with('/'))
                && p.host().is_some()
                && p.username().is_empty()
                && p.password().is_none()
                && matches!(p.path(), "" | "/")
                && p.query().is_none()
                && p.fragment().is_none()
        })
    {
        return Err(LssError::Config(
            "media helpers require one proxy without embedded credentials".into(),
        ));
    }
    args.extend(["--proxy".into(), raw.into()]);
    Ok(())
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
            peer.set_read_timeout(Some(Duration::from_secs(12)))
                .unwrap();
            let _ = peer.read(&mut [0]);
        }
    }

    async fn stopped(capture: bool, cancel: bool) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args(["--exact", "media::command::tests::holding_peer"])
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
    *--write-subs*)
        while test "$1" != "-o";do shift;done
        printf 'WEBVTT\n\n00:00.000 --> 00:02.000\ntest\n' > "${2%/*}/sub.en.vtt"
        echo synthetic-diagnostic >&2
        exit 1;;
    *invalid*) printf '\377';;
    *flood*) block;printf x;;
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
        for arg in ["invalid", "flood"] {
            assert!(run_ytdlp(bin, &[arg.into()], 8).await.is_err());
        }
        let cfg = crate::config::MediaConfig {
            ytdlp_bin: bin.into(),
            ..Default::default()
        };
        let err = crate::media::fetch_transcript("https://example.org/clip", "en", None, &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("did not finish") && !err.contains("synthetic-diagnostic"));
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
        push_proxy(&mut args, Some("socks5h://127.0.0.1:9050")).unwrap();
        assert_eq!(args, ["--proxy", "socks5h://127.0.0.1:9050"]);
    }
}
