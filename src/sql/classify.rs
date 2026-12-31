use crate::sql::lexer::{Lexer, Options, Token, TokenKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    Insert,
    Update,
    Delete,
    Replace,
}

impl WriteKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Replace => "replace",
        }
    }

    pub const fn count_incomplete(self) -> bool {
        matches!(self, Self::Delete | Self::Update)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    Read,
    Write(WriteKind),
    Other,
}

pub fn classify_sql(sql: &str) -> StatementKind {
    let body = sql.strip_prefix('\u{feff}').unwrap_or(sql);
    let mut lexer = Lexer::with_options(
        body,
        Options {
            dollar_is_word: false,
            vertical_tab_is_space: true,
        },
    );
    let mut tokens = Vec::new();
    while let Some(token) = lexer.next_token() {
        tokens.push(token);
    }
    classify_tokens(&tokens)
}

pub fn classify_tokens(tokens: &[Token<'_>]) -> StatementKind {
    let Some(first_index) = next_code(tokens, 0) else {
        return StatementKind::Other;
    };
    let first = tokens[first_index];
    if first.kind != TokenKind::Word {
        return StatementKind::Other;
    }
    if first.text.eq_ignore_ascii_case("select") || first.text.eq_ignore_ascii_case("values") {
        return StatementKind::Read;
    }
    if first.text.eq_ignore_ascii_case("with") {
        return main_after_ctes(tokens, first_index + 1);
    }
    if let Some(kind) = write_kind(first.text) {
        return StatementKind::Write(kind);
    }
    StatementKind::Other
}

fn write_kind(word: &str) -> Option<WriteKind> {
    if word.eq_ignore_ascii_case("insert") {
        Some(WriteKind::Insert)
    } else if word.eq_ignore_ascii_case("update") {
        Some(WriteKind::Update)
    } else if word.eq_ignore_ascii_case("delete") {
        Some(WriteKind::Delete)
    } else if word.eq_ignore_ascii_case("replace") {
        Some(WriteKind::Replace)
    } else {
        None
    }
}

fn main_after_ctes(tokens: &[Token<'_>], start: usize) -> StatementKind {
    let mut index = match next_code(tokens, start) {
        Some(i) => i,
        None => return StatementKind::Other,
    };
    if tokens[index].text.eq_ignore_ascii_case("recursive") {
        index = match next_code(tokens, index + 1) {
            Some(i) => i,
            None => return StatementKind::Other,
        };
    }
    loop {
        if !is_name(tokens[index]) {
            return StatementKind::Other;
        }
        index = match next_code(tokens, index + 1) {
            Some(i) => i,
            None => return StatementKind::Other,
        };
        if is_punctuator(tokens[index], "(") {
            index = match skip_parens(tokens, index) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
            index = match next_code(tokens, index) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
        }
        if !tokens[index].text.eq_ignore_ascii_case("as") {
            return StatementKind::Other;
        }
        index = match next_code(tokens, index + 1) {
            Some(i) => i,
            None => return StatementKind::Other,
        };
        if tokens[index].text.eq_ignore_ascii_case("not") {
            index = match next_code(tokens, index + 1) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
            if !tokens[index].text.eq_ignore_ascii_case("materialized") {
                return StatementKind::Other;
            }
            index = match next_code(tokens, index + 1) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
        } else if tokens[index].text.eq_ignore_ascii_case("materialized") {
            index = match next_code(tokens, index + 1) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
        }
        if !is_punctuator(tokens[index], "(") {
            return StatementKind::Other;
        }
        index = match skip_parens(tokens, index) {
            Some(i) => i,
            None => return StatementKind::Other,
        };
        index = match next_code(tokens, index) {
            Some(i) => i,
            None => return StatementKind::Other,
        };
        if is_punctuator(tokens[index], ",") {
            index = match next_code(tokens, index + 1) {
                Some(i) => i,
                None => return StatementKind::Other,
            };
            continue;
        }
        break;
    }
    if tokens[index].kind != TokenKind::Word {
        return StatementKind::Other;
    }
    if tokens[index].text.eq_ignore_ascii_case("select")
        || tokens[index].text.eq_ignore_ascii_case("values")
    {
        return StatementKind::Read;
    }
    if let Some(kind) = write_kind(tokens[index].text) {
        return StatementKind::Write(kind);
    }
    StatementKind::Other
}

fn next_code(tokens: &[Token<'_>], start: usize) -> Option<usize> {
    (start..tokens.len()).find(|&i| tokens[i].kind != TokenKind::Comment)
}

fn skip_parens(tokens: &[Token<'_>], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, &token) in tokens.iter().enumerate().skip(start) {
        if token.kind == TokenKind::Comment {
            continue;
        }
        if is_punctuator(token, "(") {
            depth += 1;
            continue;
        }
        if is_punctuator(token, ")") {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                return Some(index + 1);
            }
        }
    }
    None
}

fn is_name(token: Token<'_>) -> bool {
    matches!(
        token.kind,
        TokenKind::Word | TokenKind::Quoted | TokenKind::String
    )
}

fn is_punctuator(token: Token<'_>, text: &str) -> bool {
    token.kind == TokenKind::Punctuator && token.text == text
}

#[cfg(test)]
mod tests {
    use super::{StatementKind, WriteKind, classify_sql};

    #[test]
    fn classifies_reads_writes_ctes_and_other() {
        assert_eq!(classify_sql("SELECT 1"), StatementKind::Read);
        assert_eq!(classify_sql("VALUES (1)"), StatementKind::Read);
        assert_eq!(
            classify_sql("WITH x AS (SELECT 1) SELECT * FROM x"),
            StatementKind::Read
        );
        assert_eq!(
            classify_sql("WITH RECURSIVE x(n) AS (SELECT 1) INSERT INTO t SELECT * FROM x"),
            StatementKind::Write(WriteKind::Insert)
        );
        assert_eq!(
            classify_sql("INSERT INTO t VALUES (1)"),
            StatementKind::Write(WriteKind::Insert)
        );
        assert_eq!(
            classify_sql("UPDATE t SET a = 1"),
            StatementKind::Write(WriteKind::Update)
        );
        assert_eq!(
            classify_sql("DELETE FROM t WHERE a = 1"),
            StatementKind::Write(WriteKind::Delete)
        );
        assert_eq!(
            classify_sql("REPLACE INTO t VALUES (1)"),
            StatementKind::Write(WriteKind::Replace)
        );
        assert_eq!(classify_sql("CREATE TABLE t(a)"), StatementKind::Other);
        assert_eq!(classify_sql("EXPLAIN SELECT 1"), StatementKind::Other);
        assert!(WriteKind::Delete.count_incomplete());
        assert!(WriteKind::Update.count_incomplete());
        assert!(!WriteKind::Insert.count_incomplete());
        assert!(!WriteKind::Replace.count_incomplete());
    }
}
