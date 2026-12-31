#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    Number,
    String,
    Blob,
    Quoted,
    Parameter,
    Operator,
    Punctuator,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub kind: TokenKind,
    pub text: &'a str,
    pub start: usize,
    pub terminated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word<'a> {
    pub text: &'a str,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub end: usize,
    pub terminated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub vertical_tab_is_space: bool,
    pub dollar_is_word: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            vertical_tab_is_space: true,
            dollar_is_word: true,
        }
    }
}

pub struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    index: usize,
    options: Options,
}

impl<'a> Lexer<'a> {
    pub fn new(text: &'a str) -> Self {
        Self::with_options(text, Options::default())
    }

    pub fn with_options(text: &'a str, options: Options) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            index: 0,
            options,
        }
    }

    pub fn next_token(&mut self) -> Option<Token<'a>> {
        self.skip_space();
        if self.index >= self.bytes.len() {
            return None;
        }
        let at = self.index;
        let byte = self.bytes[at];
        if byte == b'-' && at + 1 < self.bytes.len() && self.bytes[at + 1] == b'-' {
            return Some(self.comment_token(at));
        }
        if byte == b'/' && at + 1 < self.bytes.len() && self.bytes[at + 1] == b'*' {
            return Some(self.comment_token(at));
        }
        if matches!(byte, b'x' | b'X') && at + 1 < self.bytes.len() && self.bytes[at + 1] == b'\'' {
            let span = quoted_span(self.text, at + 1);
            self.index = span.end;
            return Some(Token {
                kind: TokenKind::Blob,
                text: &self.text[at..span.end],
                start: at,
                terminated: span.terminated,
            });
        }
        if byte == b'\'' {
            return Some(self.quoted_token(at, TokenKind::String));
        }
        if matches!(byte, b'"' | b'`' | b'[') {
            return Some(self.quoted_token(at, TokenKind::Quoted));
        }
        if byte == b'?' {
            let mut end = at + 1;
            while end < self.bytes.len() && self.bytes[end].is_ascii_digit() {
                end += 1;
            }
            self.index = end;
            return Some(Token {
                kind: TokenKind::Parameter,
                text: &self.text[at..end],
                start: at,
                terminated: true,
            });
        }
        if matches!(byte, b':' | b'@' | b'$')
            && at + 1 < self.bytes.len()
            && is_word_start(self.bytes[at + 1])
        {
            let mut end = at + 2;
            while end < self.bytes.len()
                && word_contains(self.bytes[end], self.options.dollar_is_word)
            {
                end += 1;
            }
            self.index = end;
            return Some(Token {
                kind: TokenKind::Parameter,
                text: &self.text[at..end],
                start: at,
                terminated: true,
            });
        }
        if byte.is_ascii_digit() {
            let end = number_end(self.bytes, at);
            self.index = end;
            return Some(Token {
                kind: TokenKind::Number,
                text: &self.text[at..end],
                start: at,
                terminated: true,
            });
        }
        if is_word_start(byte) {
            let end = word_end(self.bytes, at, self.options.dollar_is_word);
            self.index = end;
            return Some(Token {
                kind: TokenKind::Word,
                text: &self.text[at..end],
                start: at,
                terminated: true,
            });
        }
        if let Some(length) = operator_length(&self.bytes[at..]) {
            self.index = at + length;
            return Some(Token {
                kind: TokenKind::Operator,
                text: &self.text[at..at + length],
                start: at,
                terminated: true,
            });
        }
        let end = next_char_boundary(self.text, at);
        self.index = end;
        Some(Token {
            kind: TokenKind::Punctuator,
            text: &self.text[at..end],
            start: at,
            terminated: true,
        })
    }

    fn skip_space(&mut self) {
        while self.index < self.bytes.len() && is_space(self.bytes[self.index]) {
            if !self.options.vertical_tab_is_space && self.bytes[self.index] == 0x0b {
                return;
            }
            self.index += 1;
        }
    }

    fn comment_token(&mut self, at: usize) -> Token<'a> {
        let span = comment_span(self.text, at);
        self.index = span.end;
        let mut body = &self.text[at..span.end];
        let line_comment =
            self.bytes[at] == b'-' && at + 1 < self.bytes.len() && self.bytes[at + 1] == b'-';
        if line_comment && body.ends_with('\r') {
            body = &body[..body.len() - 1];
        }
        Token {
            kind: TokenKind::Comment,
            text: body,
            start: at,
            terminated: span.terminated,
        }
    }

    fn quoted_token(&mut self, at: usize, kind: TokenKind) -> Token<'a> {
        let span = quoted_span(self.text, at);
        self.index = span.end;
        Token {
            kind,
            text: &self.text[at..span.end],
            start: at,
            terminated: span.terminated,
        }
    }
}

fn next_char_boundary(text: &str, start: usize) -> usize {
    let mut end = start + 1;
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    end
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c)
}

fn is_word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

pub fn is_word_byte(byte: u8) -> bool {
    is_word_start(byte) || byte.is_ascii_digit() || byte == b'$'
}

pub fn word_at(text: &str, start: usize) -> Word<'_> {
    let end = word_end(text.as_bytes(), start, true);
    Word {
        text: &text[start..end],
        end,
    }
}

fn word_end(bytes: &[u8], start: usize, dollar_is_word: bool) -> usize {
    let mut end = start;
    while end < bytes.len() && word_contains(bytes[end], dollar_is_word) {
        end += 1;
    }
    end
}

fn word_contains(byte: u8, dollar_is_word: bool) -> bool {
    is_word_start(byte) || byte.is_ascii_digit() || (dollar_is_word && byte == b'$')
}

pub fn is_quote(byte: u8) -> bool {
    matches!(byte, b'\'' | b'"' | b'`' | b'[')
}

pub fn keyword_at(text: &str, start: usize) -> Word<'_> {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'_') {
        end += 1;
    }
    Word {
        text: &text[start..end],
        end,
    }
}

pub fn quoted_span(text: &str, start: usize) -> Span {
    let bytes = text.as_bytes();
    let close = match bytes[start] {
        b'"' => b'"',
        b'\'' => b'\'',
        b'`' => b'`',
        b'[' => b']',
        _ => {
            return Span {
                end: start + 1,
                terminated: true,
            };
        }
    };
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] != close {
            index += 1;
            continue;
        }
        if close != b']' && index + 1 < bytes.len() && bytes[index + 1] == close {
            index += 2;
            continue;
        }
        return Span {
            end: index + 1,
            terminated: true,
        };
    }
    Span {
        end: bytes.len(),
        terminated: false,
    }
}

pub fn comment_span(text: &str, start: usize) -> Span {
    let bytes = text.as_bytes();
    if start + 1 >= bytes.len() {
        return Span {
            end: start + 1,
            terminated: true,
        };
    }
    if bytes[start] == b'-' && bytes[start + 1] == b'-' {
        let mut index = start + 2;
        while index < bytes.len() && bytes[index] != b'\n' {
            index += 1;
        }
        return Span {
            end: index,
            terminated: true,
        };
    }
    if bytes[start] == b'/' && bytes[start + 1] == b'*' {
        let limit = bytes.len() - 1;
        let mut index = start + 2;
        while index < limit && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
            index += 1;
        }
        if index < limit && bytes[index] == b'*' && bytes[index + 1] == b'/' {
            return Span {
                end: index + 2,
                terminated: true,
            };
        }
        return Span {
            end: bytes.len(),
            terminated: false,
        };
    }
    Span {
        end: start + 1,
        terminated: true,
    }
}

pub fn skip_trivia(text: &str, start: usize) -> usize {
    skip_trivia_with(text, start, Options::default())
}

pub fn skip_trivia_with(text: &str, start: usize, options: Options) -> usize {
    let bytes = text.as_bytes();
    let mut index = start;
    while index < bytes.len() {
        if is_space(bytes[index]) && (options.vertical_tab_is_space || bytes[index] != 0x0b) {
            index += 1;
            continue;
        }
        let opens_comment =
            (bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1] == b'-')
                || (bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*');
        if !opens_comment {
            break;
        }
        index = comment_span(text, index).end;
    }
    index
}

pub fn statement_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b';' => return Some(index),
            b'\'' | b'"' | b'`' | b'[' => index = quoted_span(text, index).end,
            b'-' | b'/' => index = comment_span(text, index).end,
            _ => index += 1,
        }
    }
    None
}

pub fn mentions_limit_or_offset(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' | b'[' => i = quoted_span(sql, i).end,
            b'-' | b'/' => i = comment_span(sql, i).end,
            b'?' => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            c => {
                if !is_word_byte(c) && c != b':' && c != b'@' {
                    i += 1;
                    continue;
                }
                let start = i;
                i = word_at(sql, i + 1).end;
                let word = &sql[start..i];
                if word.eq_ignore_ascii_case("limit") || word.eq_ignore_ascii_case("offset") {
                    return true;
                }
            }
        }
    }
    false
}

fn number_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    if index + 1 < bytes.len() && bytes[index] == b'0' && matches!(bytes[index + 1], b'x' | b'X') {
        index += 2;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte.is_ascii_hexdigit() {
                index += 1;
                continue;
            }
            if byte == b'_' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_hexdigit() {
                index += 1;
                continue;
            }
            break;
        }
        return index;
    }
    index = scan_digits(bytes, index);
    if index < bytes.len() && bytes[index] == b'.' {
        index = scan_digits(bytes, index + 1);
    }
    if index < bytes.len() && matches!(bytes[index], b'e' | b'E') {
        let mut exponent = index + 1;
        if exponent < bytes.len() && matches!(bytes[exponent], b'+' | b'-') {
            exponent += 1;
        }
        if exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
            index = scan_digits(bytes, exponent + 1);
        }
    }
    index
}

fn scan_digits(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_digit() {
            index += 1;
            continue;
        }
        if byte == b'_' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_digit() {
            index += 1;
            continue;
        }
        break;
    }
    index
}

fn operator_length(rest: &[u8]) -> Option<usize> {
    const OPERATORS: &[&[u8]] = &[
        b"->>", b"->", b"||", b"<<", b">>", b"<=", b">=", b"==", b"!=", b"<>", b"!<", b"!>", b"+",
        b"-", b"*", b"/", b"%", b"=", b"<", b">", b"&", b"|", b"~",
    ];
    for operator in OPERATORS {
        if rest.starts_with(operator) {
            return Some(operator.len());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        Lexer, Options, TokenKind, keyword_at, mentions_limit_or_offset, quoted_span, skip_trivia,
        skip_trivia_with, statement_end, word_at,
    };

    fn collect_kinds(text: &str) -> Vec<TokenKind> {
        let mut lexer = Lexer::new(text);
        let mut kinds = Vec::new();
        while let Some(token) = lexer.next_token() {
            kinds.push(token.kind);
        }
        kinds
    }

    #[test]
    fn lexer_reads_every_token_kind() {
        assert_eq!(
            collect_kinds("SELECT a$b, 1_000, 0xFF, 1.5e-3"),
            vec![
                TokenKind::Word,
                TokenKind::Word,
                TokenKind::Punctuator,
                TokenKind::Number,
                TokenKind::Punctuator,
                TokenKind::Number,
                TokenKind::Punctuator,
                TokenKind::Number,
            ]
        );
        assert_eq!(
            collect_kinds("x'4142' 'text' \"name\" `name` [name]"),
            vec![
                TokenKind::Blob,
                TokenKind::String,
                TokenKind::Quoted,
                TokenKind::Quoted,
                TokenKind::Quoted,
            ]
        );
        assert_eq!(
            collect_kinds("?1 ? :name @name $name"),
            vec![
                TokenKind::Parameter,
                TokenKind::Parameter,
                TokenKind::Parameter,
                TokenKind::Parameter,
                TokenKind::Parameter,
            ]
        );
        assert_eq!(
            collect_kinds("a ->> b || c <> d !"),
            vec![
                TokenKind::Word,
                TokenKind::Operator,
                TokenKind::Word,
                TokenKind::Operator,
                TokenKind::Word,
                TokenKind::Operator,
                TokenKind::Word,
                TokenKind::Punctuator,
            ]
        );
        assert_eq!(
            collect_kinds("-- line\n/* block */ 1"),
            vec![TokenKind::Comment, TokenKind::Comment, TokenKind::Number]
        );
    }

    #[test]
    fn dollar_can_end_word_when_requested() {
        let mut lexer = Lexer::with_options(
            "a$b $c",
            Options {
                vertical_tab_is_space: true,
                dollar_is_word: false,
            },
        );
        assert_eq!(lexer.next_token().unwrap().text, "a");
        let second = lexer.next_token().unwrap();
        assert_eq!(second.kind, TokenKind::Parameter);
        assert_eq!(second.text, "$b");
        let third = lexer.next_token().unwrap();
        assert_eq!(third.kind, TokenKind::Parameter);
        assert_eq!(third.text, "$c");
    }

    #[test]
    fn unterminated_spans_and_comments_preserve_details() {
        assert!(!Lexer::new("'open").next_token().unwrap().terminated);
        let block = Lexer::new("/* open").next_token().unwrap();
        assert_eq!(block.kind, TokenKind::Comment);
        assert!(!block.terminated);
        assert!(!Lexer::new("[open").next_token().unwrap().terminated);
        let line = Lexer::new("-- x\r\n1").next_token().unwrap();
        assert_eq!(line.text, "-- x");
        assert!(line.terminated);
    }

    #[test]
    fn helper_spans_and_words_match_sqlite_rules() {
        assert_eq!(word_at("a$b c", 0).text, "a$b");
        assert_eq!(word_at("\u{00e9}t\u{00e9} x", 0).text, "\u{00e9}t\u{00e9}");
        assert_eq!(keyword_at("CREATE2 x", 0).text, "CREATE");
        assert_eq!(quoted_span("'a''b'", 0).end, 6);
        assert_eq!(quoted_span("[a]]", 0).end, 3);
        assert!(!quoted_span("'a''b", 0).terminated);
        assert_eq!(skip_trivia("  -- x\n  y", 0), 9);
        assert_eq!(
            skip_trivia_with(
                " \x0by",
                0,
                Options {
                    vertical_tab_is_space: false,
                    dollar_is_word: true,
                }
            ),
            1
        );
        assert_eq!(statement_end("'a;b';c", 0), Some(5));
        assert_eq!(statement_end("-- a;b\n;c", 0), Some(7));
        assert_eq!(statement_end("/* a; ;", 0), None);
    }

    #[test]
    fn limit_scan_skips_strings_comments_identifiers_and_binds() {
        for sql in [
            "SELECT 'LIMIT 1' FROM t",
            "SELECT 'it''s LIMIT' FROM t",
            "SELECT a FROM t -- LIMIT 1",
            "SELECT a FROM t /* LIMIT 1 */",
            "SELECT \"limit\" FROM t",
            "SELECT [limit] FROM t",
            "SELECT `offset` FROM t",
            "SELECT a FROM t WHERE a = :limit OR a = @offset OR a = $limit",
            "SELECT 1limit",
            "SELECT 0x1Flimit",
            "SELECT limited, offsets FROM t",
            "SELECT a FROM t /* unclosed LIMIT",
        ] {
            assert!(
                !mentions_limit_or_offset(sql),
                "unexpected match for: {sql}"
            );
        }

        for sql in [
            "SELECT a FROM t LIMIT 1",
            "select a from t limit 1 offset 2",
            "SELECT a FROM t WHERE a IN (SELECT a FROM t LIMIT 2)",
            "SELECT offset FROM t",
            "SELECT a FROM t\nLIMIT\t1",
            "SELECT 'x' FROM t LIMIT(1)",
            "SELECT a FROM t LIMIT:n",
            "SELECT a FROM t LIMIT 1 OFFSET@o",
            "SELECT a FROM t WHERE a > ?1LIMIT 2",
        ] {
            assert!(mentions_limit_or_offset(sql), "expected match for: {sql}");
        }
    }
}
