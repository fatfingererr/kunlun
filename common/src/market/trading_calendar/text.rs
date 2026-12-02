//! Text handling for the exchange pages: character normalization, HTML to plain text, and the
//! links of a page.
//!
//! The SSE pages are server-rendered UTF-8 HTML. [`html_to_text`] drops comments, `script` and
//! `style` elements and every tag (block-level tags become line breaks), decodes the common
//! character references and applies [`normalize`]; plain text passes through unchanged apart from
//! that normalization. [`extract_links`] reads every `<a … href="…">…</a>` (tag and attribute
//! names case-insensitive, attributes in any order, double, single or no quotes).

/// One link of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The `href` attribute, character references decoded, trimmed
    pub href: String,
    /// The `title` attribute, decoded and normalized; empty when absent
    pub title: String,
    /// The link's text: tags removed, decoded, normalized, whitespace collapsed
    pub text: String,
    /// Byte offset of `<a` in the page
    pub start: usize,
    /// Byte offset just past `</a>` (past the opening tag when the element is not closed)
    pub end: usize,
}

/// Normalize characters: full-width digits become ASCII digits; the ideographic space, the
/// no-break space and tabs become spaces; `\r\n` and lone `\r` become `\n`; a byte-order mark is
/// dropped.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{FF10}'..='\u{FF19}' => {
                out.push(char::from(b'0' + ((c as u32) - 0xff10) as u8));
            }
            '\u{3000}' | '\u{00A0}' | '\t' => out.push(' '),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\u{FEFF}' => {}
            _ => out.push(c),
        }
    }
    out
}

/// Decode the character references the pages use: `&nbsp;` (to U+00A0), `&amp;`, `&lt;`, `&gt;`,
/// `&quot;`, `&apos;`, `&ensp;`, `&emsp;`, `&thinsp;` and numeric references (`&#39;`, `&#x3000;`).
/// Anything else is kept as written.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        let semi = tail.char_indices().take(12).find(|&(_, c)| c == ';').map(|(k, _)| k);
        let decoded = semi.and_then(|k| entity_char(&tail[1..k]).map(|c| (c, k)));
        match decoded {
            Some((c, k)) => {
                out.push(c);
                rest = &tail[k + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity_char(name: &str) -> Option<char> {
    match name {
        "nbsp" => Some('\u{00A0}'),
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "ensp" | "emsp" | "thinsp" => Some(' '),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// Plain text of an HTML page (see the module documentation): one line per block, every line
/// trimmed with its runs of whitespace collapsed to one space, empty lines dropped.
pub fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut raw = String::with_capacity(html.len() / 2);
    let mut i = 0;
    while i < html.len() {
        if bytes[i] != b'<' {
            let next = html[i..].find('<').map_or(html.len(), |p| i + p);
            raw.push_str(&html[i..next]);
            i = next;
            continue;
        }
        if lower[i..].starts_with("<!--") {
            i = lower[i + 4..].find("-->").map_or(html.len(), |p| i + 4 + p + 3);
            continue;
        }
        let Some(tag) = tag_at(&lower, i) else {
            raw.push('<');
            i += 1;
            continue;
        };
        if !tag.closing && (tag.name == "script" || tag.name == "style") {
            let close = format!("</{}", tag.name);
            i = match lower[tag.end..].find(&close) {
                Some(p) => tag_end(&lower, tag.end + p).unwrap_or(html.len()),
                None => html.len(),
            };
            continue;
        }
        if is_block(tag.name) {
            raw.push('\n');
        }
        i = tag.end;
    }
    let text = normalize(&decode_entities(&raw));
    text.lines()
        .map(collapse_whitespace)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every link of a page, in page order.
pub fn extract_links(html: &str) -> Vec<Link> {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut links = Vec::new();
    let mut i = 0;
    while let Some(p) = lower[i..].find("<a") {
        let start = i + p;
        let after = start + 2;
        let is_anchor = bytes.get(after).is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
        if !is_anchor {
            i = after;
            continue;
        }
        let Some(open_end) = tag_end(&lower, start) else {
            break;
        };
        let attrs = parse_attributes(&html[after..open_end - 1]);
        let attr = |name: &str| attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        let (inner_end, end) = match lower[open_end..].find("</a") {
            Some(q) => {
                let close = open_end + q;
                (close, tag_end(&lower, close).unwrap_or(html.len()))
            }
            None => (open_end, open_end),
        };
        if let Some(href) = attr("href") {
            links.push(Link {
                href: decode_entities(href).trim().to_string(),
                title: collapse_whitespace(&normalize(&decode_entities(attr("title").unwrap_or("")))),
                text: collapse_whitespace(&html_to_text(&html[open_end..inner_end])),
                start,
                end,
            });
        }
        i = end.max(after);
    }
    links
}

/// Trim and collapse every run of whitespace (line breaks included) to one space.
pub fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Tag<'a> {
    name: &'a str,
    closing: bool,
    end: usize,
}

/// The tag starting at byte `i` (a `<`) of the lower-cased page; `None` when the `<` does not
/// start a tag.
fn tag_at(lower: &str, i: usize) -> Option<Tag<'_>> {
    let bytes = lower.as_bytes();
    let mut j = i + 1;
    let closing = bytes.get(j) == Some(&b'/');
    if closing {
        j += 1;
    }
    let name_start = j;
    while bytes
        .get(j)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'!' || *b == b'-')
    {
        j += 1;
    }
    let first = *bytes.get(name_start)?;
    if j == name_start || !(first.is_ascii_alphabetic() || first == b'!') {
        return None;
    }
    let end = tag_end(lower, i)?;
    Some(Tag {
        name: &lower[name_start..j],
        closing,
        end,
    })
}

/// Byte offset just past the `>` that closes the tag starting at byte `i`, skipping quoted
/// attribute values.
fn tag_end(lower: &str, i: usize) -> Option<usize> {
    let mut quote = None;
    for (k, b) in lower.as_bytes().iter().enumerate().skip(i + 1) {
        match (quote, *b) {
            (Some(q), b) if b == q => {
                quote = None;
            }
            (Some(_), _) => {}
            (None, b'"' | b'\'') => {
                quote = Some(*b);
            }
            (None, b'>') => {
                return Some(k + 1);
            }
            _ => {}
        }
    }
    None
}

/// Attributes of an opening tag (the text between the tag name and `>`): lower-cased names with
/// their raw values (an attribute without a value has an empty one).
fn parse_attributes(s: &str) -> Vec<(String, String)> {
    let bytes = s.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0;
    loop {
        while bytes.get(i).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while bytes
            .get(i)
            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'=' && *b != b'/')
        {
            i += 1;
        }
        let name = s[name_start..i].to_ascii_lowercase();
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let mut value = String::new();
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            match bytes.get(i) {
                Some(&q) if q == b'"' || q == b'\'' => {
                    let value_start = i + 1;
                    let value_end = s[value_start..].find(q as char).map_or(s.len(), |p| value_start + p);
                    value = s[value_start..value_end].to_string();
                    i = (value_end + 1).min(s.len());
                }
                _ => {
                    let value_start = i;
                    while bytes.get(i).is_some_and(|b| !b.is_ascii_whitespace()) {
                        i += 1;
                    }
                    value = s[value_start..i].to_string();
                }
            }
        }
        if !name.is_empty() {
            attrs.push((name, value));
        }
    }
    attrs
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "br"
            | "li"
            | "ul"
            | "ol"
            | "dl"
            | "dd"
            | "dt"
            | "tr"
            | "td"
            | "th"
            | "table"
            | "tbody"
            | "thead"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "title"
            | "blockquote"
            | "pre"
            | "hr"
            | "body"
            | "head"
            | "html"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_maps_full_width_digits_and_spaces() {
        assert_eq!(normalize("１月１０日\u{3000}a\u{00A0}b\tc"), "1月10日 a b c");
        assert_eq!(normalize("\u{FEFF}a\r\nb\rc"), "a\nb\nc");
    }

    #[test]
    fn decode_entities_handles_named_and_numeric_references() {
        assert_eq!(
            decode_entities("a&nbsp;b&amp;c&lt;d&gt;&quot;&#39;&#x41;&#20013;"),
            "a\u{00A0}b&c<d>\"'A中"
        );
        assert_eq!(decode_entities("AT&T &unknown; & x"), "AT&T &unknown; & x");
        assert_eq!(decode_entities("tail &amp"), "tail &amp");
    }

    #[test]
    fn html_to_text_breaks_blocks_and_drops_scripts() {
        let html = "<html><head><title>T</title><script>var a = '<p>no</p>';</script>\
                    <style>p{}</style></head><body><!-- <p>hidden</p> -->\
                    <P style=\"x\">（一）元旦：１月１日&nbsp;休市</P><p>二<br/>三</p>a < b</body></html>";
        assert_eq!(html_to_text(html), "T\n（一）元旦：1月1日 休市\n二\n三\na < b");
    }

    #[test]
    fn html_to_text_keeps_plain_text() {
        assert_eq!(html_to_text("第一行\n\n  第二行  有空白  \n"), "第一行\n第二行 有空白");
    }

    #[test]
    fn extract_links_reads_attributes_in_any_form() {
        let html = r#"<abbr>x</abbr><a href="/a.shtml" title="甲 &amp; 乙">  <b>甲</b>
            乙 </a><A TARGET=_blank HREF='/b.shtml'>B</A><a href=/c.shtml>C</a><a name="x">no href</a><area href="/z">"#;
        let links = extract_links(html);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].href, "/a.shtml");
        assert_eq!(links[0].title, "甲 & 乙");
        assert_eq!(links[0].text, "甲 乙");
        assert_eq!(&html[links[0].start..links[0].start + 2], "<a");
        assert!(html[..links[0].end].ends_with("</a>"));
        assert_eq!(
            (links[1].href.as_str(), links[1].title.as_str(), links[1].text.as_str()),
            ("/b.shtml", "", "B")
        );
        assert_eq!(links[2].href, "/c.shtml");
        assert_eq!(links[2].text, "C");
    }

    #[test]
    fn extract_links_handles_an_unclosed_link() {
        let links = extract_links("<a href=\"/x\">open");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].text, "");
        assert!(extract_links("<a href=\"/x\"").is_empty());
    }
}
