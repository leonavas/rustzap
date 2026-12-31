// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The little JSON this library needs: app state indexes and MEX (GraphQL) answers.

const MAX_DEPTH: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Invalid;

type Result<T> = std::result::Result<T, Invalid>;

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// The next byte that is not white space, which stays unread.
    pub fn peek(&mut self) -> Option<u8> {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.data.get(self.pos) {
            self.pos += 1;
        }
        self.data.get(self.pos).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.pos += usize::from(found);
        found
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.take(byte) { Ok(()) } else { Err(Invalid) }
    }

    pub fn end(mut self) -> Result<()> {
        if self.peek().is_none() { Ok(()) } else { Err(Invalid) }
    }

    pub fn array(&mut self, mut item: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        self.expect(b'[')?;
        if self.take(b']') {
            return Ok(());
        }
        loop {
            item(self)?;
            if !self.take(b',') {
                return self.expect(b']');
            }
        }
    }

    /// `member` must read the value of each key, with `skip` when it is of no use.
    pub fn object(&mut self, mut member: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<()> {
        self.expect(b'{')?;
        if self.take(b'}') {
            return Ok(());
        }
        loop {
            let key = self.string()?;
            self.expect(b':')?;
            member(self, &key)?;
            if !self.take(b',') {
                return self.expect(b'}');
            }
        }
    }

    pub fn string(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            let rest = self.data.get(self.pos..).ok_or(Invalid)?;
            let plain = rest.iter().position(|&b| b == b'"' || b == b'\\' || b < 0x20).ok_or(Invalid)?;
            out.extend_from_slice(&rest[..plain]);
            self.pos += plain + 1;
            match rest[plain] {
                b'"' => break,
                b'\\' => self.escape(&mut out)?,
                _ => return Err(Invalid),
            }
        }
        Ok(String::from_utf8(out).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
    }

    fn escape(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let &kind = self.data.get(self.pos).ok_or(Invalid)?;
        self.pos += 1;
        out.push(match kind {
            b'"' | b'\\' | b'/' => kind,
            b'b' => 8,
            b'f' => 12,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'u' => {
                let mut code = self.hex4()?;
                if (0xd800..0xdc00).contains(&code) && self.data.get(self.pos..self.pos + 2) == Some(b"\\u") {
                    let start = self.pos;
                    self.pos += 2;
                    match self.hex4()? {
                        low @ 0xdc00..0xe000 => code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00),
                        _ => self.pos = start,
                    }
                }
                let letter = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
                out.extend_from_slice(letter.encode_utf8(&mut [0; 4]).as_bytes());
                return Ok(());
            }
            _ => return Err(Invalid),
        });
        Ok(())
    }

    fn hex4(&mut self) -> Result<u32> {
        let digits = self.data.get(self.pos..self.pos + 4).ok_or(Invalid)?;
        self.pos += 4;
        digits.iter().try_fold(0, |code, &digit| Ok(code << 4 | char::from(digit).to_digit(16).ok_or(Invalid)?))
    }

    /// The raw text of the next value, of any type.
    pub fn raw(&mut self) -> Result<&'a [u8]> {
        self.peek();
        let start = self.pos;
        self.value(0)?;
        Ok(&self.data[start..self.pos])
    }

    pub fn skip(&mut self) -> Result<()> {
        self.value(0)
    }

    /// A whole number, or a text with one. Anything else is skipped and gives `None`.
    pub fn number(&mut self) -> Result<Option<i64>> {
        if self.peek() == Some(b'"') {
            return Ok(self.string()?.parse().ok());
        }
        Ok(std::str::from_utf8(self.raw()?).ok().and_then(|text| text.parse().ok()))
    }

    /// Text, or `None` for `null`.
    pub fn text(&mut self) -> Result<Option<String>> {
        if self.peek() == Some(b'"') { self.string().map(Some) } else { self.skip().map(|()| None) }
    }

    fn value(&mut self, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Invalid);
        }
        match self.peek().ok_or(Invalid)? {
            b'{' => self.object(|reader, _| reader.value(depth + 1)),
            b'[' => self.array(|reader| reader.value(depth + 1)),
            b'"' => self.string().map(drop),
            _ => {
                let rest = &self.data[self.pos..];
                let len = rest
                    .iter()
                    .position(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'E' | b'+' | b'-' | b'.'))
                    .unwrap_or(rest.len());
                self.pos += len;
                let word = &rest[..len];
                if is_number(word) || matches!(word, b"true" | b"false" | b"null") { Ok(()) } else { Err(Invalid) }
            }
        }
    }
}

fn is_number(word: &[u8]) -> bool {
    let digits = |word: &mut &[u8]| {
        let count = word.iter().take_while(|b| b.is_ascii_digit()).count();
        *word = &word[count..];
        count > 0
    };
    let mut rest = word.strip_prefix(b"-").unwrap_or(word);
    if !digits(&mut rest) {
        return false;
    }
    if let Some(fraction) = rest.strip_prefix(b".") {
        rest = fraction;
        if !digits(&mut rest) {
            return false;
        }
    }
    if let [b'e' | b'E', exponent @ ..] = rest {
        rest = exponent.strip_prefix(b"+").or(exponent.strip_prefix(b"-")).unwrap_or(exponent);
        if !digits(&mut rest) {
            return false;
        }
    }
    rest.is_empty()
}

/// The same escapes as Go's `encoding/json`: the index MAC covers these bytes.
pub(crate) fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for letter in text.chars() {
        match letter {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..='\u{1f}' | '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str("\\u");
                for shift in [12, 8, 4, 0] {
                    out.push(char::from(b"0123456789abcdef"[(letter as usize >> shift) & 15]));
                }
            }
            _ => out.push(letter),
        }
    }
    out.push('"');
}

pub(crate) fn strings(data: &[u8]) -> Result<Vec<String>> {
    let mut reader = Reader::new(data);
    let mut out = Vec::with_capacity(4);
    reader.array(|reader| {
        out.push(reader.string()?);
        Ok(())
    })?;
    reader.end()?;
    Ok(out)
}

pub(crate) fn write_strings(items: &[String]) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(&mut out, item);
    }
    out.push(']');
    out
}
