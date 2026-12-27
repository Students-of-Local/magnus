//! Tokenize once without a DOM, CSS engine, resource loader or script execution.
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
                            ("li", "ol" | "ul" | "menu") | ("td" | "th" | "tr" | "p", "table")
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
        let name = tag.name.as_ref();
        let start = tag.kind != EndTag;
        if start
            && tag.self_closing
            && (matches!(name, "svg" | "math")
                || self.stack.iter().any(|f| f.name.as_ref() == "svg"))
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
        if start {
            if ends_paragraph(name) {
                self.close("p");
            }
            if matches!(name, "li" | "tr") {
                self.close(name);
            }
            if matches!(name, "th" | "td") {
                self.close("td");
                self.close("th");
            }
        }
        // An optional paragraph end can immediately precede its parent end.
        if !start
            && let Some(i) = self.stack.iter().rposition(|f| f.name.as_ref() == name)
            && self.stack[i + 1..].iter().any(|f| f.name.as_ref() == "p")
        {
            self.close("p");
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
        let boundary = matches!(
            name,
            "p" | "div"
                | "title"
                | "body"
                | "main"
                | "article"
                | "section"
                | "aside"
                | "footer"
                | "header"
                | "nav"
                | "pre"
                | "li"
                | "ol"
                | "ul"
                | "dl"
                | "dt"
                | "dd"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "blockquote"
                | "figure"
                | "figcaption"
                | "table"
                | "caption"
                | "tr"
                | "hr"
                | "dialog"
                | "details"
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
    let input = BufferQueue::default();
    let parser = Tokenizer::new(Reader(RefCell::default()), Default::default());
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
            return None;
        }
        input.push_back(chunk.into());
        let _ = parser.feed(&input);
        let mut state = parser.sink.0.borrow_mut();
        if state.rejected {
            return None;
        }
        if std::mem::take(&mut state.emitted) {
            outstanding = count;
        }
        rest = tail;
    }
    parser.end();
    let mut text = parser.sink.0.into_inner();
    text.flush();
    (!text.rejected && input.is_empty()).then_some(text.blocks)
}
