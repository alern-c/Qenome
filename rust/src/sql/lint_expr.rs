use crate::contract::{code, sql_warning_messages, sql_warning_severity};
use crate::sql::lexer::TokenKind;
use crate::sql::lint_model::{
    Clause, ClauseStart, Ctes, Finding, PlanCheck, Range, Scope, Token, is_arithmetic,
    is_comparison, is_cte_name, is_punct, is_unknown_word, is_value_keyword, is_word,
    matching_paren, range_after, skip_nested_select, sort_ctes_names,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SideKind {
    Plain,
    Wrapped,
    Literal,
    Unknown,
}

#[derive(Debug, Clone, Copy)]
struct Side<'a> {
    kind: SideKind,
    column: Option<&'a str>,
    qualifier: Option<&'a str>,
    wrap_offset: usize,
}

fn classify_side<'a>(tokens: &[Token<'a>], range: Range) -> Side<'a> {
    let mut columns = 0usize;
    let mut column: Option<&'a str> = None;
    let mut qualifier: Option<&'a str> = None;
    let mut wraps = 0usize;
    let mut wrap_offset: Option<usize> = None;
    let mut unknown = false;

    for index in range.start..range.end {
        let token = tokens[index];
        match token.kind {
            TokenKind::Word => {
                if is_value_keyword(token.text) {
                    continue;
                }
                if is_unknown_word(token.text) {
                    unknown = true;
                    continue;
                }
                let next = if index + 1 < range.end {
                    Some(tokens[index + 1])
                } else {
                    None
                };
                if let Some(next_tok) = next
                    && is_punct(next_tok, "(")
                    && next_tok.depth == token.depth
                {
                    wraps += 1;
                    if wrap_offset.is_none() {
                        wrap_offset = Some(token.start);
                    }
                    continue;
                }
                if let Some(next_tok) = next
                    && is_punct(next_tok, ".")
                    && next_tok.depth == token.depth
                {
                    if index + 2 < range.end
                        && tokens[index + 2].kind == TokenKind::Word
                        && tokens[index + 2].depth == token.depth
                    {
                        qualifier = Some(token.text);
                    }
                    continue;
                }
                columns += 1;
                if column.is_none() {
                    column = Some(token.text);
                }
            }
            TokenKind::Quoted => unknown = true,
            TokenKind::Operator => {
                if is_arithmetic(token.text) {
                    wraps += 1;
                    if wrap_offset.is_none() {
                        wrap_offset = Some(token.start);
                    }
                } else if token.text != "." {
                    unknown = true;
                }
            }
            TokenKind::Punctuator => {
                if is_punct(token, ".") || is_punct(token, "(") || is_punct(token, ")") {
                    continue;
                }
                unknown = true;
            }
            TokenKind::Number
            | TokenKind::String
            | TokenKind::Blob
            | TokenKind::Parameter
            | TokenKind::Comment => {}
        }
    }

    if unknown {
        return Side {
            kind: SideKind::Unknown,
            column: None,
            qualifier: None,
            wrap_offset: 0,
        };
    }
    if columns == 0 {
        return Side {
            kind: SideKind::Literal,
            column: None,
            qualifier: None,
            wrap_offset: 0,
        };
    }
    if wraps != 0 {
        return Side {
            kind: SideKind::Wrapped,
            column,
            qualifier,
            wrap_offset: wrap_offset.unwrap_or(0),
        };
    }
    if columns == 1 {
        return Side {
            kind: SideKind::Plain,
            column,
            qualifier,
            wrap_offset: 0,
        };
    }
    Side {
        kind: SideKind::Unknown,
        column: None,
        qualifier: None,
        wrap_offset: 0,
    }
}

pub fn check_function_on_column<'a>(
    tokens: &[Token<'a>],
    range: Range,
    sources: &Sources<'a>,
    found: &mut Vec<Finding<'a>>,
) {
    if !sources.known {
        return;
    }
    let mut index = range.start;
    while index < range.end {
        if let Some(next) = skip_nested_select(tokens, index, range.end) {
            index = next;
            continue;
        }
        let token = tokens[index];
        if token.kind == TokenKind::Operator && is_comparison(token.text) {
            let left = classify_side(
                tokens,
                Range {
                    start: operand_start(tokens, range, index),
                    end: index,
                },
            );
            let right = classify_side(
                tokens,
                Range {
                    start: index + 1,
                    end: operand_end(tokens, range, index),
                },
            );
            let mut offset: Option<usize> = None;
            let mut qualifier: Option<&'a str> = None;
            if left.kind == SideKind::Wrapped && right.kind == SideKind::Literal {
                offset = Some(left.wrap_offset);
                qualifier = left.qualifier;
            }
            if right.kind == SideKind::Wrapped && left.kind == SideKind::Literal {
                offset = Some(right.wrap_offset);
                qualifier = right.qualifier;
            }
            if let Some(at) = offset {
                let table = match qualifier {
                    Some(name) if sources.matches(name) => Some(name),
                    Some(_) => None,
                    None => sources.single(),
                };
                if let Some(table) = table {
                    found.push(Finding {
                        code: code::FUNCTION_ON_COLUMN,
                        severity: sql_warning_severity::WARNING,
                        message: sql_warning_messages::FUNCTION_ON_COLUMN,
                        offset: at,
                        table: Some(table),
                        plan_check: PlanCheck::IndexOnTable,
                    });
                }
            }
        }
        index += 1;
    }
}

fn operand_start(tokens: &[Token<'_>], range: Range, operator: usize) -> usize {
    let depth = tokens[operator].depth;
    let mut start = operator;
    while start > range.start {
        let token = tokens[start - 1];
        if token.depth < depth {
            break;
        }
        if token.depth == depth && is_operand_separator(token) {
            break;
        }
        start -= 1;
    }
    start
}

fn operand_end(tokens: &[Token<'_>], range: Range, operator: usize) -> usize {
    let depth = tokens[operator].depth;
    let mut end = operator + 1;
    while end < range.end {
        let token = tokens[end];
        if token.depth < depth {
            break;
        }
        if token.depth == depth && is_operand_separator(token) {
            break;
        }
        end += 1;
    }
    end
}

fn is_operand_separator(token: Token<'_>) -> bool {
    if token.kind == TokenKind::Punctuator && is_punct(token, ",") {
        return true;
    }
    if token.kind == TokenKind::Operator && is_comparison(token.text) {
        return true;
    }
    if token.kind != TokenKind::Word {
        return false;
    }
    is_word(token, "and")
        || is_word(token, "or")
        || is_word(token, "xor")
        || is_word(token, "where")
        || is_word(token, "on")
        || is_word(token, "having")
        || is_word(token, "order")
        || is_word(token, "group")
        || is_word(token, "limit")
        || is_word(token, "join")
        || is_word(token, "using")
        || is_word(token, "window")
}

pub fn check_or_across_columns<'a>(
    tokens: &[Token<'a>],
    range: Range,
    sources: &Sources<'a>,
    found: &mut Vec<Finding<'a>>,
) {
    if !sources.known {
        return;
    }
    let Some(depth) = minimum_depth(tokens, range) else {
        return;
    };
    let mut ors = [0usize; 32];
    let mut count = 0usize;
    let mut scan = range.start;
    while scan < range.end {
        if let Some(next) = skip_nested_select(tokens, scan, range.end) {
            scan = next;
            continue;
        }
        let token = tokens[scan];
        if token.depth == depth && token.kind == TokenKind::Word && is_word(token, "or") {
            if count == ors.len() {
                return;
            }
            ors[count] = scan;
            count += 1;
        }
        scan += 1;
    }
    if count == 0 {
        return;
    }

    let mut columns: [Option<&'a str>; 33] = [None; 33];
    let mut qualifiers: [Option<&'a str>; 33] = [None; 33];
    let mut branch_start = range.start;
    for (branch, &position) in ors[..count].iter().enumerate() {
        let Some(column) = branch_column(
            tokens,
            Range {
                start: branch_start,
                end: position,
            },
            depth,
        ) else {
            return;
        };
        columns[branch] = column.column;
        qualifiers[branch] = column.qualifier;
        branch_start = position + 1;
    }
    let Some(last) = branch_column(
        tokens,
        Range {
            start: branch_start,
            end: range.end,
        },
        depth,
    ) else {
        return;
    };
    columns[count] = last.column;
    qualifiers[count] = last.qualifier;

    let Some(first) = columns[0] else {
        return;
    };
    let mut differs = false;
    for entry in &columns[1..=count] {
        let Some(text) = entry else {
            return;
        };
        if !first.eq_ignore_ascii_case(text) {
            differs = true;
        }
    }
    if !differs {
        return;
    }

    let table = if let Some(first_qualifier) = qualifiers[0] {
        for entry in &qualifiers[1..=count] {
            let Some(other) = entry else {
                return;
            };
            if !first_qualifier.eq_ignore_ascii_case(other) {
                return;
            }
        }
        if !sources.matches(first_qualifier) {
            return;
        }
        first_qualifier
    } else {
        for entry in &qualifiers[1..=count] {
            if entry.is_some() {
                return;
            }
        }
        let Some(single) = sources.single() else {
            return;
        };
        single
    };

    found.push(Finding {
        code: code::OR_ACROSS_COLUMNS,
        severity: sql_warning_severity::WARNING,
        message: sql_warning_messages::OR_ACROSS_COLUMNS,
        offset: tokens[ors[0]].start,
        table: Some(table),
        plan_check: PlanCheck::FullScanOfTable,
    });
}

fn minimum_depth(tokens: &[Token<'_>], range: Range) -> Option<u32> {
    let mut minimum: Option<u32> = None;
    let mut index = range.start;
    while index < range.end {
        if let Some(next) = skip_nested_select(tokens, index, range.end) {
            index = next;
            continue;
        }
        let token = tokens[index];
        if !is_punct(token, "(") && !is_punct(token, ")") {
            minimum = Some(match minimum {
                Some(value) => value.min(token.depth),
                None => token.depth,
            });
        }
        index += 1;
    }
    minimum
}

struct BranchColumn<'a> {
    column: Option<&'a str>,
    qualifier: Option<&'a str>,
}

fn branch_column<'a>(tokens: &[Token<'a>], range: Range, depth: u32) -> Option<BranchColumn<'a>> {
    let mut comparisons = [0usize; 4];
    let mut count = 0usize;
    for (offset, &token) in tokens[range.start..range.end].iter().enumerate() {
        let index = range.start + offset;
        if token.kind == TokenKind::Word && is_word(token, "select") {
            return None;
        }
        if token.kind == TokenKind::Word && (is_word(token, "and") || is_word(token, "or")) {
            return None;
        }
        if token.kind != TokenKind::Operator || !is_comparison(token.text) {
            continue;
        }
        if count == comparisons.len() {
            return None;
        }
        comparisons[count] = index;
        count += 1;
    }
    if count == 0 {
        return filter_column(tokens, range);
    }
    if count != 1 {
        return None;
    }
    let operator = comparisons[0];
    if tokens[operator].depth < depth {
        return None;
    }
    let left = classify_side(
        tokens,
        Range {
            start: operand_start(tokens, range, operator),
            end: operator,
        },
    );
    let right = classify_side(
        tokens,
        Range {
            start: operator + 1,
            end: operand_end(tokens, range, operator),
        },
    );
    if left.kind == SideKind::Plain && right.kind == SideKind::Literal {
        return Some(BranchColumn {
            column: left.column,
            qualifier: left.qualifier,
        });
    }
    if right.kind == SideKind::Plain && left.kind == SideKind::Literal {
        return Some(BranchColumn {
            column: right.column,
            qualifier: right.qualifier,
        });
    }
    None
}

fn filter_column<'a>(tokens: &[Token<'a>], range: Range) -> Option<BranchColumn<'a>> {
    for index in range.start..range.end {
        let token = tokens[index];
        if token.kind != TokenKind::Word {
            continue;
        }
        if is_word(token, "like") || is_word(token, "glob") {
            let left = classify_side(
                tokens,
                Range {
                    start: range.start,
                    end: index,
                },
            );
            let mut right_end = range.end;
            if index + 2 < range.end && is_word(tokens[index + 2], "escape") {
                right_end = index + 2;
            }
            let right = classify_side(
                tokens,
                Range {
                    start: index + 1,
                    end: right_end,
                },
            );
            if left.kind != SideKind::Plain || right.kind != SideKind::Literal {
                return None;
            }
            return Some(BranchColumn {
                column: left.column,
                qualifier: left.qualifier,
            });
        }
        if is_word(token, "is") {
            let left = classify_side(
                tokens,
                Range {
                    start: range.start,
                    end: index,
                },
            );
            let mut start = index + 1;
            if start < range.end && is_word(tokens[start], "not") {
                start += 1;
            }
            let right = classify_side(
                tokens,
                Range {
                    start,
                    end: range.end,
                },
            );
            if left.kind != SideKind::Plain || right.kind != SideKind::Literal {
                return None;
            }
            return Some(BranchColumn {
                column: left.column,
                qualifier: left.qualifier,
            });
        }
    }
    None
}

pub struct Sources<'a> {
    pub known: bool,
    names: Vec<&'a str>,
}

impl<'a> Default for Sources<'a> {
    fn default() -> Self {
        Self {
            known: true,
            names: Vec::new(),
        }
    }
}

impl<'a> Sources<'a> {
    const MAX_NAMES: usize = 16;

    fn add(&mut self, name: &'a str) {
        if self.names.len() == Self::MAX_NAMES {
            self.known = false;
            return;
        }
        self.names.push(name);
    }

    pub fn single(&self) -> Option<&'a str> {
        if !self.known || self.names.len() != 1 {
            return None;
        }
        Some(self.names[0])
    }

    pub fn matches(&self, name: &str) -> bool {
        if !self.known {
            return false;
        }
        self.names
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(name))
    }
}

struct Source<'a> {
    plan_name: &'a str,
    source_name: &'a str,
    derived: bool,
    unknown: bool,
}

fn parse_source<'a>(tokens: &[Token<'a>], index: usize, end: usize, depth: u32) -> Source<'a> {
    if index >= end {
        return Source {
            plan_name: "",
            source_name: "",
            derived: false,
            unknown: true,
        };
    }
    let first = tokens[index];
    if first.depth != depth {
        return Source {
            plan_name: "",
            source_name: "",
            derived: false,
            unknown: true,
        };
    }
    if is_punct(first, "(") {
        return Source {
            plan_name: "",
            source_name: "",
            derived: true,
            unknown: false,
        };
    }
    if first.kind != TokenKind::Word {
        return Source {
            plan_name: "",
            source_name: "",
            derived: false,
            unknown: true,
        };
    }
    let mut name = first.text;
    let mut at = index + 1;
    if at + 1 < end && is_punct(tokens[at], ".") && tokens[at].depth == depth {
        if tokens[at + 1].kind != TokenKind::Word || tokens[at + 1].depth != depth {
            return Source {
                plan_name: "",
                source_name: "",
                derived: false,
                unknown: true,
            };
        }
        name = tokens[at + 1].text;
        at += 2;
    }
    if at < end && is_punct(tokens[at], "(") {
        return Source {
            plan_name: "",
            source_name: "",
            derived: false,
            unknown: true,
        };
    }
    let mut plan_name = name;
    if at < end && tokens[at].depth == depth && tokens[at].kind == TokenKind::Word {
        if is_word(tokens[at], "as") {
            if at + 1 >= end
                || tokens[at + 1].kind != TokenKind::Word
                || tokens[at + 1].depth != depth
            {
                return Source {
                    plan_name: "",
                    source_name: "",
                    derived: false,
                    unknown: true,
                };
            }
            plan_name = tokens[at + 1].text;
        } else if !is_source_end_word(tokens[at]) {
            plan_name = tokens[at].text;
        }
    }
    Source {
        plan_name,
        source_name: name,
        derived: false,
        unknown: false,
    }
}

fn is_source_end_word(token: Token<'_>) -> bool {
    const WORDS: &[&str] = &[
        "on",
        "using",
        "where",
        "set",
        "values",
        "select",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "cross",
        "natural",
        "indexed",
        "not",
        "order",
        "limit",
        "group",
        "having",
        "window",
        "union",
        "intersect",
        "except",
        "and",
        "or",
        "returning",
        "do",
        "conflict",
    ];
    WORDS.iter().any(|word| is_word(token, word))
}

fn record_source<'a>(sources: &mut Sources<'a>, source: Source<'a>, ctes: &Ctes<'_>) {
    if source.derived || source.unknown || is_cte_name(ctes, source.source_name) {
        sources.known = false;
        return;
    }
    sources.add(source.plan_name);
}

pub fn collect_sources<'a>(
    tokens: &[Token<'a>],
    scope: Scope,
    starts: &[ClauseStart],
    ctes: &Ctes<'_>,
) -> Sources<'a> {
    let mut sources = Sources::default();
    if ctes.unknown {
        sources.known = false;
    }
    let mut from_begin: Option<usize> = None;
    let mut from_end = scope.end;
    let mut last_join_source: Option<usize> = None;
    for (index, &start) in starts.iter().enumerate() {
        match start.clause {
            Clause::From => {
                if from_begin.is_none() {
                    from_begin = Some(start.body);
                    let end = range_after(starts, scope, index).end;
                    record_source(
                        &mut sources,
                        parse_source(tokens, start.body, end, scope.depth),
                        ctes,
                    );
                }
            }
            Clause::Join => {
                if is_word(tokens[start.index], "using") {
                    continue;
                }
                let mut join = start.index;
                while join < scope.end && !is_word(tokens[join], "join") {
                    join += 1;
                }
                if join >= scope.end {
                    sources.known = false;
                    continue;
                }
                if last_join_source == Some(join + 1) {
                    continue;
                }
                last_join_source = Some(join + 1);
                record_source(
                    &mut sources,
                    parse_source(tokens, join + 1, scope.end, scope.depth),
                    ctes,
                );
            }
            Clause::Where | Clause::Having | Clause::Order | Clause::Limit | Clause::Other => {
                if from_begin.is_some() && from_end == scope.end {
                    from_end = start.index;
                }
            }
            Clause::On => {}
        }
    }
    if let Some(begin) = from_begin {
        for at in begin..from_end {
            if tokens[at].depth != scope.depth || !is_punct(tokens[at], ",") {
                continue;
            }
            record_source(
                &mut sources,
                parse_source(tokens, at + 1, from_end, scope.depth),
                ctes,
            );
        }
    }
    sources
}

pub fn write_sources<'a>(ctes: &Ctes<'_>, target: Option<&'a str>) -> Sources<'a> {
    let mut sources = Sources::default();
    if ctes.unknown || !ctes.names.is_empty() {
        sources.known = false;
        return sources;
    }
    let Some(name) = target else {
        sources.known = false;
        return sources;
    };
    sources.add(name);
    sources
}

pub fn collect_ctes<'a>(tokens: &[Token<'a>]) -> Ctes<'a> {
    let mut names = Vec::new();
    let mut unknown = false;
    for index in 0..tokens.len() {
        if tokens[index].kind != TokenKind::Word || !is_word(tokens[index], "with") {
            continue;
        }
        let mut at = index + 1;
        if at < tokens.len() && is_word(tokens[at], "recursive") {
            at += 1;
        }
        loop {
            if at >= tokens.len() || tokens[at].kind != TokenKind::Word {
                unknown = true;
                break;
            }
            let name = tokens[at].text;
            at += 1;
            if at < tokens.len() && is_punct(tokens[at], "(") {
                let Some(close) = matching_paren(tokens, at) else {
                    unknown = true;
                    break;
                };
                at = close + 1;
            }
            if at >= tokens.len() || !is_word(tokens[at], "as") {
                unknown = true;
                break;
            }
            at += 1;
            if at < tokens.len() && is_word(tokens[at], "not") {
                if at + 1 >= tokens.len() || !is_word(tokens[at + 1], "materialized") {
                    unknown = true;
                    break;
                }
                at += 2;
            } else if at < tokens.len() && is_word(tokens[at], "materialized") {
                at += 1;
            }
            if at >= tokens.len() || !is_punct(tokens[at], "(") {
                unknown = true;
                break;
            }
            let Some(close) = matching_paren(tokens, at) else {
                unknown = true;
                break;
            };
            names.push(name);
            at = close + 1;
            if at < tokens.len() && is_punct(tokens[at], ",") {
                at += 1;
                continue;
            }
            break;
        }
    }
    sort_ctes_names(&mut names);
    Ctes { names, unknown }
}
