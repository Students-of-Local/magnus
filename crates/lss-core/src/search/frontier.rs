//! Explicit cross-index discovery. Never expand the configured public presets here.
use super::{SearchHit, Url, is_stopword};
use crate::error::{LssError, Result};
use std::cmp::Ordering;
use std::collections::HashSet;

pub(crate) fn selected(raw: &[String]) -> bool {
    raw.iter()
        .any(|s| s.trim().eq_ignore_ascii_case("builtin:frontier"))
}

fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub(super) struct Medium {
    pub(super) sources: [&'static str; 2],
    pub(super) cues: &'static str,
}

pub(super) const MEDIA: [Medium; 3] = [
    Medium {
        sources: ["wikimedia", "openverse"],
        cues: "art artwork artworks painting paintings portrait portraits sculpture sculptures photo photos photograph photographs engraving engravings illustration illustrations poster posters",
    },
    Medium {
        sources: ["archive_video", "wikimedia_video"],
        cues: "film films footage video videos documentary documentaries",
    },
    Medium {
        sources: ["archive_audio", "openverse_audio"],
        cues: "audio recording recordings sound sounds soundtrack soundtracks song songs",
    },
];

const QUOTES: [char; 3] = ['"', '“', '”'];

// Only unquoted cues select catalogs. Text requests such as film quotations
// seek references. For conflicting formats, leave both slots to general search.
fn media(query: &str) -> Option<&'static Medium> {
    if query.starts_with(['\'', '‘']) && query.ends_with(['\'', '’']) {
        return None;
    }
    let lower = query.to_ascii_lowercase();
    let tokens: Vec<_> = lower
        .split(QUOTES)
        .step_by(2)
        .flat_map(|s| s.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let any = |set: &str| set.split_whitespace().any(|word| tokens.contains(&word));
    if any("lyrics")
        || (any("quote quotes quotation quotations")
            && !any("stock stocks price market insurance ticker"))
    {
        return Some(&Medium {
            sources: ["gutenberg", "loc"],
            cues: "",
        });
    }
    let generic = tokens
        .windows(4)
        .any(|w| w == ["state", "of", "the", "art"]);
    let mut matches = MEDIA.iter().filter(|m| {
        m.cues
            .split_whitespace()
            .any(|cue| (cue != "art" || !generic) && tokens.contains(&cue))
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub(super) fn plan(raw: &[String], query: &str) -> Result<Vec<String>> {
    if raw.len() != 1 || !query.chars().any(char::is_alphanumeric) {
        return Err(LssError::InvalidArgument {
            field: "sources".into(),
            message: "Use builtin:frontier alone with public search terms.".into(),
        });
    }
    let paper = super::archives::papers::lookup(query);
    if matches!(paper, Some((_, true))) {
        return Ok(vec!["arxiv".into()]);
    }
    let terms = words(query);
    let any = |words: &[&str]| words.iter().any(|word| terms.contains(*word));
    let medical = any(&[
        "clinical",
        "medical",
        "health",
        "medicine",
        "biology",
        "trial",
        "review",
        "psychology",
    ]);
    let pair = if any(&[
        "dataset",
        "datasets",
        "data",
        "statistics",
        "survey",
        "census",
    ]) {
        ["zenodo", "dataverse"]
    } else if any(&[
        "repository",
        "github",
        "repo",
        "software",
        "compiler",
        "typescript",
        "rust",
        "python",
        "implementation",
        "library",
        "sdk",
        "api",
        "code",
    ]) {
        ["github", "arxiv"]
    } else if any(&[
        "law",
        "statute",
        "court",
        "ordinance",
        "legislation",
        "bill",
        "records",
        "filing",
        "regulation",
        "congress",
    ]) {
        ["loc", "documentcloud"]
    } else if let Some(route) = media(query).filter(|_| !medical) {
        route.sources
    } else if any(&[
        "book",
        "books",
        "edition",
        "author",
        "history",
        "historical",
        "maps",
        "map",
        "newspaper",
        "manuscript",
        "archives",
    ]) {
        ["loc", "openlibrary"]
    } else if medical {
        ["pmc", "openalex"]
    } else {
        ["openalex", "arxiv"]
    };
    let last = if paper.is_some() { "arxiv" } else { pair[1] };
    Ok(["ddg", "wikipedia", "hn", "archive", pair[0], last]
        .map(String::from)
        .into())
}

// Keep the web query intact. Image catalogs already supply the medium.
pub(super) fn catalog_query<'a>(source: &str, query: &'a str) -> &'a str {
    if matches!(source, "wikimedia" | "openverse")
        && query.chars().all(|c| c.is_alphanumeric() || c == ' ')
        && let Some((subject, cue)) = query.trim_end().rsplit_once(' ')
        && cue.eq_ignore_ascii_case("art")
        && words(subject)
            .iter()
            .filter(|w| {
                w.len() > 1
                    && !is_stopword(w)
                    && !MEDIA
                        .iter()
                        .any(|m| m.cues.split_whitespace().any(|cue| cue == *w))
                    && !matches!(w.as_str(), "of" | "by" | "in" | "on" | "to" | "or" | "an")
            })
            .count()
            >= 2
    {
        return subject.trim_end();
    }
    query
}

fn modifier(word: &str) -> Option<&'static str> {
    match word {
        "hoax" | "hoaxes" => Some("hoax"),
        "parody" | "parodies" => Some("parody"),
        "spoof" | "spoofs" => Some("spoof"),
        "commentary" | "commentaries" => Some("commentary"),
        "remix" | "remixes" => Some("remix"),
        "reenactment" | "reenactments" => Some("reenactment"),
        "trailer" | "trailers" => Some("trailer"),
        "debunked" => Some("debunked"),
        "simulation" | "simulations" => Some("simulation"),
        _ => None,
    }
}

// Only infer a medium from a typed result. All remaining subject terms must
// occur in its title or credit. Descriptions may mention unrelated works.
fn media_preference(
    hit: &SearchHit,
    terms: &HashSet<String>,
    title: &str,
    medium: &Medium,
) -> Ordering {
    if hit.category != "creative_asset" || !medium.sources.contains(&hit.source.as_str()) {
        return Ordering::Equal;
    }
    if hit.source == "wikimedia"
        && !hit
            .meta
            .get("mime")
            .and_then(|v| v.as_str())
            .is_some_and(|v| v.starts_with("image/"))
    {
        return Ordering::Equal;
    }
    // A label in the description can disqualify the format boost, but
    // cannot establish the identity of the work.
    let description = hit.snippet.to_lowercase();
    let credit = hit.author.as_deref().unwrap_or_default().to_lowercase();
    fn labels(s: &str) -> impl Iterator<Item = &'static str> {
        s.split(|c: char| !c.is_alphanumeric()).filter_map(modifier)
    }
    if labels(title)
        .chain(labels(&description))
        .any(|label| !terms.iter().any(|w| modifier(w) == Some(label)))
    {
        return Ordering::Less;
    }
    let mut subject = false;
    for term in terms {
        if medium.cues.split_whitespace().any(|cue| cue == term) {
            continue;
        }
        if !super::contains_term(title, term)
            && !super::contains_term(&credit, term)
            && !modifier(term).is_some_and(|m| labels(title).any(|word| m == word))
        {
            return Ordering::Equal;
        }
        subject = true;
    }
    if subject {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

// Count distinct whole terms once. Within a coverage band, give each host
// one result before showing its next. Keep the original scores and provenance.
pub(super) fn order(query: &str, hits: &mut Vec<SearchHit>) {
    let paper = super::archives::papers::lookup(query);
    let format =
        media(query).filter(|m| !m.cues.is_empty() && paper.is_none() && !query.contains(QUOTES));
    let mut terms = words(query);
    terms.retain(|w| {
        !is_stopword(w)
            && !matches!(
                w.as_str(),
                "a" | "an" | "of" | "to" | "in" | "on" | "is" | "or" | "by"
            )
    });
    if terms.is_empty() {
        terms = words(query);
    }
    let mut rows: Vec<_> = hits
        .drain(..)
        .filter_map(|hit| {
            // A credited creator may occur only in the provider's author field.
            let hay = format!(
                "{} {} {}",
                hit.title,
                hit.snippet,
                hit.author.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            let count = if paper.is_some_and(|(id, _)| super::archives::papers::exact(&hit, id)) {
                terms.len() + 1
            } else {
                terms
                    .iter()
                    .filter(|term| super::contains_term(&hay, term))
                    .count()
            };
            // Word boundaries and Unicode composition differ between indexes.
            // Keep multilingual leads at the end if both sides need segmentation.
            if count == 0 && (query.is_ascii() || (hit.title.is_ascii() && hit.snippet.is_ascii()))
            {
                return None;
            }
            let host = Url::parse(&hit.url)
                .ok()
                .and_then(|u| {
                    u.host_str()
                        .map(|s| s.trim_start_matches("www.").to_owned())
                })
                .unwrap_or_default();
            // A matching host label is a relevance hint, never proof of ownership.
            let title = hit.title.to_lowercase();
            let named = host.split(['.', '-']).any(|label| {
                label.len() >= 3 && terms.contains(label) && super::contains_term(&title, label)
            });
            let preference = format.map_or(Ordering::Equal, |medium| {
                media_preference(&hit, &terms, &title, medium)
            });
            Some((
                if preference.is_gt() {
                    terms.len()
                } else {
                    count
                },
                host,
                hit,
                (preference, named),
            ))
        })
        .collect();
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| b.2.score.total_cmp(&a.2.score))
            .then_with(|| a.2.url.cmp(&b.2.url))
    });
    let mut counts = std::collections::HashMap::new();
    let mut ranked = Vec::with_capacity(rows.len());
    for (n, host, hit, _) in rows {
        let rank = counts.entry((n, host)).or_insert(0usize);
        ranked.push((std::cmp::Reverse(n), *rank, hit));
        *rank += 1;
    }
    ranked.sort_by_key(|(coverage, rank, _)| (*coverage, *rank));
    hits.extend(ranked.into_iter().map(|(_, _, h)| h));
}
