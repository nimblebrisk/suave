// SPDX-License-Identifier: GPL-3.0-or-later
//! A small, tolerant KDL reader for niri configs.
//!
//! Suave only needs to *read* niri's config (current input settings, whether our include is
//! present) and to know where nodes start, so it can disable a few of them with `/-`. This
//! parser keeps byte offsets for that. It understands KDL v1 and v2 syntax: comments,
//! slashdash, quoted/raw strings, properties, type annotations and line continuations.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    /// A bare word that isn't a keyword or number.
    Ident(String),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Ident(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub args: Vec<Value>,
    pub props: Vec<(String, Value)>,
    pub children: Vec<Node>,
    /// Byte offset where the node starts in the source.
    pub start: usize,
    /// Byte offset just past the node's last entry or closing brace (before any `;`).
    pub end: usize,
}

impl Node {
    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.args.get(i)
    }

    /// The last child with this name (later nodes win in niri).
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().rev().find(|n| n.name == name)
    }

    pub fn has_child(&self, name: &str) -> bool {
        self.children.iter().any(|n| n.name == name)
    }
}

/// Follows a path of node names from the top level, taking the last match at each step.
pub fn find<'a>(nodes: &'a [Node], path: &[&str]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let mut node = nodes.iter().rev().find(|n| n.name == *first)?;
    for name in rest {
        node = node.child(name)?;
    }
    Some(node)
}

/// Parses a KDL document. Returns an error message with the byte offset on failure.
pub fn parse(src: &str) -> Result<Vec<Node>, String> {
    let mut p = Parser { s: src, i: 0 };
    p.nodes(false)
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

fn is_ident_char(c: char) -> bool {
    !(c.is_whitespace() || "(){}[]/\\\";=".contains(c))
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn starts(&self, pat: &str) -> bool {
        self.rest().starts_with(pat)
    }
    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.i += c.len_utf8();
        }
    }
    fn err<T>(&self, msg: &str) -> Result<T, String> {
        Err(format!("{msg} at byte {}", self.i))
    }

    fn skip_block_comment(&mut self) -> Result<(), String> {
        // Assumes we're at "/*". Block comments nest.
        let mut depth = 0;
        while !self.rest().is_empty() {
            if self.starts("/*") {
                depth += 1;
                self.i += 2;
            } else if self.starts("*/") {
                depth -= 1;
                self.i += 2;
                if depth == 0 {
                    return Ok(());
                }
            } else {
                self.bump();
            }
        }
        self.err("unterminated block comment")
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
        }
    }

    /// Skips spaces, block comments and line continuations, but not newlines.
    fn skip_inline(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() && c != '\n' && c != '\r' => self.bump(),
                Some('/') if self.starts("/*") => self.skip_block_comment()?,
                Some('\\') => {
                    // Line continuation: backslash, optional comment, newline.
                    self.bump();
                    self.skip_inline()?;
                    if self.starts("//") {
                        self.skip_line();
                    }
                    if self.peek() == Some('\r') {
                        self.bump();
                    }
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// Skips everything that can separate nodes.
    fn skip_between_nodes(&mut self) -> Result<(), String> {
        loop {
            self.skip_inline()?;
            match self.peek() {
                Some('\n' | '\r' | ';') => self.bump(),
                Some('/') if self.starts("//") => self.skip_line(),
                _ => return Ok(()),
            }
        }
    }

    fn nodes(&mut self, nested: bool) -> Result<Vec<Node>, String> {
        let mut out = Vec::new();
        loop {
            self.skip_between_nodes()?;
            match self.peek() {
                None if nested => return self.err("missing '}'"),
                None => return Ok(out),
                Some('}') if nested => {
                    self.bump();
                    return Ok(out);
                }
                Some('}') => return self.err("unexpected '}'"),
                _ => {}
            }
            let discard = self.starts("/-");
            if discard {
                self.i += 2;
                self.skip_between_nodes()?;
            }
            let node = self.node()?;
            if !discard {
                out.push(node);
            }
        }
    }

    fn skip_type_annotation(&mut self) -> Result<(), String> {
        if self.peek() == Some('(') {
            while let Some(c) = self.peek() {
                self.bump();
                if c == ')' {
                    return Ok(());
                }
            }
            return self.err("unterminated type annotation");
        }
        Ok(())
    }

    fn node(&mut self) -> Result<Node, String> {
        let start = self.i;
        self.skip_type_annotation()?;
        let name = match self.value()? {
            Value::Str(s) | Value::Ident(s) => s,
            other => return self.err(&format!("invalid node name {other:?}")),
        };
        let mut node =
            Node { name, args: Vec::new(), props: Vec::new(), children: Vec::new(), start, end: self.i };
        loop {
            self.skip_inline()?;
            match self.peek() {
                None | Some('\n' | '\r' | ';') => {
                    if self.peek() == Some(';') {
                        self.bump();
                    }
                    return Ok(node);
                }
                Some('}') => return Ok(node),
                Some('/') if self.starts("//") => {
                    self.skip_line();
                    return Ok(node);
                }
                Some('{') => {
                    self.bump();
                    node.children = self.nodes(true)?;
                    node.end = self.i;
                    return Ok(node);
                }
                _ => {
                    let discard = self.starts("/-");
                    if discard {
                        self.i += 2;
                        self.skip_inline()?;
                        if self.peek() == Some('{') {
                            self.bump();
                            self.nodes(true)?;
                            continue;
                        }
                    }
                    self.entry(&mut node, discard)?;
                    node.end = self.i;
                }
            }
        }
    }

    /// An argument or a `key=value` property.
    fn entry(&mut self, node: &mut Node, discard: bool) -> Result<(), String> {
        self.skip_type_annotation()?;
        let first = self.value()?;
        let save = self.i;
        self.skip_inline()?;
        if self.peek() == Some('=') {
            self.bump();
            self.skip_inline()?;
            self.skip_type_annotation()?;
            let value = self.value()?;
            if !discard {
                let key = match first {
                    Value::Str(s) | Value::Ident(s) => s,
                    other => format!("{other:?}"),
                };
                node.props.push((key, value));
            }
        } else {
            self.i = save;
            if !discard {
                node.args.push(first);
            }
        }
        Ok(())
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            Some('"') => self.quoted().map(Value::Str),
            Some('r') if self.raw_string_ahead(1) => {
                self.bump();
                self.raw().map(Value::Str)
            }
            Some('#') if self.raw_string_ahead(0) => self.raw().map(Value::Str),
            Some(c) if is_ident_char(c) || c == '#' => {
                let start = self.i;
                while self.peek().is_some_and(|c| is_ident_char(c) || c == '#') {
                    self.bump();
                }
                let word = &self.s[start..self.i];
                Ok(match word {
                    "true" | "#true" => Value::Bool(true),
                    "false" | "#false" => Value::Bool(false),
                    "null" | "#null" => Value::Null,
                    _ => match word.replace('_', "").parse::<f64>() {
                        Ok(n) if word.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c)) => Value::Num(n),
                        _ => Value::Ident(word.to_string()),
                    },
                })
            }
            _ => self.err("expected a value"),
        }
    }

    /// Whether a raw string (`#"`, `##"`...) starts `offset` bytes ahead.
    fn raw_string_ahead(&self, offset: usize) -> bool {
        let rest = &self.rest()[offset.min(self.rest().len())..];
        let hashes = rest.chars().take_while(|c| *c == '#').count();
        rest[hashes..].starts_with('"') && (hashes > 0 || offset == 1)
    }

    fn raw(&mut self) -> Result<String, String> {
        let hashes = self.rest().chars().take_while(|c| *c == '#').count();
        self.i += hashes + 1; // the hashes and the opening quote
        let close = format!("\"{}", "#".repeat(hashes));
        match self.rest().find(&close) {
            Some(end) => {
                let text = self.rest()[..end].to_string();
                self.i += end + close.len();
                Ok(text)
            }
            None => self.err("unterminated raw string"),
        }
    }

    fn quoted(&mut self) -> Result<String, String> {
        self.bump(); // opening quote
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return self.err("unterminated string"),
                Some('"') => {
                    self.bump();
                    return Ok(out);
                }
                Some('\\') => {
                    self.bump();
                    let c = self.peek().unwrap_or('\\');
                    self.bump();
                    match c {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        's' => out.push(' '),
                        'u' if self.peek() == Some('{') => {
                            let end = self.rest().find('}').unwrap_or(0);
                            let hex = &self.rest()[1..end.max(1)];
                            if let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                                out.push(ch);
                            }
                            self.i += end + 1;
                        }
                        c if c.is_whitespace() => {
                            // KDL v2 whitespace escape: skip all following whitespace.
                            while self.peek().is_some_and(char::is_whitespace) {
                                self.bump();
                            }
                        }
                        other => out.push(other),
                    }
                }
                Some(c) => {
                    out.push(c);
                    self.bump();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        let src = r##"
// comment
input {
    keyboard { xkb { layout "us,de"; options "grp:alt_shift_toggle"; } }
    touchpad {
        tap
        /- natural-scroll
        accel-speed 0.2
        scroll-method "two-finger"
    }
}
/* block /* nested */ comment */
output "eDP-1" { scale 1.25; position x=1280 y=0; }
binds {
    XF86AudioRaiseVolume allow-when-locked=true { spawn "wpctl" "set-volume" "@DEFAULT_AUDIO_SINK@" "0.1+"; }
    Mod+T hotkey-overlay-title=r#"Open a "Terminal""# { spawn "alacritty"; }
}
include "suave.kdl"
"##;
        let doc = parse(src).unwrap();
        let tp = find(&doc, &["input", "touchpad"]).unwrap();
        assert!(tp.has_child("tap"));
        assert!(!tp.has_child("natural-scroll"));
        assert_eq!(tp.child("accel-speed").unwrap().arg(0).unwrap().as_f64(), Some(0.2));
        let xkb = find(&doc, &["input", "keyboard", "xkb"]).unwrap();
        assert_eq!(xkb.child("layout").unwrap().arg(0).unwrap().as_str(), Some("us,de"));
        let out = doc.iter().find(|n| n.name == "output").unwrap();
        assert_eq!(out.arg(0).unwrap().as_str(), Some("eDP-1"));
        let pos = out.child("position").unwrap();
        assert_eq!(pos.props[0], ("x".into(), Value::Num(1280.0)));
        let binds = find(&doc, &["binds"]).unwrap();
        assert_eq!(binds.children[0].props[0].1, Value::Bool(true));
        assert_eq!(binds.children[1].name, "Mod+T");
        assert_eq!(binds.children[1].props[0].1.as_str(), Some("Open a \"Terminal\""));
        assert_eq!(doc.last().unwrap().name, "include");
        // Offsets point at the node name.
        assert!(src[tp.child("tap").unwrap().start..].starts_with("tap"));
    }

    #[test]
    fn single_line_blocks_have_offsets() {
        let src = "input { touchpad { tap; natural-scroll } }";
        let doc = parse(src).unwrap();
        let tp = find(&doc, &["input", "touchpad"]).unwrap();
        assert!(src[tp.children[1].start..].starts_with("natural-scroll"));
        assert_eq!(&src[tp.children[1].start..tp.children[1].end], "natural-scroll");
        assert_eq!(&src[tp.start..tp.end], "touchpad { tap; natural-scroll }");
    }

    #[test]
    fn niri_default_config_parses() {
        let Ok(src) = std::fs::read_to_string("/usr/share/doc/niri/default-config.kdl") else { return };
        let doc = parse(&src).expect("default config parses");
        assert!(find(&doc, &["input", "touchpad"]).is_some());
        assert!(find(&doc, &["binds"]).unwrap().children.len() > 20);
    }

    #[test]
    fn errors_dont_panic() {
        for bad in ["input {", "}", "a \"unterminated", "/* open", "a (b"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
