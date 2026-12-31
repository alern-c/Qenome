use crate::contract::{SQL_WARNING_CODES, code, sql_warning_messages, sql_warning_severity};
use crate::sql::lexer::{Lexer, TokenKind};
use crate::sql::lint_expr::{
    check_function_on_column, check_or_across_columns, collect_ctes, collect_sources, write_sources,
};
use crate::sql::lint_model::{
    Clause, ClauseStart, Ctes, Range, Scope, ScopeKind, Token, is_punct, is_word, range_after,
    skip_nested_select,
};

pub use crate::sql::lint_model::{Finding, PlanCheck};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bound<'a> {
    pub parameter: u64,
    pub text: Option<&'a str>,
    pub int: Option<i64>,
}

pub fn is_code(value: &str) -> bool {
    SQL_WARNING_CODES.contains(&value)
}

struct ParameterTable {
    named: bool,
}

struct Binding<'a> {
    bounds: &'a [Bound<'a>],
    table: ParameterTable,
}

struct Context<'a> {
    indexed_by: bool,
    ctes: Ctes<'a>,
}

pub fn lint<'a>(sql: &'a str, binds: &[Bound<'_>]) -> Vec<Finding<'a>> {
    let mut tokens = tokenize(sql);
    assign_parens(&mut tokens);
    let scopes = collect_scopes(&tokens);
    let write_scope = if has_top_level_select(&tokens) {
        None
    } else {
        write_statement(&tokens)
    };
    let ctes = collect_ctes(&tokens);
    let bindings = Binding {
        bounds: binds,
        table: ParameterTable {
            named: has_named_parameter(&tokens),
        },
    };
    assign_parameters(&mut tokens, &bindings.table);
    let context = Context {
        indexed_by: has_indexed_by(&tokens),
        ctes,
    };
    let mut found = Vec::new();
    for scope in scopes {
        let starts = clause_starts(&tokens, scope);
        analyze_scope(&tokens, scope, &starts, &bindings, &context, &mut found);
    }
    if let Some(scope) = write_scope {
        let starts = clause_starts(&tokens, scope);
        analyze_scope(&tokens, scope, &starts, &bindings, &context, &mut found);
    }
    found.sort_by_key(|finding| finding.offset);
    found
}

fn tokenize(sql: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut source = Lexer::new(sql);
    let mut depth = 0u32;
    while let Some(raw) = source.next_token() {
        if raw.kind == TokenKind::Comment {
            continue;
        }
        let mut token_depth = depth;
        if raw.kind == TokenKind::Punctuator {
            if raw.text == "(" {
                token_depth = depth;
                depth += 1;
            } else if raw.text == ")" {
                token_depth = depth.saturating_sub(1);
                depth = depth.saturating_sub(1);
            }
        }
        tokens.push(Token {
            kind: raw.kind,
            text: raw.text,
            start: raw.start,
            depth: token_depth,
            parameter: 0,
            close: 0,
        });
    }
    tokens
}

fn assign_parens(tokens: &mut [Token<'_>]) {
    let mut stack = Vec::new();
    for index in 0..tokens.len() {
        if is_punct(tokens[index], "(") {
            stack.push(index);
            continue;
        }
        if is_punct(tokens[index], ")")
            && let Some(open) = stack.pop()
        {
            tokens[open].close = index as u32;
        }
    }
}

fn has_named_parameter(tokens: &[Token<'_>]) -> bool {
    tokens
        .iter()
        .any(|token| token.kind == TokenKind::Parameter && !token.text.starts_with('?'))
}

fn assign_parameters(tokens: &mut [Token<'_>], table: &ParameterTable) {
    if table.named {
        return;
    }
    let mut largest = 0u64;
    for token in tokens {
        if token.kind != TokenKind::Parameter {
            continue;
        }
        if token.text.len() == 1 {
            largest += 1;
            token.parameter = largest;
            continue;
        }
        let Ok(number) = token.text[1..].parse::<u64>() else {
            token.parameter = 0;
            continue;
        };
        token.parameter = number;
        if number > largest {
            largest = number;
        }
    }
}

fn has_indexed_by(tokens: &[Token<'_>]) -> bool {
    for index in 0..tokens.len() {
        if tokens[index].kind != TokenKind::Word || !is_word(tokens[index], "indexed") {
            continue;
        }
        if index + 1 < tokens.len() && is_word(tokens[index + 1], "by") {
            return true;
        }
    }
    false
}

fn has_top_level_select(tokens: &[Token<'_>]) -> bool {
    tokens
        .iter()
        .any(|token| token.depth == 0 && token.kind == TokenKind::Word && is_word(*token, "select"))
}

fn collect_scopes(tokens: &[Token<'_>]) -> Vec<Scope> {
    let mut scopes = Vec::new();
    for (index, &token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Word || !is_word(token, "select") {
            continue;
        }
        let mut end = tokens.len();
        let mut at = index + 1;
        while at < tokens.len() {
            let current = tokens[at];
            if current.depth < token.depth || is_punct(current, ";") {
                end = at;
                break;
            }
            if current.depth != token.depth {
                at += 1;
                continue;
            }
            if is_word(current, "select")
                || is_word(current, "union")
                || is_word(current, "intersect")
                || is_word(current, "except")
            {
                end = at;
                break;
            }
            if is_punct(current, "(") && current.close != 0 {
                at = current.close as usize + 1;
                continue;
            }
            at += 1;
        }
        scopes.push(Scope {
            select: index,
            end,
            depth: token.depth,
            kind: ScopeKind::Select,
        });
    }
    scopes
}

fn write_statement(tokens: &[Token<'_>]) -> Option<Scope> {
    for (index, &token) in tokens.iter().enumerate() {
        if token.depth != 0 || token.kind != TokenKind::Word {
            continue;
        }
        if is_word(token, "select") {
            return None;
        }
        if !is_word(token, "insert")
            && !is_word(token, "update")
            && !is_word(token, "delete")
            && !is_word(token, "replace")
        {
            continue;
        }
        let mut end = tokens.len();
        for (offset, &current) in tokens[index..].iter().enumerate() {
            if is_punct(current, ";") {
                end = index + offset;
                break;
            }
        }
        return Some(Scope {
            select: index,
            end,
            depth: 0,
            kind: ScopeKind::Write,
        });
    }
    None
}

fn clause_starts(tokens: &[Token<'_>], scope: Scope) -> Vec<ClauseStart> {
    let mut starts = Vec::new();
    let mut index = scope.select + 1;
    while index < scope.end {
        let token = tokens[index];
        if token.depth == scope.depth && is_punct(token, "(") && token.close != 0 {
            index = token.close as usize + 1;
            continue;
        }
        let next = index + 1;
        if token.depth == scope.depth && token.kind == TokenKind::Word {
            let mut clause: Option<Clause> = None;
            let mut body = next;
            if is_word(token, "from") {
                clause = Some(Clause::From);
            } else if is_word(token, "where") {
                clause = Some(Clause::Where);
            } else if is_word(token, "having") {
                clause = Some(Clause::Having);
            } else if is_word(token, "limit") {
                clause = Some(Clause::Limit);
            } else if is_word(token, "on") {
                clause = Some(Clause::On);
            } else if is_word(token, "order") {
                if index + 1 < scope.end && is_word(tokens[index + 1], "by") {
                    clause = Some(Clause::Order);
                    body = index + 2;
                }
            } else if is_word(token, "group") || is_word(token, "window") {
                clause = Some(Clause::Other);
            } else if is_word(token, "using") || is_join_prefix(tokens, index, scope.end) {
                clause = Some(Clause::Join);
            }
            if let Some(active) = clause {
                starts.push(ClauseStart {
                    index,
                    body,
                    clause: active,
                });
            }
        }
        index = next;
    }
    starts
}

fn is_join_prefix(tokens: &[Token<'_>], index: usize, end: usize) -> bool {
    if !is_word(tokens[index], "left")
        && !is_word(tokens[index], "right")
        && !is_word(tokens[index], "inner")
        && !is_word(tokens[index], "cross")
        && !is_word(tokens[index], "natural")
        && !is_word(tokens[index], "full")
        && !is_word(tokens[index], "join")
    {
        return false;
    }
    if is_word(tokens[index], "join") {
        return true;
    }
    let mut at = index + 1;
    if at < end && is_word(tokens[at], "outer") {
        at += 1;
    }
    if is_word(tokens[index], "natural") {
        while at < end
            && (is_word(tokens[at], "left")
                || is_word(tokens[at], "right")
                || is_word(tokens[at], "inner")
                || is_word(tokens[at], "outer")
                || is_word(tokens[at], "cross"))
        {
            at += 1;
        }
    }
    at < end && is_word(tokens[at], "join")
}

fn write_target<'a>(tokens: &[Token<'a>], keyword: usize, end: usize) -> Option<&'a str> {
    let mut index = keyword + 1;
    if is_word(tokens[keyword], "delete") {
        if index >= end || !is_word(tokens[index], "from") {
            return None;
        }
        index += 1;
    } else {
        if index < end && is_word(tokens[index], "or") {
            index += 2;
        }
        if is_word(tokens[keyword], "insert") || is_word(tokens[keyword], "replace") {
            if index >= end || !is_word(tokens[index], "into") {
                return None;
            }
            index += 1;
        }
    }
    if index >= end || tokens[index].kind != TokenKind::Word {
        return None;
    }
    let mut name = tokens[index].text;
    index += 1;
    if index + 1 < end && is_punct(tokens[index], ".") {
        if tokens[index + 1].kind != TokenKind::Word {
            return None;
        }
        name = tokens[index + 1].text;
        index += 2;
    }
    if index < end && is_word(tokens[index], "as") {
        index += 1;
        if index >= end || tokens[index].kind != TokenKind::Word {
            return None;
        }
        name = tokens[index].text;
    } else if index < end
        && tokens[index].kind == TokenKind::Word
        && !is_word(tokens[index], "set")
        && !is_word(tokens[index], "where")
        && !is_word(tokens[index], "values")
        && !is_word(tokens[index], "select")
        && !is_word(tokens[index], "using")
        && !is_word(tokens[index], "on")
        && !is_word(tokens[index], "order")
        && !is_word(tokens[index], "limit")
    {
        name = tokens[index].text;
    }
    Some(name)
}

fn first_start(starts: &[ClauseStart], fallback: usize) -> usize {
    starts.first().map_or(fallback, |start| start.index)
}

fn analyze_scope<'a>(
    tokens: &[Token<'a>],
    scope: Scope,
    starts: &[ClauseStart],
    bindings: &Binding<'_>,
    context: &Context<'a>,
    found: &mut Vec<Finding<'a>>,
) {
    if scope.kind == ScopeKind::Select {
        check_select_star(tokens, scope, starts, found);
    }
    let sources = if scope.kind == ScopeKind::Write {
        write_sources(&context.ctes, write_target(tokens, scope.select, scope.end))
    } else {
        collect_sources(tokens, scope, starts, &context.ctes)
    };
    let mut has_window = false;
    let mut scan = scope.select + 1;
    while scan < scope.end {
        let token = tokens[scan];
        if token.depth == scope.depth && is_punct(token, "(") && token.close != 0 {
            scan = token.close as usize + 1;
            continue;
        }
        if token.depth == scope.depth && token.kind == TokenKind::Word && is_word(token, "over") {
            has_window = true;
            break;
        }
        scan += 1;
    }
    for (index, start) in starts.iter().enumerate() {
        let range = range_after(starts, scope, index);
        match start.clause {
            Clause::Where => {
                check_leading_wildcard(tokens, range, bindings, found);
                if !has_window && !context.indexed_by {
                    check_function_on_column(tokens, range, &sources, found);
                    check_or_across_columns(tokens, range, &sources, found);
                }
            }
            Clause::Having | Clause::On => {
                check_leading_wildcard(tokens, range, bindings, found);
                if !has_window && !context.indexed_by {
                    check_function_on_column(tokens, range, &sources, found);
                }
            }
            Clause::Order => check_order_by_random(tokens, range, found),
            Clause::Limit => check_large_offset(tokens, range, bindings, found),
            Clause::From | Clause::Join | Clause::Other => {}
        }
    }
}

fn check_select_star<'a>(
    tokens: &[Token<'a>],
    scope: Scope,
    starts: &[ClauseStart],
    found: &mut Vec<Finding<'a>>,
) {
    if scope.depth != 0 {
        return;
    }
    let end = first_start(starts, scope.end);
    for index in (scope.select + 1)..end {
        let token = tokens[index];
        if token.depth != scope.depth {
            continue;
        }
        if token.kind != TokenKind::Operator || token.text != "*" {
            continue;
        }
        if !is_wildcard_star(tokens, scope.select, index, scope.depth) {
            continue;
        }
        found.push(Finding {
            code: code::SELECT_STAR,
            severity: sql_warning_severity::INFO,
            message: sql_warning_messages::SELECT_STAR,
            offset: token.start,
            table: None,
            plan_check: PlanCheck::None,
        });
        return;
    }
}

fn is_wildcard_star(tokens: &[Token<'_>], select: usize, star: usize, depth: u32) -> bool {
    let mut at = star;
    while at > select {
        at -= 1;
        let token = tokens[at];
        if token.depth != depth {
            continue;
        }
        if token.kind == TokenKind::Word
            && (is_word(token, "select") || is_word(token, "distinct") || is_word(token, "all"))
        {
            return true;
        }
        if is_punct(token, ",") || is_punct(token, ".") {
            return true;
        }
        return false;
    }
    false
}

fn check_leading_wildcard<'a>(
    tokens: &[Token<'a>],
    range: Range,
    bindings: &Binding<'_>,
    found: &mut Vec<Finding<'a>>,
) {
    let mut index = range.start;
    while index < range.end {
        if let Some(next) = skip_nested_select(tokens, index, range.end) {
            index = next;
            continue;
        }
        let token = tokens[index];
        if token.kind == TokenKind::Word {
            let like = is_word(token, "like");
            if (like || is_word(token, "glob")) && index + 1 < range.end {
                let pattern = tokens[index + 1];
                let has_escape = index + 2 < range.end && is_word(tokens[index + 2], "escape");
                if pattern.depth == token.depth && !has_escape {
                    let first = match pattern.kind {
                        TokenKind::String => pattern.text.as_bytes().get(1).copied(),
                        TokenKind::Parameter => bound_value(pattern, bindings)
                            .and_then(|value| value.text)
                            .and_then(|text| text.as_bytes().first().copied()),
                        _ => None,
                    };
                    if let Some(byte) = first {
                        let wildcard = if like {
                            matches!(byte, b'%' | b'_')
                        } else {
                            matches!(byte, b'*' | b'?')
                        };
                        if wildcard {
                            found.push(Finding {
                                code: code::LEADING_WILDCARD_LIKE,
                                severity: sql_warning_severity::WARNING,
                                message: sql_warning_messages::LEADING_WILDCARD_LIKE,
                                offset: pattern.start,
                                table: None,
                                plan_check: PlanCheck::None,
                            });
                        }
                    }
                }
            }
        }
        index += 1;
    }
}

fn check_order_by_random<'a>(tokens: &[Token<'a>], range: Range, found: &mut Vec<Finding<'a>>) {
    let mut index = range.start;
    while index + 2 < range.end {
        if let Some(next) = skip_nested_select(tokens, index, range.end) {
            index = next;
            continue;
        }
        let token = tokens[index];
        if token.kind == TokenKind::Word
            && is_word(token, "random")
            && is_punct(tokens[index + 1], "(")
            && is_punct(tokens[index + 2], ")")
        {
            found.push(Finding {
                code: code::ORDER_BY_RANDOM,
                severity: sql_warning_severity::WARNING,
                message: sql_warning_messages::ORDER_BY_RANDOM,
                offset: token.start,
                table: None,
                plan_check: PlanCheck::None,
            });
            return;
        }
        index += 1;
    }
}

fn check_large_offset<'a>(
    tokens: &[Token<'a>],
    range: Range,
    bindings: &Binding<'_>,
    found: &mut Vec<Finding<'a>>,
) {
    if range.start >= range.end {
        return;
    }
    let first = tokens[range.start];
    if !is_value_token(first) {
        return;
    }
    let mut offset_index: Option<usize> = None;
    let mut must_end = false;
    if range.start + 1 < range.end && is_punct(tokens[range.start + 1], ",") {
        offset_index = Some(range.start);
    } else if range.start + 1 < range.end
        && is_word(tokens[range.start + 1], "offset")
        && range.start + 2 < range.end
        && is_value_token(tokens[range.start + 2])
    {
        offset_index = Some(range.start + 2);
        must_end = true;
    }
    let Some(at) = offset_index else {
        return;
    };
    if must_end && at + 1 != range.end {
        return;
    }
    let Some(value) = integer_value(tokens[at], bindings) else {
        return;
    };
    if value < 1000 {
        return;
    }
    found.push(Finding {
        code: code::LARGE_OFFSET,
        severity: sql_warning_severity::WARNING,
        message: sql_warning_messages::LARGE_OFFSET,
        offset: tokens[at].start,
        table: None,
        plan_check: PlanCheck::None,
    });
}

fn is_value_token(token: Token<'_>) -> bool {
    matches!(token.kind, TokenKind::Number | TokenKind::Parameter)
}

fn integer_value(token: Token<'_>, bindings: &Binding<'_>) -> Option<u64> {
    if token.kind == TokenKind::Number {
        return parse_integer(token.text);
    }
    if token.kind != TokenKind::Parameter {
        return None;
    }
    let value = bound_value(token, bindings)?;
    let number = value.int?;
    u64::try_from(number).ok()
}

fn parse_integer(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let (radix, start) = if bytes.len() > 2 && bytes[0] == b'0' && matches!(bytes[1], b'x' | b'X') {
        (16u32, 2usize)
    } else {
        (10u32, 0usize)
    };
    let mut cleaned = String::new();
    for &byte in &bytes[start..] {
        if byte == b'_' {
            continue;
        }
        if cleaned.len() == 32 {
            return None;
        }
        cleaned.push(byte as char);
    }
    if cleaned.is_empty() {
        return None;
    }
    u64::from_str_radix(&cleaned, radix).ok()
}

fn bound_value<'a>(token: Token<'_>, bindings: &Binding<'a>) -> Option<Bound<'a>> {
    if bindings.table.named || token.parameter == 0 {
        return None;
    }
    bindings
        .bounds
        .iter()
        .copied()
        .find(|bound| bound.parameter == token.parameter)
}

#[cfg(test)]
mod tests {
    use crate::contract::{SQL_WARNING_CODES, code, sql_warning_severity};

    use super::{Bound, Finding, PlanCheck, is_code, lint};

    fn expect_codes(sql: &str, expected: &[&str]) {
        let found = lint(sql, &[]);
        let actual: Vec<&str> = found.iter().map(|f| f.code).collect();
        assert_eq!(actual, expected, "sql: {sql}");
    }

    fn expect_none(sql: &str) {
        expect_codes(sql, &[]);
    }

    fn expect_one(sql: &str, expected: &str) {
        expect_codes(sql, &[expected]);
    }

    fn find_one<'a>(sql: &'a str, expected: &str) -> Finding<'a> {
        let found = lint(sql, &[]);
        assert_eq!(found.len(), 1, "sql: {sql}, found: {found:?}");
        assert_eq!(found[0].code, expected, "sql: {sql}");
        found[0]
    }

    #[test]
    fn select_star_and_table_star_are_reported_in_outermost_select_list_only() {
        expect_one("SELECT * FROM t", code::SELECT_STAR);
        expect_one("SELECT t.* FROM t", code::SELECT_STAR);
        expect_one("SELECT DISTINCT * FROM t", code::SELECT_STAR);
        expect_one("SELECT a, * FROM t", code::SELECT_STAR);
        let finding = find_one("SELECT * FROM t", code::SELECT_STAR);
        assert_eq!(finding.severity, sql_warning_severity::INFO);
        expect_none("SELECT count(*) FROM t");
        expect_none("SELECT a * b FROM t");
        expect_none("SELECT (a) * b FROM t");
        expect_none("SELECT a FROM t WHERE EXISTS (SELECT * FROM u)");
        expect_none("SELECT a FROM t WHERE id IN (SELECT * FROM u)");
        expect_none("SELECT \"*\" FROM t");
    }

    #[test]
    fn leading_wildcard_in_like_and_glob_is_reported() {
        expect_one(
            "SELECT id FROM t WHERE name LIKE '%x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one(
            "SELECT id FROM t WHERE name LIKE '_x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one(
            "SELECT id FROM t WHERE name GLOB '*x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one(
            "SELECT id FROM t WHERE name GLOB '?x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_none("SELECT id FROM t WHERE name LIKE 'x%'");
        expect_none("SELECT id FROM t WHERE name LIKE 'x_'");
        expect_none("SELECT id FROM t WHERE name GLOB 'x*'");
        expect_none("SELECT id FROM t WHERE name LIKE ?");
        expect_none("SELECT id FROM t WHERE name LIKE 'x' || '%'");
        expect_none("SELECT name LIKE '%x' FROM t");
        expect_none("SELECT id FROM t WHERE name LIKE '%abc' ESCAPE '%'");
        let escaped = lint(
            "SELECT id FROM t WHERE name LIKE ? ESCAPE '\\'",
            &[Bound {
                parameter: 1,
                text: Some("%x"),
                int: None,
            }],
        );
        assert!(escaped.is_empty());
    }

    #[test]
    fn bound_text_value_is_read_for_leading_wildcard() {
        let leading = lint(
            "SELECT id FROM t WHERE name LIKE ?",
            &[Bound {
                parameter: 1,
                text: Some("%x"),
                int: None,
            }],
        );
        assert_eq!(leading.len(), 1);
        assert_eq!(leading[0].code, code::LEADING_WILDCARD_LIKE);

        let prefix = lint(
            "SELECT id FROM t WHERE name LIKE ?",
            &[Bound {
                parameter: 1,
                text: Some("x%"),
                int: None,
            }],
        );
        assert!(prefix.is_empty());

        let numbered = lint(
            "SELECT id FROM t WHERE name LIKE ?2",
            &[Bound {
                parameter: 2,
                text: Some("%x"),
                int: None,
            }],
        );
        assert_eq!(numbered.len(), 1);

        let named = lint(
            "SELECT id FROM t WHERE name LIKE :name",
            &[Bound {
                parameter: 1,
                text: Some("%x"),
                int: None,
            }],
        );
        assert!(named.is_empty());
    }

    #[test]
    fn pattern_inside_string_comment_or_quoted_identifier_is_not_matched() {
        expect_none("SELECT id FROM t WHERE note = 'LIKE ''%x'''");
        expect_none("SELECT id FROM t -- name LIKE '%x'\n");
        expect_none("SELECT id FROM t /* name LIKE '%x' */");
        expect_none("SELECT id FROM t WHERE \"name LIKE '%x'\" = 1");
        expect_none("SELECT id FROM t WHERE name = 'GLOB ''*x'''");
    }

    #[test]
    fn like_in_where_on_or_having_is_reported() {
        expect_one(
            "SELECT a.id FROM a JOIN b ON b.name LIKE '%x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one(
            "SELECT id FROM t GROUP BY id HAVING max(name) LIKE '%x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_codes(
            "SELECT id FROM t WHERE (name LIKE '%x' OR note = 'y')",
            &[code::LEADING_WILDCARD_LIKE, code::OR_ACROSS_COLUMNS],
        );
    }

    #[test]
    fn order_by_random_is_reported_and_window_order_is_not() {
        expect_one("SELECT id FROM t ORDER BY random()", code::ORDER_BY_RANDOM);
        expect_one(
            "SELECT id FROM t ORDER BY random ( )",
            code::ORDER_BY_RANDOM,
        );
        expect_one(
            "SELECT id FROM t ORDER BY id, random()",
            code::ORDER_BY_RANDOM,
        );
        expect_none("SELECT random() FROM t");
        expect_none("SELECT id FROM t ORDER BY id");
        expect_none("SELECT row_number() OVER (ORDER BY random()) FROM t");
        expect_none("SELECT id FROM t ORDER BY \"random\"()");
        expect_none("SELECT id FROM t ORDER BY (SELECT random())");
        expect_none("SELECT id FROM t ORDER BY (WITH c AS (SELECT 1) SELECT random())");
        expect_one(
            "SELECT id FROM t ORDER BY (SELECT 1 FROM u ORDER BY random())",
            code::ORDER_BY_RANDOM,
        );
    }

    #[test]
    fn large_offset_is_reported_for_literal_and_bound_integer() {
        expect_one("SELECT id FROM t LIMIT 10 OFFSET 1000", code::LARGE_OFFSET);
        expect_one("SELECT id FROM t LIMIT 1000, 10", code::LARGE_OFFSET);
        expect_one("SELECT id FROM t LIMIT 1_000, 10", code::LARGE_OFFSET);
        expect_one("SELECT id FROM t LIMIT 0x3E8, 10", code::LARGE_OFFSET);
        expect_none("SELECT id FROM t LIMIT 10 OFFSET 999");
        expect_none("SELECT id FROM t LIMIT 999, 10");
        expect_none("SELECT id FROM t LIMIT 10 OFFSET 1000 - 1000");
        expect_none("SELECT id FROM t LIMIT 10 OFFSET 1000 + 0");
        expect_none("SELECT id FROM t LIMIT 10");
        expect_none("SELECT id FROM t LIMIT 10 OFFSET ?");
        let bound = lint(
            "SELECT id FROM t LIMIT 10 OFFSET ?",
            &[Bound {
                parameter: 1,
                text: None,
                int: Some(1000),
            }],
        );
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].code, code::LARGE_OFFSET);

        let small = lint(
            "SELECT id FROM t LIMIT 10 OFFSET ?",
            &[Bound {
                parameter: 1,
                text: None,
                int: Some(999),
            }],
        );
        assert!(small.is_empty());
    }

    #[test]
    fn function_or_arithmetic_on_column_in_comparison_is_reported() {
        let lower = find_one(
            "SELECT id FROM t WHERE lower(email) = ?",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(lower.table, Some("t"));
        assert_eq!(lower.plan_check, PlanCheck::IndexOnTable);
        expect_one(
            "SELECT id FROM t WHERE date(created_at) = ?",
            code::FUNCTION_ON_COLUMN,
        );
        let arithmetic = find_one(
            "SELECT id FROM t WHERE price * 2 > ?",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(arithmetic.offset, 29);
        expect_one(
            "SELECT id FROM t WHERE ? < lower(email)",
            code::FUNCTION_ON_COLUMN,
        );
        expect_one(
            "SELECT id FROM t WHERE upper(name) = ?",
            code::FUNCTION_ON_COLUMN,
        );
        expect_one(
            "SELECT id FROM t WHERE price + 1 > ?",
            code::FUNCTION_ON_COLUMN,
        );
        expect_one(
            "SELECT id FROM t WHERE (price * 2) > ?",
            code::FUNCTION_ON_COLUMN,
        );
        expect_one(
            "SELECT id FROM t WHERE lower(email) >= 'a'",
            code::FUNCTION_ON_COLUMN,
        );
        let alias = find_one(
            "SELECT id FROM t x WHERE lower(x.email) = ?",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(alias.table, Some("x"));
    }

    #[test]
    fn function_on_parameter_side_or_column_on_both_sides_is_not_reported() {
        expect_none("SELECT id FROM t WHERE email = lower(?)");
        expect_none("SELECT id FROM t WHERE email = lower('x')");
        expect_none("SELECT id FROM t WHERE email = other");
        expect_none("SELECT id FROM t WHERE lower(email) = lower(name)");
        expect_none("SELECT id FROM t WHERE lower(email) = nickname");
        expect_none("SELECT id FROM t WHERE price > 2 * 100");
        expect_none("SELECT id FROM t WHERE price = -1");
    }

    #[test]
    fn comparison_that_cannot_be_modelled_is_not_reported() {
        expect_none("SELECT id FROM t WHERE CAST(price AS TEXT) = ?");
        expect_none("SELECT id FROM t WHERE email COLLATE NOCASE = ?");
        expect_none("SELECT id FROM t WHERE \"lower\"(email) = ?");
        expect_none("SELECT id FROM t WHERE \"email\" = ?");
        expect_none("SELECT id FROM t WHERE note = 'lower(email) = 1'");
        expect_none("SELECT id FROM t /* lower(email) = ? */");
        expect_none("SELECT id FROM t WHERE sum(price) > ?");
        expect_none("SELECT id FROM t WHERE count(*) > ?");
        expect_none("SELECT id FROM t WHERE a BETWEEN 1 AND 10 AND lower(x) = a");
    }

    #[test]
    fn indexed_by_and_window_function_stop_plan_checked_findings() {
        expect_none("SELECT id FROM t INDEXED BY idx WHERE lower(email) = ?");
        expect_none("SELECT row_number() OVER (ORDER BY id) FROM t WHERE lower(email) = ?");
        expect_none("SELECT row_number() OVER (ORDER BY id) FROM t WHERE a = 1 OR b = 2");
    }

    #[test]
    fn function_inside_subquery_or_cte_is_analysed_as_own_select() {
        let subquery = find_one(
            "SELECT id FROM t WHERE id IN (SELECT id FROM u WHERE lower(u.email) = ?)",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(subquery.table, Some("u"));
        let cte = find_one(
            "WITH c AS (SELECT id FROM u WHERE lower(u.email) = ?) SELECT id FROM c",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(cte.table, Some("u"));
        expect_none(
            "WITH c AS (SELECT id, email FROM u) SELECT id FROM c WHERE lower(c.email) = ?",
        );
    }

    #[test]
    fn table_of_qualified_column_is_used_for_plan_check() {
        let joined = find_one(
            "SELECT a.id FROM a JOIN b ON a.x = b.x WHERE lower(a.email) = ?",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(joined.table, Some("a"));
        expect_none("SELECT a.id FROM a JOIN b ON a.x = b.x WHERE lower(email) = ?");
        expect_none("SELECT a.id FROM a JOIN b ON lower(email) = ?");
    }

    #[test]
    fn cte_or_derived_table_does_not_become_plan_table_through_alias() {
        expect_none(
            "WITH c AS (SELECT email FROM t) SELECT email FROM c x WHERE lower(x.email) = 'a'",
        );
        expect_none(
            "WITH c AS (SELECT email FROM t) SELECT email FROM c WHERE lower(c.email) = 'a'",
        );
        expect_none("SELECT email FROM (SELECT email FROM t) x WHERE lower(x.email) = 'a'");
        expect_none(
            "WITH c AS (SELECT email FROM t) SELECT 1 FROM t JOIN c x ON x.id = t.id WHERE lower(x.email) = 'a'",
        );
        expect_one(
            "SELECT email FROM t x WHERE lower(x.email) = 'a'",
            code::FUNCTION_ON_COLUMN,
        );
        let joined = find_one(
            "SELECT 1 FROM a JOIN b ON a.id = b.id, c WHERE lower(c.email) = 'x'",
            code::FUNCTION_ON_COLUMN,
        );
        assert_eq!(joined.table, Some("c"));
    }

    #[test]
    fn or_across_different_columns_is_reported() {
        let found = find_one(
            "SELECT id FROM t WHERE a = 1 OR b = 2",
            code::OR_ACROSS_COLUMNS,
        );
        assert_eq!(found.table, Some("t"));
        assert_eq!(found.plan_check, PlanCheck::FullScanOfTable);
        expect_one(
            "SELECT id FROM t WHERE (a = 1 OR b = 2)",
            code::OR_ACROSS_COLUMNS,
        );
        expect_one(
            "SELECT id FROM t WHERE a = 1 OR 1 = b",
            code::OR_ACROSS_COLUMNS,
        );
        expect_one(
            "SELECT id FROM t WHERE a = 1 OR b = 2 OR c = 3",
            code::OR_ACROSS_COLUMNS,
        );
        expect_none("SELECT id FROM t WHERE a = 1 OR a = 2");
        expect_none("SELECT id FROM t WHERE a = 1 AND b = 2");
        expect_none("SELECT id FROM t WHERE a = 1 OR b = c");
        expect_none("SELECT id FROM t WHERE a = c OR b = 2");
        expect_one(
            "SELECT id FROM t WHERE a = 1 OR b = 2 OR a = 3",
            code::OR_ACROSS_COLUMNS,
        );
        expect_none("SELECT id FROM t WHERE a = 1 OR b = 2 AND c = 3");
        expect_none("SELECT id FROM t INDEXED BY idx WHERE a = 1 OR b = 2");
        expect_codes(
            "SELECT id FROM t WHERE a = 1 OR b LIKE '%x'",
            &[code::OR_ACROSS_COLUMNS, code::LEADING_WILDCARD_LIKE],
        );
        expect_one(
            "SELECT id FROM t WHERE a = 1 OR a LIKE '%x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one(
            "SELECT id FROM t WHERE a IS NULL OR b IS NOT NULL",
            code::OR_ACROSS_COLUMNS,
        );
        expect_none("SELECT id FROM t WHERE a IS NULL OR a IS NOT NULL");
        expect_codes(
            "SELECT id FROM t WHERE lower(a) = 1 OR b LIKE '%x'",
            &[code::FUNCTION_ON_COLUMN, code::LEADING_WILDCARD_LIKE],
        );
        expect_none("SELECT id FROM t WHERE a = 1 OR b LIKE 'x' || c");
        expect_one(
            "SELECT id FROM t WHERE a = 1 OR b LIKE '%x' ESCAPE '\\'",
            code::OR_ACROSS_COLUMNS,
        );
    }

    #[test]
    fn or_inside_subquery_and_across_two_tables() {
        let found = find_one(
            "SELECT id FROM t WHERE id IN (SELECT id FROM u WHERE a = 1 OR b = 2)",
            code::OR_ACROSS_COLUMNS,
        );
        assert_eq!(found.table, Some("u"));
        expect_none("SELECT id FROM t WHERE (a = 1 OR b = 2) AND c = 3");
        expect_none("SELECT a.id FROM a JOIN b ON a.x = b.x WHERE a.x = 1 OR b.y = 2");
        expect_none("SELECT a.id FROM a JOIN b ON a.x = b.x WHERE a.x = 1 OR a.y = 2 AND b.y = 3");
        expect_one(
            "SELECT a.id FROM a JOIN b ON a.x = b.x WHERE a.x = 1 OR a.y = 2",
            code::OR_ACROSS_COLUMNS,
        );
    }

    #[test]
    fn several_findings_are_sorted_by_offset_and_codes_are_known() {
        let found = lint(
            "SELECT * FROM t WHERE lower(email) = ? ORDER BY random() LIMIT 10 OFFSET 5000",
            &[],
        );
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].code, code::SELECT_STAR);
        assert_eq!(found[1].code, code::FUNCTION_ON_COLUMN);
        assert_eq!(found[2].code, code::ORDER_BY_RANDOM);
        assert_eq!(found[3].code, code::LARGE_OFFSET);
        assert!(found[0].offset < found[1].offset);
        assert!(found[1].offset < found[2].offset);
        assert!(found[2].offset < found[3].offset);

        for known in SQL_WARNING_CODES {
            assert!(is_code(known));
        }
        assert!(!is_code("implicit_conversion"));
        assert!(!is_code("no_such_warning"));
    }

    #[test]
    fn write_and_multiple_statements_are_analysed_separately() {
        expect_codes(
            "INSERT INTO t (a) SELECT * FROM u WHERE b LIKE '%x'",
            &[code::SELECT_STAR, code::LEADING_WILDCARD_LIKE],
        );
        expect_one(
            "UPDATE t SET a = 1 WHERE b LIKE '%x'",
            code::LEADING_WILDCARD_LIKE,
        );
        expect_one("DELETE FROM t WHERE lower(b) = ?", code::FUNCTION_ON_COLUMN);
        expect_one(
            "UPDATE t SET a = 1 WHERE a = 1 OR b = 2",
            code::OR_ACROSS_COLUMNS,
        );
        expect_codes(
            "SELECT * FROM t; SELECT id FROM u WHERE a = 1 OR b = 2",
            &[code::SELECT_STAR, code::OR_ACROSS_COLUMNS],
        );
    }
}
