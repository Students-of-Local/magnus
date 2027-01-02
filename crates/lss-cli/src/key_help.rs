//! Public documentation only. Never probe an account or read provider settings.
use lss_core::error::{LssError, Result};
use serde_json::{Value, json};

pub fn invalid() -> LssError {
    LssError::Config(
        "Choose x, reddit, github, hf, youtube, twitch or bluesky. Supply only a provider name."
            .into(),
    )
}

pub fn guide(provider: &str) -> Result<Value> {
    let (name, url, access, environment, public) = match provider.to_ascii_lowercase().as_str() {
        "x" | "twitter" => (
            "x",
            "https://docs.x.com/fundamentals/developer-portal",
            "Official keyword search requires an app bearer token. Check access and costs first.",
            Some("X_BEARER_TOKEN"),
            "site:x.com",
        ),
        "reddit" => (
            "reddit",
            "https://support.reddithelp.com/hc/en-us/articles/14945211791892-Developer-Platform-Accessing-Reddit-Data",
            "Check Reddit's access rules for your use. The optional authenticated route takes an OAuth access token.",
            Some("REDDIT_ACCESS_TOKEN"),
            "site:reddit.com",
        ),
        "github" | "gh" => (
            "github",
            "https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens",
            "Public repository search needs no token. This guide covers GitHub's own access tokens.",
            None,
            "site:github.com",
        ),
        "hf" | "huggingface" | "hugging face" => (
            "hf",
            "https://huggingface.co/docs/hub/security-tokens",
            "Public Hub search needs no token. The guide covers Hub user tokens for separate access.",
            None,
            "site:huggingface.co",
        ),
        "youtube" | "yt" => (
            "youtube",
            "https://developers.google.com/youtube/v3/getting-started",
            "The guide covers the separate YouTube Data API. Public discovery here does not use a Google key.",
            None,
            "site:youtube.com",
        ),
        "twitch" => (
            "twitch",
            "https://dev.twitch.tv/docs/authentication/register-app/",
            "The guide covers Twitch app registration. Public discovery here does not use a personal token.",
            None,
            "site:twitch.tv",
        ),
        "bluesky" | "bsky" => (
            "bluesky",
            "https://docs.bsky.app/docs/get-started",
            "Public post search uses no personal token. The guide covers Bluesky development.",
            None,
            "site:bsky.app",
        ),
        _ => return Err(invalid()),
    };
    Ok(json!({
        "provider":name, "url":url, "access":access, "environment":environment,
        "public_web_filter": public,
        "notice":"For public leads only, pipe the filter and terms to ms private-search --source web. The search provider receives the query. Never paste a credential into chat or command arguments."
    }))
}
