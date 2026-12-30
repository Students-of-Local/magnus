//! Index the query once. Only row references, counts and byte ranges leave the process.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    query: String,
    #[serde(default = "minimum")]
    min_words: usize,
}
fn minimum() -> usize {
    6
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    text: String,
    #[serde(default, rename = "id")]
    _id: String,
}

fn words(text: &str) -> impl Iterator<Item = (String, [usize; 2])> {
    let mut offset = 0;
    text.split_inclusive(|c: char| !c.is_alphanumeric())
        .filter_map(move |part| {
            let start = offset;
            offset += part.len();
            let word = part.trim_end_matches(|c: char| !c.is_alphanumeric());
            (!word.is_empty()).then(|| (word.to_lowercase(), [start, start + word.len()]))
        })
}

#[derive(Default, Clone)]
struct State {
    next: HashMap<usize, usize>,
    link: usize,
    len: usize,
    first_end: usize,
}

#[derive(Default)]
struct Index {
    states: Vec<State>,
    ids: HashMap<String, usize>,
    spans: Vec<[usize; 2]>,
}

impl Index {
    fn build(query: &str) -> Result<Self, &'static str> {
        let mut index = Self::default();
        index.states.push(State::default());
        let mut last = 0;
        for (word, span) in words(query) {
            if index.spans.len() == 125_000 {
                return Err("Too many query words.");
            }
            index.spans.push(span);
            let id = index.ids.len();
            let token = *index.ids.entry(word).or_insert(id);
            last = index.extend(last, token);
        }
        Ok(index)
    }

    // Suffix automaton. Each state represents substrings with the same set
    // of end positions. A split inherits the earliest occurrence for ties.
    fn extend(&mut self, mut p: usize, token: usize) -> usize {
        let states = &mut self.states;
        let current = states.len();
        states.push(State {
            len: states[p].len + 1,
            first_end: self.spans.len(),
            ..State::default()
        });
        while !states[p].next.contains_key(&token) {
            states[p].next.insert(token, current);
            if p == 0 {
                return current;
            }
            p = states[p].link;
        }
        let q = states[p].next[&token];
        let len = states[p].len + 1;
        if len == states[q].len {
            states[current].link = q;
        } else {
            let split = states.len();
            states.push(State {
                len,
                ..states[q].clone()
            });
            while states[p].next.get(&token) == Some(&q) {
                states[p].next.insert(token, split);
                if p == 0 {
                    break;
                }
                p = states[p].link;
            }
            states[q].link = split;
            states[current].link = split;
        }
        current
    }

    fn longest(&self, text: &str) -> Result<Run, &'static str> {
        let mut starts = VecDeque::new();
        let (mut state, mut len) = (0, 0);
        let mut best = Run::default();
        for (word, [start, end]) in words(text) {
            if starts.len() == self.spans.len() {
                starts.pop_front();
            }
            starts.push_back(start);
            let token = self.ids.get(&word);
            loop {
                let node = &self.states[state];
                if let Some(&next) = token.and_then(|t| node.next.get(t)) {
                    state = next;
                    len += 1;
                    break;
                }
                if state == 0 {
                    break;
                }
                state = node.link;
                len = self.states[state].len;
            }
            if len > best.words {
                let stop = self.states[state].first_end;
                best = Run {
                    words: len,
                    query_bytes: [self.spans[stop - len][0], self.spans[stop - 1][1]],
                    source_bytes: [starts[starts.len() - len], end],
                };
            }
        }
        if starts.is_empty() {
            Err("Source has no words.")
        } else {
            Ok(best)
        }
    }
}

#[derive(Default, Serialize, Debug, PartialEq)]
struct Run {
    words: usize,
    query_bytes: [usize; 2],
    source_bytes: [usize; 2],
}

const INVALID: &str = "Check JSONL objects, fields and input limits. See docs/local.md.";

fn search(mut input: impl BufRead) -> Result<Value, &'static str> {
    let mut buf = Vec::new();
    let mut bytes = 0;
    let mut read = |buf: &mut Vec<u8>| {
        buf.clear();
        let n = input
            .by_ref()
            .take((4 << 20) + 1)
            .read_until(b'\n', buf)
            .map_err(|_| INVALID)?;
        bytes += n;
        if n > 4 << 20 || bytes > 128 << 20 || (n > 0 && !buf.trim_ascii_start().starts_with(b"{"))
        {
            return Err(INVALID);
        }
        Ok(n != 0)
    };
    read(&mut buf)?;
    let Request { query, min_words } = serde_json::from_slice(&buf).map_err(|_| INVALID)?;
    let index = Index::build(&query)?;
    let query_words = index.spans.len();
    if !(3..=64).contains(&min_words) || query_words < min_words {
        return Err("Use min_words from 3 to 64 and at least that many query words.");
    }
    let (mut sources, mut matches) = (0usize, 0usize);
    let mut hits = Vec::new();
    while read(&mut buf)? {
        sources += 1;
        if sources > 100_000 {
            return Err(INVALID);
        }
        let Source { text, .. } = serde_json::from_slice(&buf).map_err(|_| INVALID)?;
        let run = index.longest(&text)?;
        if run.words < min_words {
            continue;
        }
        matches += 1;
        let pos = hits.partition_point(|(words, _)| *words >= run.words);
        if pos < 20 {
            let mut hit = json!(run);
            hit["row"] = json!(sources);
            hit["full_query"] = json!(run.words == query_words);
            hit["source_sha256"] = json!(hex::encode(Sha256::digest(text)));
            hits.insert(pos, (run.words, hit));
            hits.truncate(20);
        }
    }
    if sources == 0 {
        return Err(INVALID);
    }
    let hits: Vec<_> = hits.into_iter().map(|(_, hit)| hit).collect();
    Ok(
        json!({"query_words":query_words,"min_words":min_words,"sources":sources,
        "matches":matches,"omitted":matches-hits.len(),"hits":hits,
        "notice":"Shared wording alone cannot establish plagiarism. Check context and attribution."}),
    )
}

pub(super) fn run(args: &[std::ffi::OsString]) -> i32 {
    let help = r#"Pipe {"query":"...","min_words":6} then {"text":"..."} per source.
Find the longest shared run per row offline. Use 3 to 64 words minimum.
See docs/local.md for limits and UTF-8 byte offsets."#;
    super::similar::run_json(args, help, search)
}

#[test]
fn quotes_agree_with_all_pairs_including_ties() {
    let sample = |bits: u32| {
        (0..6)
            .map(|i| if bits >> i & 1 == 1 { "a " } else { "b " })
            .collect::<String>()
    };
    for query in (0..64).map(sample) {
        let index = Index::build(&query).unwrap();
        for text in (0..64).map(sample) {
            let mut best = Run::default();
            for s in (0..12).step_by(2) {
                for q in (0..12).step_by(2) {
                    let len = text[s..]
                        .split_whitespace()
                        .zip(query[q..].split_whitespace())
                        .take_while(|(a, b)| a == b)
                        .count();
                    if len > best.words {
                        best = Run {
                            words: len,
                            query_bytes: [q, q + 2 * len - 1],
                            source_bytes: [s, s + 2 * len - 1],
                        };
                    }
                }
            }
            assert_eq!(index.longest(&text).unwrap(), best, "{query} / {text}");
        }
    }
}

#[test]
fn quotes_find_a_late_passage_in_a_book() {
    let lead = "The survey crew measured rainfall at dawn. ".repeat(25_000);
    let quote = "Copper rings marked the winter flood level";
    let query = format!("{}{quote}", "winter ".repeat(100_000));
    let input = format!(
        "{}\n{}\n{}",
        json!({"query":query}),
        json!({"text":"The charts showed no changes."}),
        json!({"text":format!("{lead}{quote}.")})
    );
    let out = search(input.as_bytes()).unwrap();
    assert_eq!(out["matches"], 1);
    let hit = &out["hits"][0];
    assert_eq!(hit["row"], 2);
    assert_eq!(hit["query_bytes"], json!([700000, query.len()]));
    assert_eq!(
        hit["source_bytes"],
        json!([lead.len(), lead.len() + quote.len()])
    );
}
