//! Byte-level tokens of a PDF content stream: the operands and operators of its instructions,
//! and each inline image whole. Nothing is decoded into numbers or strings; a token is a slice
//! of the stream, so the cost follows the size of the bytes, not the number of instructions.

/// One token of a content stream, as the bytes it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token<'a> {
    /// A number, name, string, array, dictionary, boolean or null: a value an operator takes.
    Operand(&'a [u8]),
    /// An operator, such as `BT` or `Tj`.
    Keyword(&'a [u8]),
    /// A whole inline image, from `BI` through its `EI`.
    Inline(&'a [u8]),
}

/// The stream cannot be followed: an unterminated string, array, dictionary or inline image,
/// or a delimiter where no value can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

/// Reads the tokens of a content stream in order, skipping white space and comments.
pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.src.get(at).copied()
    }

    fn slice(&self, from: usize, to: usize) -> &'a [u8] {
        self.src.get(from..to).unwrap_or(&[])
    }

    /// The end of the run of regular bytes (not white space, not a delimiter) from `at`.
    fn word_end(&self, mut at: usize) -> usize {
        while matches!(self.byte(at), Some(c) if is_regular(c)) {
            at += 1;
        }
        at
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.byte(self.pos) {
            if is_space(c) {
                self.pos += 1;
            } else if c == b'%' {
                self.skip_comment();
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        while let Some(c) = self.byte(self.pos) {
            if c == b'\n' || c == b'\r' {
                break;
            }
            self.pos += 1;
        }
    }

    /// Skips a literal string `( ... )`, which may nest parentheses and escape bytes.
    fn skip_literal(&mut self) -> Result<(), Broken> {
        let mut depth = 0usize;
        while let Some(c) = self.byte(self.pos) {
            self.pos += 1;
            match c {
                b'\\' => self.pos += 1,
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err(Broken)
    }

    /// Skips a hex string `< ... >`; the caller has checked the second byte is not `<`.
    fn skip_hex(&mut self) -> Result<(), Broken> {
        while let Some(c) = self.byte(self.pos) {
            self.pos += 1;
            if c == b'>' {
                return Ok(());
            }
        }
        Err(Broken)
    }

    /// Skips a dictionary `<< ... >>`. Strings inside it are skipped whole, so a `>>` inside a
    /// string does not end it.
    fn skip_dict(&mut self) -> Result<(), Broken> {
        self.pos += 2;
        loop {
            self.skip_space();
            if self.byte(self.pos) == Some(b'>') && self.byte(self.pos + 1) == Some(b'>') {
                self.pos += 2;
                return Ok(());
            }
            self.skip_object()?;
        }
    }

    /// Skips an array `[ ... ]`.
    fn skip_array(&mut self) -> Result<(), Broken> {
        self.pos += 1;
        loop {
            self.skip_space();
            if self.byte(self.pos) == Some(b']') {
                self.pos += 1;
                return Ok(());
            }
            self.skip_object()?;
        }
    }

    /// Skips one value that starts at the current byte: a string, a hex string, a dictionary,
    /// an array, a name, or a run of regular bytes. Every path advances or fails.
    fn skip_object(&mut self) -> Result<(), Broken> {
        match self.byte(self.pos) {
            Some(b'(') => self.skip_literal(),
            Some(b'<') if self.byte(self.pos + 1) == Some(b'<') => self.skip_dict(),
            Some(b'<') => {
                self.pos += 1;
                self.skip_hex()
            }
            Some(b'[') => self.skip_array(),
            Some(b'/') => {
                self.pos = self.word_end(self.pos + 1);
                Ok(())
            }
            _ => {
                let end = self.word_end(self.pos);
                if end == self.pos {
                    return Err(Broken);
                }
                self.pos = end;
                Ok(())
            }
        }
    }

    /// The entries of an inline image up to `ID`, then its data up to `EI`.
    fn inline_image(&mut self, start: usize) -> Result<Token<'a>, Broken> {
        loop {
            self.skip_space();
            let end = self.word_end(self.pos);
            if self.slice(self.pos, end) == b"ID" {
                self.pos = end;
                break;
            }
            self.skip_object()?;
        }
        // Exactly one white-space byte separates ID from the image data.
        if !matches!(self.byte(self.pos), Some(c) if is_space(c)) {
            return Err(Broken);
        }
        let end = find_ei(self.src, self.pos + 1).ok_or(Broken)?;
        self.pos = end;
        Ok(Token::Inline(self.slice(start, end)))
    }

    /// The next token, or `None` at the end of the stream.
    fn token(&mut self) -> Result<Option<Token<'a>>, Broken> {
        self.skip_space();
        let Some(first) = self.byte(self.pos) else {
            return Ok(None);
        };
        let start = self.pos;
        if !is_regular(first) {
            self.skip_object()?;
            return Ok(Some(Token::Operand(self.slice(start, self.pos))));
        }
        let end = self.word_end(start);
        let word = self.slice(start, end);
        self.pos = end;
        let token = match word {
            b"BI" => self.inline_image(start)?,
            b"true" | b"false" | b"null" => Token::Operand(word),
            _ if first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.') => {
                Token::Operand(word)
            }
            _ => Token::Keyword(word),
        };
        Ok(Some(token))
    }
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Result<Token<'a>, Broken>;

    fn next(&mut self) -> Option<Self::Item> {
        self.token().transpose()
    }
}

/// The position just after the `EI` that ends inline image data starting at `from`: `EI` must
/// follow white space and be followed by white space, a delimiter or the end.
fn find_ei(src: &[u8], from: usize) -> Option<usize> {
    (from..src.len()).find(|&i| is_ei_at(src, i)).map(|i| i + 2)
}

fn is_ei_at(src: &[u8], i: usize) -> bool {
    let at = |k: usize| src.get(k).copied();
    if i == 0 || at(i) != Some(b'E') || at(i + 1) != Some(b'I') {
        return false;
    }
    let before = at(i - 1).is_some_and(is_space);
    let after = match at(i + 2) {
        None => true,
        Some(c) => is_space(c) || is_delim(c),
    };
    before && after
}

fn is_space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_regular(c: u8) -> bool {
    !is_space(c) && !is_delim(c)
}
