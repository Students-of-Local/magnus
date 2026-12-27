//! Tokenize HTML without a DOM, CSS engine, resource loader or script execution.
use crate::security::sanitize_external_text;
use html5ever::LocalName;
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, EndTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, states::RawKind,
};
use std::cell::RefCell;

pub const MAX_BYTES: usize = 2 << 20;

struct Frame {
    name: LocalName,
    depth: usize,
    show_summary: bool,
}

#[derive(Default)]
struct Text {
    stack: Vec<Frame>,
    probes: Option<Vec<Probe>>,
    emitted: bool,
    attributes: usize,
    blocks: Vec<String>,
    line: String,
    rejected: bool,
}

impl Text {
    fn depth(&self) -> usize {
        self.stack.last().map_or(0, |f| f.depth)
    }

    fn hidden(&self) -> bool {
        self.depth() != 0
    }

    fn flush(&mut self) {
        if !self.line.is_empty() {
            let block = self.line.split_whitespace().collect::<Vec<_>>().join(" ");
            self.line.clear();
            if !block.is_empty() {
                self.blocks.push(sanitize_external_text(&block, usize::MAX));
            }
        }
    }

    fn close(&mut self, end: &str) {
        if let Some(i) = self.stack.iter().rposition(|f| f.name.as_ref() == end) {
            // A stray end tag inside a form or hidden node must not unhide its tail.
            if self.stack[i].depth == self.depth()
                && !self.stack[i + 1..].iter().any(|f| {
                    f.depth != self.depth()
                        || matches!(
                            (end, f.name.as_ref()),
                            ("li", "ol" | "ul" | "menu")
                                | ("dt" | "dd", "dl")
                                | (
                                    "td" | "th" | "tr" | "p" | "thead" | "tbody" | "tfoot",
                                    "table"
                                )
                        )
                })
            {
                self.stack.truncate(i);
            }
        }
    }

    fn tag(&mut self, tag: Tag) -> TokenSinkResult<()> {
        self.attributes += tag.attrs.len();
        if tag.attrs.len() > 128 || self.attributes > 65536 {
            self.rejected = true;
            return TokenSinkResult::Continue;
        }
        if tag.kind != EndTag
            && let Some(probes) = &mut self.probes
        {
            for attr in &tag.attrs {
                if attr.value.starts_with(PREFIX)
                    && let Some(p) = probes.iter_mut().find(|p| {
                        attr.value.as_ref() == p.marker || attr.value.as_ref() == p.alternate
                    })
                {
                    if p.seen
                        || attr.name.local.as_ref() != p.name
                        || attr.value.as_ref() != p.marker
                    {
                        self.rejected = true;
                        return TokenSinkResult::Continue;
                    }
                    p.seen = true;
                }
            }
        }
        let name = tag.name.as_ref();
        let start = tag.kind != EndTag;
        if start
            && tag.self_closing
            && (matches!(name, "svg" | "math")
                || self
                    .stack
                    .iter()
                    .any(|f| matches!(f.name.as_ref(), "svg" | "math")))
        {
            return TokenSinkResult::Continue;
        }
        if (start && matches!(name, "option" | "optgroup" | "hr"))
            || (!start
                && matches!(name, "select" | "optgroup" | "datalist")
                && self.stack.iter().rev().any(|f| f.name.as_ref() == name))
        {
            self.close("option");
            if name != "option" {
                self.close("optgroup");
            }
        }
        // End optional descendants before checking their owner's suppression
        // depth. The close helper stops at nested lists, tables and hidden nodes.
        let parent = self.stack.iter().rposition(|f| f.name.as_ref() == name);
        if start && ends_paragraph(name)
            || !start
                && parent
                    .is_some_and(|i| self.stack[i + 1..].iter().any(|f| f.name.as_ref() == "p"))
        {
            self.close("p");
        }
        if start || parent.is_some() {
            match (name, start) {
                ("li", true) | ("ol" | "ul" | "menu", false) => self.close("li"),
                ("dt" | "dd", true) | ("dl", false) => {
                    self.close("dt");
                    self.close("dd");
                }
                ("td" | "th", true)
                | ("tr" | "thead" | "tbody" | "tfoot", _)
                | ("table", false) => {
                    self.close("td");
                    self.close("th");
                    if !matches!(name, "td" | "th") && (start || name != "tr") {
                        self.close("tr");
                    }
                    if name == "table" || start && matches!(name, "thead" | "tbody" | "tfoot") {
                        for part in ["thead", "tbody", "tfoot"] {
                            self.close(part);
                        }
                    }
                }
                _ => {}
            }
        }
        let summary = start
            && name == "summary"
            && self
                .stack
                .last_mut()
                .is_some_and(|f| std::mem::take(&mut f.show_summary));
        let depth = if summary { 0 } else { self.depth() };
        let closed = matches!(name, "dialog" | "details")
            && !tag.attrs.iter().any(|a| a.name.local.as_ref() == "open");
        let raw = match name {
            "title" | "textarea" => Some(RawKind::Rcdata),
            "style" | "iframe" | "noembed" | "noframes" | "xmp" | "noscript" => {
                Some(RawKind::Rawtext)
            }
            "script" => Some(RawKind::ScriptData),
            _ => None,
        };
        let suppress = matches!(
            name,
            "form"
                | "select"
                | "datalist"
                | "option"
                | "button"
                | "template"
                | "object"
                | "svg"
                | "math"
                | "audio"
                | "video"
                | "canvas"
                | "plaintext"
        ) || (name == "dialog" && closed)
            || (raw.is_some() && name != "title")
            || tag.attrs.iter().any(|attr| match attr.name.local.as_ref() {
                "hidden" | "inert" | "popover" => true,
                "aria-hidden" => attr.value.trim().eq_ignore_ascii_case("true"),
                "style" => super::hidden_style(Some(&attr.value)),
                _ => false,
            });
        let boundary = ends_paragraph(name)
            || matches!(
                name,
                "title"
                    | "body"
                    | "caption"
                    | "tr"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "summary"
                    | "br"
            );
        if boundary && depth == 0 && (!start || !suppress) {
            if name != "tr" && self.stack.iter().any(|f| f.name.as_ref() == "tr") {
                self.line.push(' ');
            } else {
                self.flush();
            }
        }
        if tag.kind == EndTag {
            self.close(name);
            return TokenSinkResult::Continue;
        }
        if matches!(
            name,
            "area"
                | "base"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        ) {
            return TokenSinkResult::Continue;
        }
        if matches!(name, "td" | "th") && !self.hidden() && !suppress {
            self.line.push(' ');
        }
        if self.stack.len() >= 128 {
            self.rejected = true;
            return TokenSinkResult::Continue;
        }
        self.stack.push(Frame {
            show_summary: name == "details" && closed && depth == 0 && !suppress,
            depth: depth + usize::from(suppress || closed),
            name: tag.name,
        });
        raw.map_or(TokenSinkResult::Continue, TokenSinkResult::RawData)
    }
}

// Start tags that implicitly end a paragraph in HTML.
fn ends_paragraph(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "search"
            | "section"
            | "table"
            | "ul"
            | "li"
            | "dt"
            | "dd"
    )
}

struct Reader(RefCell<Text>);

impl TokenSink for Reader {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut text = self.0.borrow_mut();
        if !text.rejected {
            text.emitted |= !matches!(token, Token::ParseError(_));
            match token {
                CharacterTokens(s) if !text.hidden() => text.line.push_str(&s),
                TagToken(tag) => return text.tag(tag),
                _ => {}
            }
        }
        TokenSinkResult::Continue
    }
}

/// Return static text in source order. No browser error recovery or computed styles.
pub fn blocks(html: &str) -> Option<Vec<String>> {
    if html.is_empty()
        || html.len() > MAX_BYTES
        || html.contains('\0')
        || html.matches('<').count() > 65536
    {
        return None;
    }
    match tokenize(html, None) {
        Err(Reject::Unfinished) => recover(html),
        result => result.ok(),
    }
}

const PREFIX: &str = "msProbe";

struct Probe {
    name: String,
    marker: String,
    alternate: String,
    offset: usize,
    seen: bool,
}

/// Avoid charging thousands of separators in long data-* values as potential
/// attribute names. Match candidates only. The HTML tokenizer decides whether
/// each one really was the entire value of a double-quoted attribute.
fn recover(html: &str) -> Option<Vec<String>> {
    // Only consume openers. A short lookalike inside a quoted title can
    // end at the opening quote of a real attribute. Searches for the next
    // quote cover disjoint spans because each opener itself ends in one.
    let pattern = regex::Regex::new(r#"[ \t\n\r\x0C](data-[a-z0-9_-]{1,64})=""#).ok()?;
    let mut regions = Vec::new();
    for m in pattern.captures_iter(html) {
        let start = m.get(0)?.end();
        let rest = &html[start..];
        let len = rest.find('"').unwrap_or(rest.len());
        if len < 4096 {
            continue;
        }
        if len > 262144 || len == rest.len() || regions.len() == 16 || rest[..len].contains('<') {
            return None;
        }
        regions.push((m.get(1)?.as_str(), start..start + len));
    }
    if regions.is_empty() {
        return None;
    }
    // Chunk the empty-value control, then insert each marker into the
    // tokenizer queue. Marker width must never move unrelated separators.
    let mut control = String::with_capacity(html.len());
    let mut start = 0;
    let mut positions = Vec::new();
    for (name, range) in regions {
        control.push_str(&html[start..range.start]);
        positions.push((name, control.len()));
        start = range.end;
    }
    control.push_str(&html[start..]);
    let probe = |digit: u8| {
        let expected = positions
            .iter()
            .enumerate()
            .map(|(i, &(name, offset))| Probe {
                name: name.to_owned(),
                marker: format!("{PREFIX}{digit}{i}"),
                alternate: format!("{PREFIX}{}{i}", 1 - digit),
                offset,
                seen: false,
            })
            .collect();
        tokenize(&control, Some(expected)).ok()
    };
    let a = probe(0)?;
    (a == probe(1)?).then_some(a)
}

enum Reject {
    Unfinished,
    Invalid,
}

fn tokenize(html: &str, probes: Option<Vec<Probe>>) -> Result<Vec<String>, Reject> {
    let input = BufferQueue::default();
    let mut markers = probes
        .iter()
        .flatten()
        .map(|p| (p.offset, p.marker.clone()))
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let parser = Tokenizer::new(
        Reader(RefCell::new(Text {
            probes,
            ..Default::default()
        })),
        Default::default(),
    );
    // Attribute deduplication compares each name to its predecessors. Bound even
    // valueless attributes. Chunk boundaries depend only on the saved bytes.
    let mut rest = html;
    let mut outstanding = 0;
    while !rest.is_empty() {
        let (chunk, tail) = rest.split_at(rest.floor_char_boundary(rest.len().min(512)));
        let count = chunk
            .bytes()
            .filter(|b| b.is_ascii_whitespace() || matches!(b, b'=' | b'"' | b'\''))
            .count();
        outstanding += count;
        if outstanding > 1024 {
            return Err(Reject::Unfinished);
        }
        let mut at = html.len() - rest.len();
        let end = at + chunk.len();
        while let Some((pos, marker)) = markers.next_if(|(pos, _)| *pos < end) {
            if at < pos {
                input.push_back(html[at..pos].into());
            }
            input.push_back(marker.as_str().into());
            at = pos;
        }
        input.push_back(html[at..end].into());
        let _ = parser.feed(&input);
        let mut state = parser.sink.0.borrow_mut();
        if state.rejected {
            return Err(Reject::Invalid);
        }
        if std::mem::take(&mut state.emitted) {
            outstanding = count;
        }
        rest = tail;
    }
    parser.end();
    let mut text = parser.sink.0.into_inner();
    text.flush();
    (!text.rejected && text.probes.is_none_or(|v| v.iter().all(|p| p.seen)) && input.is_empty())
        .then_some(text.blocks)
        .ok_or(Reject::Invalid)
}
