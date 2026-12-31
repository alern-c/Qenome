use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

use crate::engine::db::{
    Db, DbState, InterruptReason, Mode, StepControl, authorizer, capture_errmsg,
    disable_double_quoted_strings, path_to_cstring,
};
use crate::sql::lexer::{
    comment_span, keyword_at, quoted_span, skip_trivia, statement_end, word_at,
};
use crate::sqlite::{
    SQLITE_DONE, SQLITE_INTERRUPT, SQLITE_OK, SQLITE_OPEN_NOFOLLOW, SQLITE_OPEN_READWRITE, sqlite3,
    sqlite3_close, sqlite3_finalize, sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_progress_handler,
    sqlite3_set_authorizer, sqlite3_step, sqlite3_stmt, sqlite3_stmt_isexplain,
    sqlite3_stmt_readonly,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationKind {
    CreateIndex,
    DropIndex,
    CreateTable,
    AlterTable,
}

impl MigrationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateIndex => "create_index",
            Self::DropIndex => "drop_index",
            Self::CreateTable => "create_table",
            Self::AlterTable => "alter_table",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatement {
    pub kind: MigrationKind,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationParseError {
    Empty,
    StatementNotAllowed { statement_index: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationApplyError {
    OpenFailed(String),
    GuardSetupFailed,
    Timeout {
        statement_index: usize,
    },
    Interrupted {
        statement_index: usize,
    },
    ApplyFailed {
        statement_index: usize,
        detail: String,
    },
}

pub fn parse_migration(sql: &str) -> Result<Vec<MigrationStatement>, MigrationParseError> {
    let mut statements = Vec::new();
    let mut start = 0usize;
    while let Some(end) = statement_end(sql, start) {
        append_migration_statement(&mut statements, &sql[start..end])?;
        start = end + 1;
    }
    append_migration_statement(&mut statements, &sql[start..])?;
    if statements.is_empty() {
        return Err(MigrationParseError::Empty);
    }
    Ok(statements)
}

fn append_migration_statement(
    statements: &mut Vec<MigrationStatement>,
    span: &str,
) -> Result<(), MigrationParseError> {
    let start = skip_trivia(span, 0);
    if start == span.len() {
        return Ok(());
    }
    let text = span[start..].trim_end_matches([' ', '\t', '\r', '\n']);
    if text.is_empty() {
        return Ok(());
    }
    let Some(kind) = classify_migration_statement(text) else {
        return Err(MigrationParseError::StatementNotAllowed {
            statement_index: statements.len() + 1,
        });
    };
    statements.push(MigrationStatement {
        kind,
        sql: text.to_string(),
    });
    Ok(())
}

pub fn apply_migration(
    path: &Path,
    statements: &[MigrationStatement],
    control: &mut StepControl<'_>,
) -> Result<(), MigrationApplyError> {
    let c_path = path_to_cstring(path)
        .ok_or_else(|| MigrationApplyError::OpenFailed("invalid database path".to_string()))?;
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_NOFOLLOW;
    let open_rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut handle, flags, ptr::null()) };
    if handle.is_null() {
        return Err(MigrationApplyError::OpenFailed(
            "cannot allocate sqlite handle".to_string(),
        ));
    }
    if open_rc != SQLITE_OK {
        let msg = capture_errmsg(handle);
        unsafe { sqlite3_close(handle) };
        return Err(MigrationApplyError::OpenFailed(msg));
    }

    let mut target = Db {
        handle: Some(handle),
        state: Box::new(DbState::new()),
    };
    if !disable_double_quoted_strings(handle) {
        return Err(MigrationApplyError::GuardSetupFailed);
    }
    let state_ptr = (&mut *target.state as *mut DbState).cast::<c_void>();
    if unsafe { sqlite3_set_authorizer(handle, Some(authorizer), state_ptr) } != SQLITE_OK {
        return Err(MigrationApplyError::GuardSetupFailed);
    }

    let previous = target.state.enter_mode(Mode::UserMigration);
    unsafe {
        sqlite3_progress_handler(
            handle,
            1000,
            Some(migration_progress),
            (control as *mut StepControl<'_>).cast::<c_void>(),
        );
    }

    let apply_result = (|| {
        for (index, migration_stmt) in statements.iter().enumerate() {
            let statement_index = index + 1;
            let c_sql = CString::new(migration_stmt.sql.as_str()).map_err(|_| {
                MigrationApplyError::ApplyFailed {
                    statement_index,
                    detail: "statement contains a NUL byte".to_string(),
                }
            })?;
            let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
            let mut tail: *const c_char = ptr::null();
            let prep_rc =
                unsafe { sqlite3_prepare_v2(handle, c_sql.as_ptr(), -1, &mut stmt, &mut tail) };
            if prep_rc != SQLITE_OK || stmt.is_null() {
                return Err(MigrationApplyError::ApplyFailed {
                    statement_index,
                    detail: capture_errmsg(handle),
                });
            }
            struct StmtGuard(*mut sqlite3_stmt);
            impl Drop for StmtGuard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = sqlite3_finalize(self.0);
                    }
                }
            }
            let guard = StmtGuard(stmt);
            if unsafe { sqlite3_stmt_isexplain(guard.0) } != 0
                || unsafe { sqlite3_stmt_readonly(guard.0) } != 0
            {
                return Err(MigrationApplyError::ApplyFailed {
                    statement_index,
                    detail: "the statement is not an allowed migration DDL".to_string(),
                });
            }
            control.start();
            let step_rc = unsafe { sqlite3_step(guard.0) };
            if step_rc != SQLITE_DONE {
                if step_rc == SQLITE_INTERRUPT {
                    match control.interrupt_reason() {
                        Some(InterruptReason::Timeout) => {
                            return Err(MigrationApplyError::Timeout { statement_index });
                        }
                        Some(InterruptReason::Signal) => {
                            return Err(MigrationApplyError::Interrupted { statement_index });
                        }
                        None => {}
                    }
                }
                return Err(MigrationApplyError::ApplyFailed {
                    statement_index,
                    detail: capture_errmsg(handle),
                });
            }
        }
        Ok(())
    })();

    unsafe {
        sqlite3_progress_handler(handle, 0, None, ptr::null_mut());
    }
    target.state.mode = previous;
    apply_result?;

    let conn = target.handle.take().unwrap();
    unsafe { sqlite3_set_authorizer(conn, None, ptr::null_mut()) };
    if unsafe { sqlite3_close(conn) } != SQLITE_OK {
        let detail = capture_errmsg(conn);
        unsafe { sqlite3_close(conn) };
        return Err(MigrationApplyError::ApplyFailed {
            statement_index: 0,
            detail,
        });
    }
    Ok(())
}

unsafe extern "C" fn migration_progress(user_data: *mut c_void) -> c_int {
    if user_data.is_null() {
        return 0;
    }
    let control = unsafe { &mut *user_data.cast::<StepControl<'_>>() };
    c_int::from(control.check_stop())
}

fn classify_migration_statement(sql: &str) -> Option<MigrationKind> {
    let mut i = skip_trivia(sql, 0);
    let first = keyword_at(sql, i);
    if first.text.eq_ignore_ascii_case("create") {
        i = skip_trivia(sql, first.end);
        let second = keyword_at(sql, i);
        if second.text.eq_ignore_ascii_case("unique") {
            i = skip_trivia(sql, second.end);
            let third = keyword_at(sql, i);
            return if third.text.eq_ignore_ascii_case("index") {
                Some(MigrationKind::CreateIndex)
            } else {
                None
            };
        }
        if second.text.eq_ignore_ascii_case("index") {
            return Some(MigrationKind::CreateIndex);
        }
        if second.text.eq_ignore_ascii_case("table") {
            return if create_table_has_column_list(sql, second.end) {
                Some(MigrationKind::CreateTable)
            } else {
                None
            };
        }
        return None;
    }
    if first.text.eq_ignore_ascii_case("drop") {
        i = skip_trivia(sql, first.end);
        let second = keyword_at(sql, i);
        return if second.text.eq_ignore_ascii_case("index") {
            Some(MigrationKind::DropIndex)
        } else {
            None
        };
    }
    if first.text.eq_ignore_ascii_case("alter") {
        i = skip_trivia(sql, first.end);
        let second = keyword_at(sql, i);
        if !second.text.eq_ignore_ascii_case("table") {
            return None;
        }
        i = skip_trivia(sql, skip_migration_table_name(sql, second.end));
        let third = keyword_at(sql, i);
        if third.text.eq_ignore_ascii_case("add")
            || third.text.eq_ignore_ascii_case("rename")
            || third.text.eq_ignore_ascii_case("drop")
        {
            return Some(MigrationKind::AlterTable);
        }
        return None;
    }
    None
}

fn skip_migration_table_name(sql: &str, start: usize) -> usize {
    let mut i = skip_trivia(sql, start);
    if i >= sql.len() {
        return i;
    }
    i = skip_migration_name(sql, i);
    let after = skip_trivia(sql, i);
    if after < sql.len() && sql.as_bytes()[after] == b'.' {
        i = skip_trivia(sql, after + 1);
        if i >= sql.len() {
            return i;
        }
        return skip_migration_name(sql, i);
    }
    i
}

fn skip_migration_name(sql: &str, start: usize) -> usize {
    match sql.as_bytes()[start] {
        b'\'' | b'"' | b'`' | b'[' => quoted_span(sql, start).end,
        _ => word_at(sql, start).end,
    }
}

fn create_table_has_column_list(sql: &str, start: usize) -> bool {
    let bytes = sql.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' | b'[' => i = quoted_span(sql, i).end,
            b'-' | b'/' => {
                let end = comment_span(sql, i).end;
                i = if end == i { i + 1 } else { end };
            }
            b'(' => return true,
            b';' => return false,
            _ => {
                let word = word_at(sql, i);
                if word.end == i {
                    i += 1;
                    continue;
                }
                i = word.end;
                if word.text.eq_ignore_ascii_case("as") {
                    return false;
                }
            }
        }
    }
    false
}
