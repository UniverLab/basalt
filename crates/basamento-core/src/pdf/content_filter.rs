//! The byte-level filter of a content stream: keeps the text objects and the instructions
//! outside them that change where or whether text appears, and drops the drawing around them.
//! No object is built for any instruction; the stream is read token by token.

use super::tokens::{Lexer, Token};

/// Operators outside a text object that the text depends on: graphics state, matrices,
/// XObjects, text state and marked content. Path, colour, shading and clipping operators are
/// not here: neither reader applies clipping, and nothing else they do places text.
const KEPT_OUTSIDE: &[&[u8]] = &[
    b"q", b"Q", b"cm", b"gs", b"Do", b"Tc", b"Tw", b"Tz", b"TL", b"Tf", b"Tr", b"Ts", b"BMC",
    b"BDC", b"EMC", b"MP", b"DP",
];

/// The filtered bytes of a content stream, or `None` when the stream cannot be followed. The
/// caller then keeps the stream as it is, so the filter never fails a file.
pub fn filter_content(src: &[u8]) -> Option<Vec<u8>> {
    let mut filter = Filter::default();
    for token in Lexer::new(src) {
        filter.push(token.ok()?);
    }
    Some(filter.out)
}

/// The output so far, the operands waiting for their operator, and whether a text object is
/// open.
#[derive(Default)]
struct Filter<'a> {
    out: Vec<u8>,
    operands: Vec<&'a [u8]>,
    in_text: bool,
}

impl<'a> Filter<'a> {
    fn push(&mut self, token: Token<'a>) {
        match token {
            Token::Operand(bytes) => self.operands.push(bytes),
            Token::Inline(_) => self.operands.clear(),
            Token::Keyword(op) => self.operator(op),
        }
    }

    /// Keeps the operator and its operands when it is kept; drops both otherwise. Trailing
    /// operands with no operator are dropped by never being emitted.
    fn operator(&mut self, op: &[u8]) {
        let keep = match op {
            b"BT" => {
                self.in_text = true;
                true
            }
            b"ET" => {
                self.in_text = false;
                true
            }
            _ => self.in_text || KEPT_OUTSIDE.contains(&op),
        };
        if keep {
            self.emit(op);
        } else {
            self.operands.clear();
        }
    }

    fn emit(&mut self, op: &[u8]) {
        for operand in self.operands.drain(..) {
            self.out.extend_from_slice(operand);
            self.out.push(b' ');
        }
        self.out.extend_from_slice(op);
        self.out.push(b' ');
    }
}

#[cfg(test)]
mod tests {
    use super::filter_content;

    fn text(src: &str) -> String {
        let out = filter_content(src.as_bytes()).expect("the stream can be followed");
        String::from_utf8(out).expect("the filter keeps the bytes of the stream")
    }

    #[test]
    fn drawing_is_dropped_and_the_text_object_is_kept() {
        let paths = "10 10 m 20 20 l S\n".repeat(100_000);
        let src = format!("{paths}BT /F1 12 Tf 10 10 Td (Hello) Tj ET\n{paths}");
        let out = filter_content(src.as_bytes()).expect("the stream can be followed");
        assert!(out.len() < 10_000, "filtered to {} bytes", out.len());
        assert!(text(&src).contains("BT /F1 12 Tf 10 10 Td (Hello) Tj ET"));
    }

    #[test]
    fn graphics_state_and_matrices_are_kept() {
        assert_eq!(text("q 1 0 0 1 5 5 cm Q"), "q 1 0 0 1 5 5 cm Q ");
    }

    #[test]
    fn a_string_holding_et_does_not_end_the_text_object() {
        assert_eq!(text("BT (ET) Tj ET"), "BT (ET) Tj ET ");
    }

    #[test]
    fn a_string_holding_bt_outside_text_does_not_start_one() {
        assert_eq!(text("(BT) Tj 0 0 m"), "");
    }

    #[test]
    fn an_inline_image_holding_bt_is_removed_whole() {
        let src = "BI /W 1 /H 1 /BPC 8 /CS /G ID BT EI q Q";
        assert_eq!(text(src), "q Q ");
    }

    #[test]
    fn a_comment_is_dropped() {
        assert_eq!(text("% 0 0 m S\nq Q"), "q Q ");
    }

    #[test]
    fn an_unterminated_string_gives_none() {
        assert_eq!(filter_content(b"BT (x"), None);
    }

    #[test]
    fn an_inline_image_without_ei_gives_none() {
        assert_eq!(filter_content(b"BI /W 1 ID xxxx"), None);
    }

    #[test]
    fn a_stray_delimiter_gives_none() {
        assert_eq!(filter_content(b"BT ) ET"), None);
    }
}
