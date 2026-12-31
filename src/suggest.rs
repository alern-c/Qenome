use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

use crate::contract::code;
use crate::engine::db::{CheckError, Db};
use crate::sql::lexer::{
    Lexer, Options, TokenKind, is_quote, quoted_span, skip_trivia_with, word_at,
};
use crate::sqlite::{
    EXPERT_CONFIG_SAMPLE, EXPERT_REPORT_CANDIDATES, SQLITE_ATTACH, SQLITE_DENY, SQLITE_DETACH,
    SQLITE_ERROR, SQLITE_LIMIT_ATTACHED, SQLITE_OK, SQLITE_OPEN_READONLY, SQLITE_PRAGMA, sqlite3,
    sqlite3_auto_extension, sqlite3_cancel_auto_extension, sqlite3_close, sqlite3_complete,
    sqlite3_expert_analyze, sqlite3_expert_config, sqlite3_expert_destroy, sqlite3_expert_new,
    sqlite3_expert_report, sqlite3_expert_sql, sqlite3_free, sqlite3_limit, sqlite3_open_v2,
    sqlite3_set_authorizer,
};

pub const MAX_STATEMENTS: usize = 20;
pub const LABEL_PREFIX: &str = "suggested:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query<'a> {
    pub label: &'a str,
    pub sql: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub statements: Vec<String>,
    pub warnings: Vec<Warning>,
    pub generated: usize,
    pub rejected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub statements: Vec<String>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Generated {
    Ready(Ready),
    Failed(String),
    GuardFailed(String),
    OpenFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaRejection {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaInspection {
    Ok,
    Rejected(SchemaRejection),
}

const PREFLIGHT_OPTIONS: Options = Options {
    dollar_is_word: true,
    vertical_tab_is_space: false,
};

const TRANSITION: [[u8; 8]; 8] = [
    [1, 0, 2, 3, 4, 2, 2, 2],
    [1, 1, 2, 3, 4, 2, 2, 2],
    [1, 2, 2, 2, 2, 2, 2, 2],
    [1, 3, 3, 2, 4, 2, 2, 2],
    [1, 4, 2, 2, 2, 4, 5, 2],
    [6, 5, 5, 5, 5, 5, 5, 5],
    [6, 6, 5, 5, 5, 5, 5, 7],
    [1, 7, 5, 5, 5, 5, 5, 5],
];

unsafe extern "C" fn guard_init(
    handle: *mut sqlite3,
    _pz_err: *mut *mut c_char,
    _api: *const c_void,
) -> c_int {
    if handle.is_null() {
        return SQLITE_ERROR;
    }
    if unsafe { sqlite3_set_authorizer(handle, Some(guard_authorizer), ptr::null_mut()) }
        != SQLITE_OK
    {
        return SQLITE_ERROR;
    }
    if unsafe { sqlite3_limit(handle, SQLITE_LIMIT_ATTACHED, 0) } < 0 {
        return SQLITE_ERROR;
    }
    SQLITE_OK
}

unsafe extern "C" fn guard_authorizer(
    _user_data: *mut c_void,
    action: c_int,
    arg1: *const c_char,
    _arg2: *const c_char,
    _arg3: *const c_char,
    _arg4: *const c_char,
) -> c_int {
    match action {
        SQLITE_ATTACH | SQLITE_DETACH => SQLITE_DENY,
        SQLITE_PRAGMA => {
            if allowed_pragma(arg1) {
                SQLITE_OK
            } else {
                SQLITE_DENY
            }
        }
        _ => SQLITE_OK,
    }
}

fn allowed_pragma(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    let text = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    text.eq_ignore_ascii_case("index_list") || text.eq_ignore_ascii_case("index_xinfo")
}

pub fn inspect_schema(handle: &mut Db) -> Result<SchemaInspection, crate::engine::db::StepError> {
    let entries = handle.read_schema_entries()?;
    for entry in entries {
        if entry.name.as_bytes().contains(&0) {
            return Ok(SchemaInspection::Rejected(SchemaRejection {
                name: entry.name,
                reason: "it contains a NUL byte".to_string(),
            }));
        }
        if let Some(reason) = inspect_sql(&entry.sql) {
            return Ok(SchemaInspection::Rejected(SchemaRejection {
                name: entry.name,
                reason: reason.to_string(),
            }));
        }
    }
    Ok(SchemaInspection::Ok)
}

pub fn inspect_sql(sql: &str) -> Option<&'static str> {
    if sql.as_bytes().contains(&0) {
        return Some("it contains a NUL byte");
    }
    let mut probe = String::with_capacity(sql.len() + 1);
    probe.push_str(sql);
    probe.push(';');

    let end = match complete_end(&probe) {
        Ok(end) => end,
        Err(reason) => return Some(reason),
    };
    let mut statement_end = sql.len();
    if end <= sql.len() {
        match tail_kind(&sql[end..]) {
            Tail::Trivia => statement_end = end,
            Tail::Statement => return Some("it holds more than one statement"),
            Tail::UnterminatedComment => return Some("it holds an unterminated comment"),
        }
    }
    let statement =
        sql[..statement_end].trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n' | '\x0c'));
    if statement.is_empty() {
        return Some("it holds no statement");
    }
    if !allowed_create(statement) {
        return Some("it does not start with a CREATE statement");
    }
    if uses_expert_module(statement) {
        return Some("it creates a virtual table with the expert module");
    }
    None
}

fn complete_end(sql: &str) -> Result<usize, &'static str> {
    let mut lexer = Lexer::with_options(sql, PREFLIGHT_OPTIONS);
    let mut state = 0u8;
    while let Some(token) = lexer.next_token() {
        if !token.terminated {
            return Err("it is not one complete statement");
        }
        let class: usize = match token.kind {
            TokenKind::Comment => 1,
            TokenKind::Word => word_token(token.text),
            TokenKind::Punctuator if token.text == ";" => 0,
            _ => 2,
        };
        state = TRANSITION[state as usize][class];
        if class == 0 && state == 1 {
            return Ok(token.start + 1);
        }
    }
    Err("it is not one complete statement")
}

fn word_token(word: &str) -> usize {
    if word.eq_ignore_ascii_case("create") {
        4
    } else if word.eq_ignore_ascii_case("temp") || word.eq_ignore_ascii_case("temporary") {
        5
    } else if word.eq_ignore_ascii_case("trigger") {
        6
    } else if word.eq_ignore_ascii_case("end") {
        7
    } else if word.eq_ignore_ascii_case("explain") {
        3
    } else {
        2
    }
}

pub fn generate(baseline_path: &Path, queries: &[Query<'_>]) -> Generated {
    let Some(path_str) = baseline_path.to_str() else {
        return Generated::OpenFailed;
    };
    let Ok(c_path) = CString::new(path_str) else {
        return Generated::OpenFailed;
    };
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let rc = unsafe {
        sqlite3_open_v2(
            c_path.as_ptr(),
            &mut handle,
            SQLITE_OPEN_READONLY,
            ptr::null(),
        )
    };
    if handle.is_null() {
        return Generated::OpenFailed;
    }
    struct ConnGuard(*mut sqlite3);
    impl Drop for ConnGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_close(self.0);
            }
        }
    }
    let conn = ConnGuard(handle);
    if rc != SQLITE_OK {
        return Generated::OpenFailed;
    }

    if unsafe { sqlite3_auto_extension(guard_init) } != SQLITE_OK {
        return Generated::GuardFailed("sqlite3expert could not be guarded".to_string());
    }
    struct AutoExtGuard;
    impl Drop for AutoExtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_cancel_auto_extension(guard_init);
            }
        }
    }
    let _auto_ext = AutoExtGuard;

    let mut err: *mut c_char = ptr::null_mut();
    let expert = unsafe { sqlite3_expert_new(conn.0, &mut err) };
    if expert.is_null() {
        let detail = take_error(&mut err);
        let msg = match detail {
            Some(reason) => format!("sqlite3expert could not start: {reason}"),
            None => "sqlite3expert could not start".to_string(),
        };
        return Generated::Failed(msg);
    }
    struct ExpertGuard(*mut crate::sqlite::sqlite3expert);
    impl Drop for ExpertGuard {
        fn drop(&mut self) {
            unsafe { sqlite3_expert_destroy(self.0) };
        }
    }
    let expert = ExpertGuard(expert);

    if unsafe { sqlite3_expert_config(expert.0, EXPERT_CONFIG_SAMPLE, 0 as c_int) } != SQLITE_OK {
        return Generated::Failed("sqlite3expert could not be configured".to_string());
    }

    let mut warnings = Vec::new();
    for query in queries {
        let Ok(c_sql) = CString::new(query.sql) else {
            warnings.push(Warning {
                code: code::SUGGEST_QUERY_SKIPPED,
                message: format!(
                    "SQLite could not analyze the query '{}': contains NUL byte",
                    query.label
                ),
            });
            continue;
        };
        err = ptr::null_mut();
        if unsafe { sqlite3_expert_sql(expert.0, c_sql.as_ptr(), &mut err) } == SQLITE_OK {
            continue;
        }
        let reason = take_error(&mut err).unwrap_or_else(|| "unknown error".to_string());
        warnings.push(Warning {
            code: code::SUGGEST_QUERY_SKIPPED,
            message: format!(
                "SQLite could not analyze the query '{}': {reason}",
                query.label
            ),
        });
    }

    err = ptr::null_mut();
    if unsafe { sqlite3_expert_analyze(expert.0, &mut err) } != SQLITE_OK {
        let msg = match take_error(&mut err) {
            Some(detail) => format!("sqlite3expert could not analyze the queries: {detail}"),
            None => "sqlite3expert could not analyze the queries".to_string(),
        };
        return Generated::Failed(msg);
    }

    let report = unsafe { sqlite3_expert_report(expert.0, 0, EXPERT_REPORT_CANDIDATES) };
    let text = if report.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(report) }
            .to_string_lossy()
            .into_owned()
    };
    Generated::Ready(Ready {
        statements: split_report(&text),
        warnings,
    })
}

pub fn split_report(report: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut start = 0usize;
    for (index, byte) in report.bytes().enumerate() {
        if byte != b';' {
            continue;
        }
        let candidate = &report[start..=index];
        let Ok(c_cand) = CString::new(candidate) else {
            continue;
        };
        if unsafe { sqlite3_complete(c_cand.as_ptr()) } == 0 {
            continue;
        }
        let trimmed = candidate.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'));
        if !trimmed.is_empty() {
            statements.push(trimmed.to_string());
        }
        start = index + 1;
    }
    statements
}

pub fn accept(handle: &mut Db, raw: &[String], limit: usize) -> Build {
    let mut warnings = Vec::new();
    let keep = raw.len().min(limit);
    if keep < raw.len() {
        warnings.push(Warning {
            code: code::SUGGESTIONS_TRUNCATED,
            message: format!(
                "kept the first {keep} of {} suggestions; dropped {}",
                raw.len(),
                raw.len() - keep
            ),
        });
    }

    let mut statements = Vec::new();
    let mut rejected = 0usize;
    for sql in &raw[..keep] {
        if let Err(err) = handle.check_create_index(sql) {
            rejected += 1;
            warnings.push(Warning {
                code: code::SUGGESTION_REJECTED,
                message: format!("\"{sql}\": {}", check_reason(handle, err)),
            });
            continue;
        }
        statements.push(sql.clone());
    }

    Build {
        statements,
        warnings,
        generated: raw.len(),
        rejected,
    }
}

fn take_error(err: &mut *mut c_char) -> Option<String> {
    let pointer = *err;
    if pointer.is_null() {
        return None;
    }
    *err = ptr::null_mut();
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned();
    unsafe { sqlite3_free(pointer.cast::<c_void>()) };
    Some(text)
}

fn check_reason(handle: &Db, err: CheckError) -> String {
    if handle.error_code() != SQLITE_OK {
        return handle.message();
    }
    match err {
        CheckError::EmptyStatement => "the statement is empty",
        CheckError::MultipleStatements => "the text holds more than one statement",
        CheckError::StatementRejected => "the statement is not allowed here",
        CheckError::StatementInvalid => "the statement is not valid for this database",
        CheckError::StatementNotReadOnly => "the statement is not read-only",
        CheckError::StatementNotWrite => {
            "the statement is not one INSERT, UPDATE, DELETE, or REPLACE"
        }
        CheckError::StatementNotCreateIndex => "the statement is not one CREATE INDEX",
    }
    .to_string()
}

fn next_word<'a>(text: &'a str, at: &mut usize) -> Option<&'a str> {
    let bytes = text.as_bytes();
    loop {
        *at = skip_trivia_with(text, *at, PREFLIGHT_OPTIONS);
        if *at >= bytes.len() {
            return None;
        }
        let word = word_at(text, *at);
        if word.end != *at {
            *at = word.end;
            return Some(word.text);
        }
        if is_quote(bytes[*at]) {
            *at = quoted_span(text, *at).end;
            continue;
        }
        *at += 1;
    }
}

fn next_identifier<'a>(text: &'a str, at: &mut usize) -> Option<&'a str> {
    let bytes = text.as_bytes();
    *at = skip_trivia_with(text, *at, PREFLIGHT_OPTIONS);
    if *at >= bytes.len() {
        return None;
    }
    if is_quote(bytes[*at]) {
        let span = quoted_span(text, *at);
        if !span.terminated {
            *at = span.end;
            return None;
        }
        let inner = &text[*at + 1..span.end - 1];
        *at = span.end;
        return Some(inner);
    }
    let word = word_at(text, *at);
    if word.end == *at {
        return None;
    }
    *at = word.end;
    Some(word.text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    Trivia,
    Statement,
    UnterminatedComment,
}

fn tail_kind(text: &str) -> Tail {
    let mut lexer = Lexer::with_options(text, PREFLIGHT_OPTIONS);
    while let Some(token) = lexer.next_token() {
        if token.kind != TokenKind::Comment {
            return Tail::Statement;
        }
        if !token.terminated {
            return Tail::UnterminatedComment;
        }
    }
    Tail::Trivia
}

fn allowed_create(statement: &str) -> bool {
    let mut at = 0usize;
    let Some(first) = next_word(statement, &mut at) else {
        return false;
    };
    if !first.eq_ignore_ascii_case("CREATE") {
        return false;
    }
    let Some(second) = next_word(statement, &mut at) else {
        return false;
    };
    if second.eq_ignore_ascii_case("TABLE")
        || second.eq_ignore_ascii_case("INDEX")
        || second.eq_ignore_ascii_case("VIEW")
        || second.eq_ignore_ascii_case("TRIGGER")
    {
        return true;
    }
    if second.eq_ignore_ascii_case("UNIQUE") {
        return is_word(next_word(statement, &mut at), "INDEX");
    }
    if second.eq_ignore_ascii_case("VIRTUAL") {
        return is_word(next_word(statement, &mut at), "TABLE");
    }
    false
}

fn uses_expert_module(statement: &str) -> bool {
    let mut at = 0usize;
    if !is_word(next_word(statement, &mut at), "CREATE")
        || !is_word(next_word(statement, &mut at), "VIRTUAL")
        || !is_word(next_word(statement, &mut at), "TABLE")
    {
        return false;
    }
    let before_if = at;
    if is_word(next_word(statement, &mut at), "IF") {
        if !is_word(next_word(statement, &mut at), "NOT")
            || !is_word(next_word(statement, &mut at), "EXISTS")
        {
            return false;
        }
    } else {
        at = before_if;
    }
    if next_identifier(statement, &mut at).is_none() {
        return false;
    }
    at = skip_trivia_with(statement, at, PREFLIGHT_OPTIONS);
    if at < statement.len() && statement.as_bytes()[at] == b'.' {
        at += 1;
        if next_identifier(statement, &mut at).is_none() {
            return false;
        }
    }
    if !is_word(next_word(statement, &mut at), "USING") {
        return false;
    }
    let Some(module) = next_identifier(statement, &mut at) else {
        return false;
    };
    module.eq_ignore_ascii_case("expert")
}

fn is_word(value: Option<&str>, expected: &str) -> bool {
    value.is_some_and(|word| word.eq_ignore_ascii_case(expected))
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        Generated, Query, SchemaInspection, accept, generate, inspect_schema, inspect_sql,
        split_report,
    };
    use crate::engine::db::{Db, create_test_database};
    use crate::sqlite::{
        SQLITE_OK, SQLITE_OPEN_CREATE, SQLITE_OPEN_READWRITE, sqlite3, sqlite3_close, sqlite3_exec,
        sqlite3_open_v2, test_lock,
    };

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("qenome-suggest-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self { path: dir }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn create_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("suggest.db");
        create_test_database(
            &path,
            "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');",
        )
        .unwrap();
        path
    }

    fn rewrite_schema(path: &Path, payload: &str) {
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let sql = format!(
            "PRAGMA writable_schema=ON; UPDATE sqlite_schema SET sql = 'CREATE TABLE t(a); {payload}' WHERE name = 't';"
        );
        let c_sql = CString::new(sql).unwrap();
        let mut handle: *mut sqlite3 = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_open_v2(
                    c_path.as_ptr(),
                    &mut handle,
                    SQLITE_OPEN_READWRITE,
                    ptr::null(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(
            unsafe {
                sqlite3_exec(
                    handle,
                    c_sql.as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(unsafe { sqlite3_close(handle) }, SQLITE_OK);
    }

    fn assert_attach_allowed() {
        let c_mem = CString::new(":memory:").unwrap();
        let c_attach = CString::new("ATTACH ':memory:' AS x").unwrap();
        let mut handle: *mut sqlite3 = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_open_v2(
                    c_mem.as_ptr(),
                    &mut handle,
                    SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                    ptr::null(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(
            unsafe {
                sqlite3_exec(
                    handle,
                    c_attach.as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(unsafe { sqlite3_close(handle) }, SQLITE_OK);
    }

    #[test]
    fn report_splits_at_statement_ends_and_generates_candidates() {
        let _guard = test_lock();
        let report = "CREATE INDEX t_idx_1 ON t('x;y');\nCREATE INDEX t_idx_2 ON t(b);\n";
        let stmts = split_report(report);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0], "CREATE INDEX t_idx_1 ON t('x;y');");
        assert_eq!(stmts[1], "CREATE INDEX t_idx_2 ON t(b);");
        assert!(split_report("").is_empty());

        let tmp = TempDir::new();
        let path = create_fixture(tmp.path());
        let generated = generate(
            &path,
            &[
                Query {
                    label: "bad.sql",
                    sql: "SELECT * FROM nope WHERE a = 1",
                },
                Query {
                    label: "q.sql",
                    sql: "SELECT * FROM t WHERE a = 1",
                },
            ],
        );
        let Generated::Ready(ready) = generated else {
            panic!("expected ready");
        };
        assert_eq!(ready.statements.len(), 1);
        assert!(ready.statements[0].contains("CREATE INDEX"));
        assert_eq!(ready.warnings.len(), 1);
        assert_eq!(ready.warnings[0].code, "suggest_query_skipped");

        let mut handle = Db::open_read_only(&path).unwrap();
        assert_eq!(inspect_schema(&mut handle).unwrap(), SchemaInspection::Ok);
        let raw = vec![
            "CREATE INDEX a_idx ON t(a)".to_string(),
            "CREATE TABLE bad(x)".to_string(),
            "CREATE INDEX b_idx ON t(b)".to_string(),
        ];
        let capped = accept(&mut handle, &raw, 2);
        assert_eq!(capped.statements, vec!["CREATE INDEX a_idx ON t(a)"]);
        assert_eq!(capped.rejected, 1);
        assert_eq!(capped.warnings.len(), 2);
    }

    #[test]
    fn preflight_accepts_valid_schema_and_rejects_malicious_entries() {
        assert_eq!(inspect_sql("CREATE TABLE t(a)"), None);
        assert_eq!(
            inspect_sql("CREATE TRIGGER tr AFTER INSERT ON t BEGIN UPDATE t SET a = a; END"),
            None
        );
        assert_eq!(inspect_sql("CREATE VIRTUAL TABLE t USING fts5(a)"), None);
        assert!(inspect_sql("CREATE TABLE t(a); ATTACH DATABASE 'x' AS v").is_some());
        assert!(inspect_sql("PRAGMA temp_store_directory='x'").is_some());
        assert!(inspect_sql("CREATE VIRTUAL TABLE t USING expert(x)").is_some());
        assert!(inspect_sql("CREATE VIRTUAL TABLE t USING \"expert\"(x)").is_some());
        assert!(inspect_sql("CREATE TABLE t(a)\0").is_some());
    }

    #[test]
    fn guard_denies_attach_vacuum_and_pragma_and_cancels_cleanly() {
        let _guard = test_lock();
        let tmp = TempDir::new();

        let p1 = create_fixture(tmp.path());
        let victim = tmp.path().join("attached.db");
        rewrite_schema(
            &p1,
            &format!("ATTACH DATABASE ''{}'' AS v;", victim.display()),
        );
        assert!(matches!(
            generate(
                &p1,
                &[Query {
                    label: "q.sql",
                    sql: "SELECT * FROM t WHERE a = 1"
                }]
            ),
            Generated::Failed(_)
        ));
        assert!(!victim.exists());
        assert_attach_allowed();

        let tmp2 = TempDir::new();
        let p2 = create_fixture(tmp2.path());
        let vacuum_victim = tmp2.path().join("vacuum.db");
        rewrite_schema(
            &p2,
            &format!("VACUUM INTO ''{}'';", vacuum_victim.display()),
        );
        assert!(matches!(
            generate(
                &p2,
                &[Query {
                    label: "q.sql",
                    sql: "SELECT * FROM t WHERE a = 1"
                }]
            ),
            Generated::Failed(_)
        ));
        assert!(!vacuum_victim.exists());
        assert_attach_allowed();
    }
}
