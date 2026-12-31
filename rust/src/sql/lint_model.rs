use std::cmp::Ordering;

use crate::sql::lexer::TokenKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanCheck {
    None,
    IndexOnTable,
    FullScanOfTable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding<'a> {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: &'static str,
    pub offset: usize,
    pub table: Option<&'a str>,
    pub plan_check: PlanCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub kind: TokenKind,
    pub text: &'a str,
    pub start: usize,
    pub depth: u32,
    pub parameter: u64,
    pub close: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Select,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub select: usize,
    pub end: usize,
    pub depth: u32,
    pub kind: ScopeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clause {
    From,
    Where,
    Having,
    Order,
    Limit,
    On,
    Join,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClauseStart {
    pub index: usize,
    pub body: usize,
    pub clause: Clause,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ctes<'a> {
    pub names: Vec<&'a str>,
    pub unknown: bool,
}

pub fn is_word(token: Token<'_>, word: &str) -> bool {
    token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case(word)
}

pub fn is_punct(token: Token<'_>, text: &str) -> bool {
    token.kind == TokenKind::Punctuator && token.text == text
}

pub fn is_comparison(text: &str) -> bool {
    matches!(text, "=" | "==" | "!=" | "<>" | "<" | ">" | "<=" | ">=")
}

pub fn is_arithmetic(text: &str) -> bool {
    matches!(text, "+" | "-" | "*" | "/" | "%")
}

pub fn is_value_keyword(text: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "null",
        "true",
        "false",
        "current_date",
        "current_time",
        "current_timestamp",
    ];
    KEYWORDS
        .iter()
        .any(|keyword| text.eq_ignore_ascii_case(keyword))
}

pub fn is_unknown_word(text: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "select",
        "exists",
        "case",
        "cast",
        "collate",
        "as",
        "in",
        "is",
        "not",
        "between",
        "like",
        "glob",
        "escape",
        "nulls",
        "over",
        "filter",
        "distinct",
        "all",
        "any",
        "some",
        "when",
        "then",
        "else",
        "end",
        "interval",
        "count",
        "sum",
        "total",
        "avg",
        "min",
        "max",
        "group_concat",
        "string_agg",
        "json_group_array",
        "json_group_object",
    ];
    KEYWORDS
        .iter()
        .any(|keyword| text.eq_ignore_ascii_case(keyword))
}

pub fn matching_paren(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    if tokens[open].close == 0 {
        None
    } else {
        Some(tokens[open].close as usize)
    }
}

pub fn skip_nested_select(tokens: &[Token<'_>], index: usize, end: usize) -> Option<usize> {
    if index + 1 >= end {
        return None;
    }
    if !is_punct(tokens[index], "(") {
        return None;
    }
    if tokens[index + 1].kind != TokenKind::Word
        || (!is_word(tokens[index + 1], "select") && !is_word(tokens[index + 1], "with"))
    {
        return None;
    }
    let close = tokens[index].close as usize;
    if close == 0 || close >= end {
        return Some(end);
    }
    Some(close + 1)
}

pub fn range_after(starts: &[ClauseStart], scope: Scope, index: usize) -> Range {
    let end = if index + 1 < starts.len() {
        starts[index + 1].index
    } else {
        scope.end
    };
    Range {
        start: starts[index].body,
        end,
    }
}

pub fn cmp_ignore_ascii_case(left: &str, right: &str) -> Ordering {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let len = left_bytes.len().min(right_bytes.len());
    for i in 0..len {
        let a = left_bytes[i].to_ascii_lowercase();
        let b = right_bytes[i].to_ascii_lowercase();
        match a.cmp(&b) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    left_bytes.len().cmp(&right_bytes.len())
}

pub fn sort_ctes_names(names: &mut [&str]) {
    names.sort_by(|left, right| cmp_ignore_ascii_case(left, right));
}

pub fn is_cte_name(ctes: &Ctes<'_>, name: &str) -> bool {
    let mut low = 0usize;
    let mut high = ctes.names.len();
    while low < high {
        let middle = low + (high - low) / 2;
        match cmp_ignore_ascii_case(name, ctes.names[middle]) {
            Ordering::Less => high = middle,
            Ordering::Greater => low = middle + 1,
            Ordering::Equal => return true,
        }
    }
    false
}
