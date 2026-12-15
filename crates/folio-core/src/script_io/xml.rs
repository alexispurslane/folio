//! Minimal strict zero-dependency XML DOM parser and entity helpers shared by
//! Final Draft (`.fdx`) and Fade In / Open Screenplay Format (`.fadein` / `.osf`).

/// Maximum XML element nesting depth allowed to prevent stack overflow on malformed/fuzz inputs.
const MAX_XML_DEPTH: usize = 128;

#[derive(Debug)]
pub(super) struct XmlElement {
    pub(super) name: String,
    pub(super) attrs: Vec<(String, String)>,
    pub(super) children: Vec<XmlNode>,
}

impl XmlElement {
    pub(super) fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub(super) fn find_child(&self, name: &str) -> Option<&XmlElement> {
        self.children.iter().find_map(|c| match c {
            XmlNode::Element(el) if el.name.eq_ignore_ascii_case(name) => Some(el),
            _ => None,
        })
    }
}

#[derive(Debug)]
pub(super) enum XmlNode {
    Element(XmlElement),
    Text(String),
}

pub(super) fn collect_element_text(el: &XmlElement) -> String {
    let mut out = String::new();
    for child in &el.children {
        if let XmlNode::Text(t) = child {
            out.push_str(t);
        }
    }
    out
}

pub(super) fn collect_plain_text(el: &XmlElement) -> String {
    let mut out = String::new();
    for child in &el.children {
        match child {
            XmlNode::Text(t) => out.push_str(t),
            XmlNode::Element(sub) => {
                if !out.is_empty()
                    && (sub.name.eq_ignore_ascii_case("Paragraph")
                        || sub.name.eq_ignore_ascii_case("para"))
                {
                    out.push('\n');
                }
                out.push_str(&collect_plain_text(sub));
            }
        }
    }
    out
}

fn is_valid_xml10_char(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n'
            | '\r'
            | '\u{0020}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'..='\u{10FFFF}'
    )
}

pub(super) fn strip_illegal_xml10_chars(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().all(is_valid_xml10_char) {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(s.chars().filter(|&ch| is_valid_xml10_char(ch)).collect())
    }
}

pub(super) fn write_xml_escaped(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            ch if is_valid_xml10_char(ch) => out.push(ch),
            _ => {}
        }
    }
}

pub(super) fn unescape_xml_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            out.push_str(&rest[amp..]);
            rest = "";
            break;
        };
        let entity = &after[..semi];
        if let Some(decoded) = decode_xml_entity(entity) {
            out.push(decoded);
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let num = entity.strip_prefix('#')?;
            let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                num.parse::<u32>().ok()?
            };
            char::from_u32(code)
        }
    }
}

struct XmlParser<'a> {
    src: &'a str,
    pos: usize,
}

pub(super) fn parse_xml_document(src: &str) -> Result<XmlElement, String> {
    let mut parser = XmlParser { src, pos: 0 };
    parser.skip_misc()?;
    let root = parser.parse_element(0)?;
    parser.skip_misc()?;
    if parser.pos < parser.src.len() {
        return Err("unexpected trailing content after root XML element".to_owned());
    }
    Ok(root)
}

impl<'a> XmlParser<'a> {
    #[inline]
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws(&mut self) {
        let r = self.rest();
        self.pos += r.len() - r.trim_start().len();
    }

    fn skip_misc(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.rest().starts_with("<!--") {
                let end = self.rest()[4..]
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_owned())?;
                self.pos += 4 + end + 3;
            } else if self.rest().starts_with("<?") {
                let end = self.rest()[2..]
                    .find("?>")
                    .ok_or_else(|| "unterminated XML processing instruction".to_owned())?;
                self.pos += 2 + end + 2;
            } else if self.rest().starts_with("<!DOCTYPE") {
                let end = self.rest()[9..]
                    .find('>')
                    .ok_or_else(|| "unterminated DOCTYPE declaration".to_owned())?;
                self.pos += 9 + end + 1;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_name(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("expected XML name at byte {}", self.pos));
        }
        Ok(self.src[start..self.pos].to_owned())
    }

    fn parse_attrs(&mut self) -> Result<(Vec<(String, String)>, bool), String> {
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            if self.rest().starts_with("/>") {
                self.pos += 2;
                return Ok((attrs, true));
            }
            if self.rest().starts_with('>') {
                self.pos += 1;
                return Ok((attrs, false));
            }
            if self.rest().is_empty() {
                return Err("unexpected EOF inside XML start tag".to_owned());
            }
            let key = self.parse_name()?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(format!("expected '=' after attribute {key}"));
            }
            self.pos += 1;
            self.skip_ws();
            let quote = self
                .rest()
                .chars()
                .next()
                .filter(|&c| c == '"' || c == '\'')
                .ok_or_else(|| format!("expected quoted attribute value for {key}"))?;
            self.pos += 1;
            let val_start = self.pos;
            let close_rel = self
                .rest()
                .find(quote)
                .ok_or_else(|| format!("unterminated attribute value for {key}"))?;
            let raw_val = &self.src[val_start..val_start + close_rel];
            self.pos = val_start + close_rel + 1;
            attrs.push((key, unescape_xml_entities(raw_val)));
        }
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlElement, String> {
        if depth >= MAX_XML_DEPTH {
            return Err("XML nesting depth limit exceeded".to_owned());
        }
        if !self.rest().starts_with('<')
            || self.rest().starts_with("</")
            || self.rest().starts_with("<!")
            || self.rest().starts_with("<?")
        {
            return Err(format!("expected XML start tag at byte {}", self.pos));
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let (attrs, self_closing) = self.parse_attrs()?;
        if self_closing {
            return Ok(XmlElement {
                name,
                attrs,
                children: Vec::new(),
            });
        }

        let mut children = Vec::new();
        loop {
            if self.rest().is_empty() {
                return Err(format!("unclosed XML element <{name}>"));
            }
            if self.rest().starts_with("</") {
                self.pos += 2;
                let close_name = self.parse_name()?;
                self.skip_ws();
                if !self.rest().starts_with('>') {
                    return Err(format!("expected '>' closing </{close_name}>"));
                }
                self.pos += 1;
                if close_name != name {
                    return Err(format!(
                        "mismatched closing tag </{close_name}> for <{name}>"
                    ));
                }
                break;
            }
            if self.rest().starts_with("<!--") {
                let end = self.rest()[4..]
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_owned())?;
                self.pos += 4 + end + 3;
            } else if self.rest().starts_with("<![CDATA[") {
                let end = self.rest()[9..]
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA section".to_owned())?;
                children.push(XmlNode::Text(self.rest()[9..9 + end].to_owned()));
                self.pos += 9 + end + 3;
            } else if self.rest().starts_with("<?") {
                let end = self.rest()[2..]
                    .find("?>")
                    .ok_or_else(|| "unterminated XML processing instruction".to_owned())?;
                self.pos += 2 + end + 2;
            } else if self.rest().starts_with('<') {
                children.push(XmlNode::Element(self.parse_element(depth + 1)?));
            } else {
                let next_lt = self.rest().find('<').unwrap_or(self.rest().len());
                let raw_text = &self.rest()[..next_lt];
                self.pos += next_lt;
                children.push(XmlNode::Text(unescape_xml_entities(raw_text)));
            }
        }

        Ok(XmlElement {
            name,
            attrs,
            children,
        })
    }
}
