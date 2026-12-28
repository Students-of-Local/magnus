//! Search one public video's text locally. Only the canonical watch URL goes to the helper.
use super::{MediaConfig, Value, command, malformed, push_proxy, run_ytdlp, transcript_for};
use crate::{
    error::{LssError, Result},
    security::{UNTRUSTED_DATA_NOTICE, sanitize_external_text},
};
use regex::{Regex, RegexBuilder};
use serde_json::json;

fn locator(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub struct Search {
    id: String,
    url: String,
    query: String,
    field: String,
    lang: String,
    limit: usize,
}

impl Search {
    pub fn new(
        id: String,
        query: String,
        field: String,
        lang: String,
        limit: usize,
    ) -> Result<Self> {
        let bad = || {
            LssError::InvalidArgument {
            field: "youtube-text".into(),
            message: "Use an 11-character video ID, 1 to 128 query characters, a valid language and a limit of 1 to 20.".into(),
        }
        };
        if id.len() != 11
            || !locator(&id)
            || !matches!(field.as_str(), "description" | "comments" | "transcript")
            || !command::caption_language(&lang)
            || !(1..=20).contains(&limit)
            || query.chars().count() > 128
        {
            return Err(bad());
        }
        let query = normalize(&query)?;
        if !query.chars().any(char::is_alphanumeric) {
            return Err(bad());
        }
        Ok(Self {
            url: format!("https://www.youtube.com/watch?v={id}"),
            id,
            query,
            field,
            lang,
            limit,
        })
    }

    pub async fn run(&self, proxy: Option<&str>, cfg: &MediaConfig) -> Result<Value> {
        if self.field == "transcript" {
            let tr = transcript_for(
                &self.url,
                &self.lang,
                Some(&self.query),
                proxy,
                cfg,
                Some(&self.id),
            )
            .await?;
            let hits: Vec<_> = tr
                .cues
                .iter()
                .take(self.limit)
                .map(|cue| {
                    json!({
                        "start_ms":cue.start_ms,"end_ms":cue.end_ms,"text":cue.text,
                        "url":format!("{}&t={}s",self.url,cue.start_ms/1000)
                    })
                })
                .collect();
            let mut out = self.response(hits, tr.cues.len() > self.limit);
            out["language"] = json!(tr.language);
            out["coverage"] = json!("available_captions");
            return Ok(out);
        }
        let mut args: Vec<String> = [
            "--skip-download",
            "--no-playlist",
            "--dump-single-json",
            "--simulate",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        if self.field == "comments" {
            args.extend([
                "--write-comments".into(),
                "--extractor-args".into(),
                "youtube:max_comments=50,50,0,0,1;comment_sort=top".into(),
            ]);
        }
        push_proxy(&mut args, proxy)?;
        args.extend(["--".into(), self.url.clone()]);
        let raw = run_ytdlp(&cfg.ytdlp_bin, &args, cfg.timeout_secs).await?;
        self.metadata(&serde_json::from_str(&raw).map_err(|_| malformed())?)
    }

    fn response(&self, hits: Vec<Value>, more: bool) -> Value {
        json!({"safety_notice":UNTRUSTED_DATA_NOTICE,"field":self.field,"url":self.url,
               "hits":hits,"more_matches_in_sample":more})
    }

    fn metadata(&self, row: &Value) -> Result<Value> {
        if row["id"].as_str() != Some(&self.id) {
            return Err(malformed());
        }
        let needle = RegexBuilder::new(&regex::escape(&self.query))
            .case_insensitive(true)
            .build()
            .map_err(|_| malformed())?;
        let mut hits = Vec::new();
        let mut more = false;
        let mut inspect = |text: &str, url: String| -> Result<()> {
            if let Some(text) = excerpt(&needle, text)? {
                if hits.len() < self.limit {
                    hits.push(json!({"url":url,"text":text}));
                } else {
                    more = true;
                }
            }
            Ok(())
        };
        let unavailable = || LssError::Upstream {
            provider: "youtube".into(),
            message: "Requested text unavailable in the helper response.".into(),
        };
        if self.field == "description" {
            let text = row["description"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(unavailable)?;
            inspect(text, self.url.clone())?;
            let mut out = self.response(hits, more);
            out["coverage"] = json!("returned_description");
            return Ok(out);
        }
        let mut sampled = 0;
        let Some(rows) = row["comments"].as_array() else {
            return Err(unavailable());
        };
        for comment in rows {
            let parent = comment["parent"].as_str().ok_or_else(malformed)?;
            if parent != "root" {
                continue;
            }
            let id = comment["id"]
                .as_str()
                .filter(|s| locator(s))
                .ok_or_else(malformed)?;
            let text = comment["text"].as_str().ok_or_else(malformed)?;
            inspect(text, format!("{}&lc={id}", self.url))?;
            sampled += 1;
            if sampled == 50 {
                break;
            }
        }
        let mut out = self.response(hits, more);
        out["coverage"] = json!("top_level_sample");
        out["sampled"] = json!(sampled);
        out["sample_limit"] = json!(50);
        Ok(out)
    }
}

fn normalize(s: &str) -> Result<String> {
    if s.len() > 65536 {
        return Err(malformed());
    }
    Ok(sanitize_external_text(s, 65536)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" "))
}

fn excerpt(needle: &Regex, s: &str) -> Result<Option<String>> {
    let text = normalize(s)?;
    if text.is_empty() {
        return Err(malformed());
    }
    Ok(needle.find(&text).map(|m| {
        let start = text[..m.start()]
            .char_indices()
            .rev()
            .nth(79)
            .map_or(0, |(i, _)| i);
        text[start..].chars().take(320).collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "abcDEFGh123";
    fn search(field: &str, query: &str) -> Result<Search> {
        Search::new(ID.into(), query.into(), field.into(), "en".into(), 1)
    }

    #[test]
    fn description_looks_past_preview_and_bounds_bytes() {
        assert!(search("description", " \u{200b} ").is_err());
        assert!(search("description", &"字".repeat(129)).is_err());
        assert!(search("description", &"字".repeat(128)).is_ok());
        let req = search("description", "méthode 研究").unwrap();
        for size in 65535..=65537 {
            let end = "MÉTHODE\n研究";
            let text = "a".repeat(size - end.len()) + end;
            let result = req.metadata(&json!({"id":ID,"description":text}));
            if size > 65536 {
                assert!(result.is_err());
                continue;
            }
            let r = result.unwrap();
            assert!(
                r["hits"][0]["text"]
                    .as_str()
                    .unwrap()
                    .ends_with("MÉTHODE 研究")
            );
        }
        assert!(
            req.metadata(&json!({"id":"other123456","description":"test"}))
                .is_err()
        );
    }

    #[test]
    fn sample_counts_only_top_level_rows_and_checks_past_the_result_limit() {
        let req = search("comments", "iron bridge").unwrap();
        let row =
            |id: &str, text: &str| json!({"id":id,"text":text,"parent":"root","author":"omit"});
        let read = |comments: Value| req.metadata(&json!({"id":ID,"comments":comments}));
        assert!(read(Value::Null).is_err());
        assert_eq!(read(json!([])).unwrap()["sampled"], 0);
        assert!(read(json!([row("a", "  ")])).is_err());
        assert!(read(json!([row("one", "iron bridge"), row("x&v=other", "no")])).is_err());
        let mut rows = vec![
            row("a", "iron"),
            row("b", "bridge"),
            json!({"parent":"a","text":"iron bridge","id":"reply"}),
        ];
        rows.extend((3..50).map(|i| row(&i.to_string(), "quiet")));
        rows.push(row("c50", "Iron\nBRIDGE"));
        rows.push(row("c51", "iron bridge"));
        let out = read(json!(rows)).unwrap();
        assert_eq!(out["sampled"], 50);
        assert_eq!(out["hits"][0]["url"], format!("{}&lc=c50", req.url));
        assert_eq!(out["more_matches_in_sample"], false);
        assert!(!out.to_string().contains("omit"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn captions_bind_the_helper_result_and_filename_to_the_requested_video() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let tool = tmp.path().join("helper");
        let cfg = MediaConfig {
            ytdlp_bin: tool.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let req = search("transcript", "iron bridge").unwrap();
        for (reported, file_id, ok) in [
            (ID, ID, true),
            ("wrongID1234", ID, false),
            (ID, "wrongID1234", false),
        ] {
            let script = r#"#!/bin/sh
set -eu
case "$*" in *"iron bridge"*|*--write-comments*) exit 1;; esac
case "$*" in *--skip-download*) ;; *) exit 1;; esac
while test "$1" != "-o"; do shift; done
test "${2##*/}" = '%(id)s.%(ext)s'
printf 'WEBVTT\n\n00:00.101 --> 00:02.000\niron bridge\n' > "${2%/*}/FILE_ID.en.vtt"
echo REPORTED
"#;
            std::fs::write(
                &tool,
                script
                    .replace("REPORTED", reported)
                    .replace("FILE_ID", file_id),
            )
            .unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
            let result = req.run(None, &cfg).await;
            assert_eq!(result.is_ok(), ok);
            if ok {
                assert_eq!(result.unwrap()["hits"][0]["start_ms"], 101);
            }
        }
    }
}
