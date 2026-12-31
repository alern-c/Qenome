use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::engine::result::{Budget, RowCollector};
use crate::sqlite::{
    MAX_PARAMETER_NUMBER, SQLITE_ALTER_TABLE, SQLITE_BUSY, SQLITE_CREATE_INDEX,
    SQLITE_CREATE_TABLE, SQLITE_DBCONFIG_DQS_DDL, SQLITE_DBCONFIG_DQS_DML,
    SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, SQLITE_DELETE, SQLITE_DENY, SQLITE_DONE, SQLITE_DROP_INDEX,
    SQLITE_FUNCTION, SQLITE_INSERT, SQLITE_INTERRUPT, SQLITE_OK, SQLITE_OPEN_CREATE,
    SQLITE_OPEN_NOFOLLOW, SQLITE_OPEN_READONLY, SQLITE_OPEN_READWRITE, SQLITE_READ,
    SQLITE_RECURSIVE, SQLITE_REINDEX, SQLITE_ROW, SQLITE_SELECT, SQLITE_TRANSIENT, SQLITE_UPDATE,
    StmtStatusOp, sqlite3, sqlite3_backup_finish, sqlite3_backup_init, sqlite3_backup_step,
    sqlite3_bind_double, sqlite3_bind_int64, sqlite3_bind_null, sqlite3_bind_parameter_count,
    sqlite3_bind_text, sqlite3_changes64, sqlite3_close, sqlite3_column_bytes,
    sqlite3_column_count, sqlite3_column_int64, sqlite3_column_text, sqlite3_db_config,
    sqlite3_db_readonly, sqlite3_errcode, sqlite3_errmsg, sqlite3_exec, sqlite3_finalize,
    sqlite3_get_autocommit, sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_progress_handler,
    sqlite3_reset, sqlite3_set_authorizer, sqlite3_step, sqlite3_stmt, sqlite3_stmt_explain,
    sqlite3_stmt_isexplain, sqlite3_stmt_readonly, sqlite3_total_changes64, stmt_status,
};

const PROGRESS_OPCODES: c_int = 1000;

const NONDETERMINISTIC_FUNCTIONS: &[&str] = &[
    "random",
    "randomblob",
    "changes",
    "last_insert_rowid",
    "total_changes",
];

const TIME_FUNCTIONS: &[&str] = &[
    "julianday",
    "unixepoch",
    "date",
    "time",
    "datetime",
    "strftime",
    "timediff",
    "current_time",
    "current_date",
    "current_timestamp",
];

const ORDER_DEPENDENT_FUNCTIONS: &[&str] = &[
    "sum",
    "avg",
    "total",
    "group_concat",
    "string_agg",
    "json_group_array",
    "json_group_object",
    "jsonb_group_array",
    "jsonb_group_object",
    "row_number",
    "ntile",
    "first_value",
    "last_value",
    "nth_value",
    "lag",
    "lead",
];

const SCHEMA_TABLES: &[&str] = &[
    "sqlite_schema",
    "sqlite_master",
    "sqlite_temp_schema",
    "sqlite_temp_master",
];

const STAT_TABLE_PREFIX: &str = "sqlite_stat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Internal,
    UserSelect,
    UserDml,
    UserDdl,
    UserMigration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    OpenFailed,
    NotReadOnlyConnection,
    NotWritableConnection,
    GuardSetupFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseError {
    CloseFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    SourceBusy(String),
    SnapshotFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepError {
    StepFailed,
    Timeout,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckError {
    EmptyStatement,
    MultipleStatements,
    StatementRejected,
    StatementInvalid,
    StatementNotReadOnly,
    StatementNotWrite,
    StatementNotCreateIndex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaEntry {
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    OpenFailed(String),
    GuardSetupFailed,
    Check(CheckError),
    Timeout,
    Interrupted,
    ApplyFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindError {
    ParameterCountMismatch,
    BindNumberOutOfRange,
    DuplicateBindNumber,
    MissingBindNumber,
    BindFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplainPlanError {
    Check(CheckError),
    Bind(BindError),
    ExplainFailed,
    Step(StepError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptReason {
    Timeout,
    Signal,
}

pub struct StepControl<'a> {
    timeout_ms: u64,
    cancel: &'a AtomicBool,
    reason: Option<InterruptReason>,
    deadline: Option<Instant>,
}

impl<'a> StepControl<'a> {
    pub fn new(timeout_ms: u64, cancel: &'a AtomicBool) -> Self {
        Self {
            timeout_ms,
            cancel,
            reason: None,
            deadline: None,
        }
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    pub fn start(&mut self) {
        self.reason = None;
        self.deadline = if self.timeout_ms == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(self.timeout_ms))
        };
    }

    fn should_stop(&mut self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            self.reason = Some(InterruptReason::Signal);
            return true;
        }
        if let Some(deadline) = self.deadline
            && Instant::now() >= deadline
        {
            self.reason = Some(InterruptReason::Timeout);
            return true;
        }
        false
    }

    fn stop_error(&mut self) -> Option<StepError> {
        if !self.should_stop() {
            return None;
        }
        match self.reason {
            Some(InterruptReason::Timeout) => Some(StepError::Timeout),
            Some(InterruptReason::Signal) => Some(StepError::Interrupted),
            None => None,
        }
    }

    fn interrupt_error(&self, rc: c_int) -> StepError {
        if rc == SQLITE_INTERRUPT {
            match self.reason {
                Some(InterruptReason::Timeout) => return StepError::Timeout,
                Some(InterruptReason::Signal) => return StepError::Interrupted,
                None => {}
            }
        }
        StepError::StepFailed
    }

    pub(crate) fn check_stop(&mut self) -> bool {
        self.should_stop()
    }

    pub(crate) fn start_check_error(&self) -> StepError {
        self.interrupt_error(SQLITE_INTERRUPT)
    }

    pub(crate) fn interrupt_reason(&self) -> Option<InterruptReason> {
        self.reason
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TableWarnings {
    pub no_analyze_stats: bool,
    pub data_too_small: bool,
    pub rows: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Clues {
    pub nondeterministic_function: Option<&'static str>,
    pub schema_table: Option<&'static str>,
    pub order_dependent_function: Option<&'static str>,
    pub time_function: Option<&'static str>,
    pub view_or_cte: bool,
}

impl Clues {
    pub fn merge(a: Clues, b: Clues) -> Clues {
        Clues {
            nondeterministic_function: a.nondeterministic_function.or(b.nondeterministic_function),
            schema_table: a.schema_table.or(b.schema_table),
            order_dependent_function: a.order_dependent_function.or(b.order_dependent_function),
            time_function: a.time_function.or(b.time_function),
            view_or_cte: a.view_or_cte || b.view_or_cte,
        }
    }

    pub fn always_incomparable(self) -> bool {
        self.nondeterministic_function.is_some() || self.schema_table.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BindValue {
    Int(i64),
    Real(f64),
    Text(String),
    Null,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BindArg {
    pub number: u64,
    pub value: BindValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    Scan,
    Search,
    TempBtree,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanLabel {
    pub kind: PlanKind,
    pub covering: bool,
    pub automatic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    pub id: i64,
    pub parent: i64,
    pub label: PlanLabel,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub rows: Vec<PlanRow>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub rows_read: u32,
    pub rows_written: u32,
    pub fullscan_steps: u32,
    pub vm_steps: u32,
    pub sort_ops: u32,
    pub autoindex_rows: u32,
}

pub(crate) struct DbState {
    pub(crate) mode: Mode,
    pub(crate) seen_create_index: bool,
    pub(crate) seen_write: bool,
    candidate_index: Option<String>,
    capture_index_target: bool,
    index_target: Option<String>,
    pub(crate) clues: Clues,
}

impl DbState {
    pub(crate) fn new() -> Self {
        Self {
            mode: Mode::Internal,
            seen_create_index: false,
            seen_write: false,
            candidate_index: None,
            capture_index_target: false,
            index_target: None,
            clues: Clues::default(),
        }
    }

    pub(crate) fn enter_mode(&mut self, mode: Mode) -> Mode {
        let previous = self.mode;
        self.mode = mode;
        self.seen_create_index = false;
        self.seen_write = false;
        self.candidate_index = None;
        previous
    }

    fn allows(
        &mut self,
        action_code: c_int,
        arg1: *const c_char,
        arg2: *const c_char,
        arg3: *const c_char,
    ) -> bool {
        match self.mode {
            Mode::Internal => true,
            Mode::UserSelect => matches!(
                action_code,
                SQLITE_SELECT | SQLITE_READ | SQLITE_FUNCTION | SQLITE_RECURSIVE
            ),
            Mode::UserDml => match action_code {
                SQLITE_INSERT | SQLITE_UPDATE | SQLITE_DELETE => {
                    self.seen_write = true;
                    true
                }
                SQLITE_SELECT | SQLITE_READ | SQLITE_FUNCTION | SQLITE_RECURSIVE => true,
                _ => false,
            },
            Mode::UserDdl => match action_code {
                SQLITE_CREATE_INDEX => {
                    self.seen_create_index = true;
                    if self.capture_index_target && self.index_target.is_none() {
                        self.index_target = Some(cstr_to_string(arg2));
                    }
                    let name = cstr_to_string(arg1);
                    self.candidate_index = if name.len() <= 256 && !name.is_empty() {
                        Some(name)
                    } else {
                        None
                    };
                    true
                }
                SQLITE_READ | SQLITE_FUNCTION => true,
                SQLITE_INSERT => is_schema_table(arg1) && is_main_schema(arg3),
                SQLITE_REINDEX => self.seen_create_index,
                _ => false,
            },
            Mode::UserMigration => match action_code {
                SQLITE_CREATE_INDEX | SQLITE_DROP_INDEX | SQLITE_SELECT | SQLITE_READ
                | SQLITE_FUNCTION | SQLITE_REINDEX => true,
                SQLITE_CREATE_TABLE => is_main_schema(arg3),
                SQLITE_ALTER_TABLE => is_main_schema(arg1),
                SQLITE_INSERT => {
                    is_main_schema(arg3) && (is_schema_table(arg1) || is_stat_table(arg1))
                }
                SQLITE_DELETE | SQLITE_UPDATE => {
                    (is_main_schema(arg3) || is_temp_schema(arg3))
                        && (is_schema_table(arg1) || is_stat_table(arg1))
                }
                _ => false,
            },
        }
    }

    fn note_clues(
        &mut self,
        action_code: c_int,
        arg1: *const c_char,
        arg2: *const c_char,
        arg4: *const c_char,
    ) {
        if !arg4.is_null() {
            self.clues.view_or_cte = true;
        }
        match action_code {
            SQLITE_FUNCTION => {
                if arg2.is_null() {
                    return;
                }
                let name = cstr_lossy(arg2);
                if self.clues.nondeterministic_function.is_none() {
                    self.clues.nondeterministic_function =
                        find_name(NONDETERMINISTIC_FUNCTIONS, &name);
                }
                if self.clues.order_dependent_function.is_none() {
                    self.clues.order_dependent_function =
                        find_name(ORDER_DEPENDENT_FUNCTIONS, &name);
                }
                if self.clues.time_function.is_none() {
                    self.clues.time_function = find_name(TIME_FUNCTIONS, &name);
                }
            }
            SQLITE_READ => {
                if arg1.is_null() || self.clues.schema_table.is_some() {
                    return;
                }
                let name = cstr_lossy(arg1);
                if let Some(entry) = find_name(SCHEMA_TABLES, &name) {
                    self.clues.schema_table = Some(entry);
                } else if name.len() >= STAT_TABLE_PREFIX.len()
                    && name[..STAT_TABLE_PREFIX.len()].eq_ignore_ascii_case(STAT_TABLE_PREFIX)
                {
                    self.clues.schema_table = Some("sqlite_stat*");
                }
            }
            _ => {}
        }
    }
}

pub struct Statement {
    raw: *mut sqlite3_stmt,
}

impl Statement {
    pub fn as_ptr(&self) -> *mut sqlite3_stmt {
        self.raw
    }

    pub fn column_count(&self) -> c_int {
        unsafe { sqlite3_column_count(self.raw) }
    }

    pub fn reset(&mut self) -> Result<(), StepError> {
        if unsafe { sqlite3_reset(self.raw) } != SQLITE_OK {
            return Err(StepError::StepFailed);
        }
        Ok(())
    }

    pub fn counters(&self) -> Counters {
        statement_counters(self.raw)
    }

    pub fn take_counters(&mut self) -> Counters {
        take_counters(self.raw)
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { sqlite3_finalize(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

pub struct Db {
    pub(crate) handle: Option<*mut sqlite3>,
    pub(crate) state: Box<DbState>,
}

impl Drop for Db {
    fn drop(&mut self) {
        if let Some(conn) = self.handle.take() {
            unsafe {
                sqlite3_set_authorizer(conn, None, ptr::null_mut());
                sqlite3_close(conn);
            }
        }
    }
}

impl Db {
    pub fn open_read_only(path: &Path) -> Result<Self, OpenError> {
        let c_path = path_to_cstring(path).ok_or(OpenError::OpenFailed)?;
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
            return Err(OpenError::OpenFailed);
        }
        if rc != SQLITE_OK {
            unsafe { sqlite3_close(handle) };
            return Err(OpenError::OpenFailed);
        }

        let mut db = Self {
            handle: Some(handle),
            state: Box::new(DbState::new()),
        };

        let main_name = CString::new("main").unwrap();
        if unsafe { sqlite3_db_readonly(handle, main_name.as_ptr()) } != 1 {
            return Err(OpenError::NotReadOnlyConnection);
        }
        if !disable_double_quoted_strings(handle) {
            return Err(OpenError::GuardSetupFailed);
        }
        let no_ckpt_rc = unsafe {
            sqlite3_db_config(
                handle,
                SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                1 as c_int,
                ptr::null_mut::<c_int>(),
            )
        };
        if no_ckpt_rc != SQLITE_OK {
            return Err(OpenError::GuardSetupFailed);
        }

        let state_ptr = (&mut *db.state as *mut DbState).cast::<c_void>();
        if unsafe { sqlite3_set_authorizer(handle, Some(authorizer), state_ptr) } != SQLITE_OK {
            return Err(OpenError::GuardSetupFailed);
        }
        let query_only = CString::new("PRAGMA query_only=1").unwrap();
        let pragma_rc = unsafe {
            sqlite3_exec(
                handle,
                query_only.as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if pragma_rc != SQLITE_OK {
            return Err(OpenError::GuardSetupFailed);
        }
        Ok(db)
    }

    pub fn open_writable(path: &Path) -> Result<Self, OpenError> {
        let c_path = path_to_cstring(path).ok_or(OpenError::OpenFailed)?;
        let mut handle: *mut sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_NOFOLLOW;
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut handle, flags, ptr::null()) };
        if handle.is_null() {
            return Err(OpenError::OpenFailed);
        }
        if rc != SQLITE_OK {
            unsafe { sqlite3_close(handle) };
            return Err(OpenError::OpenFailed);
        }

        let mut db = Self {
            handle: Some(handle),
            state: Box::new(DbState::new()),
        };

        let main_name = CString::new("main").unwrap();
        if unsafe { sqlite3_db_readonly(handle, main_name.as_ptr()) } != 0 {
            return Err(OpenError::NotWritableConnection);
        }
        if !disable_double_quoted_strings(handle) {
            return Err(OpenError::GuardSetupFailed);
        }
        let fk_sql = CString::new("PRAGMA foreign_keys=ON").unwrap();
        if unsafe {
            sqlite3_exec(
                handle,
                fk_sql.as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } != SQLITE_OK
        {
            return Err(OpenError::GuardSetupFailed);
        }
        let state_ptr = (&mut *db.state as *mut DbState).cast::<c_void>();
        if unsafe { sqlite3_set_authorizer(handle, Some(authorizer), state_ptr) } != SQLITE_OK {
            return Err(OpenError::GuardSetupFailed);
        }
        Ok(db)
    }

    pub fn close(mut self) -> Result<(), CloseError> {
        let Some(conn) = self.handle.take() else {
            return Ok(());
        };
        unsafe { sqlite3_set_authorizer(conn, None, ptr::null_mut()) };
        if unsafe { sqlite3_close(conn) } != SQLITE_OK {
            return Err(CloseError::CloseFailed);
        }
        Ok(())
    }

    pub fn clues(&self) -> Clues {
        self.state.clues
    }

    pub fn message(&self) -> String {
        let Some(conn) = self.handle else {
            return String::new();
        };
        capture_errmsg(conn)
    }

    pub fn error_code(&self) -> c_int {
        let Some(conn) = self.handle else {
            return SQLITE_OK;
        };
        unsafe { sqlite3_errcode(conn) }
    }

    pub(crate) fn connection(&self) -> *mut sqlite3 {
        self.handle.expect("database connection must be open")
    }

    pub fn copy_snapshot_to(&self, dest_path: &Path) -> Result<(), SnapshotError> {
        let c_dest = path_to_cstring(dest_path)
            .ok_or_else(|| SnapshotError::SnapshotFailed("invalid destination path".to_string()))?;
        let mut handle: *mut sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOFOLLOW;
        let open_rc = unsafe { sqlite3_open_v2(c_dest.as_ptr(), &mut handle, flags, ptr::null()) };
        if handle.is_null() {
            return Err(SnapshotError::SnapshotFailed(
                "cannot allocate sqlite handle".to_string(),
            ));
        }
        let mut guard = RawDbGuard {
            handle: Some(handle),
        };
        if open_rc != SQLITE_OK {
            return Err(SnapshotError::SnapshotFailed(capture_errmsg(handle)));
        }

        let main_name = CString::new("main").unwrap();
        let backup = unsafe {
            sqlite3_backup_init(
                handle,
                main_name.as_ptr(),
                self.connection(),
                main_name.as_ptr(),
            )
        };
        if backup.is_null() {
            return Err(SnapshotError::SnapshotFailed(capture_errmsg(handle)));
        }
        let step_rc = unsafe { sqlite3_backup_step(backup, -1) };
        let finish_rc = unsafe { sqlite3_backup_finish(backup) };
        if step_rc != SQLITE_DONE || finish_rc != SQLITE_OK {
            let detail = capture_errmsg(handle);
            if (step_rc & 0xff) == SQLITE_BUSY {
                return Err(SnapshotError::SourceBusy(detail));
            }
            return Err(SnapshotError::SnapshotFailed(detail));
        }

        let journal_delete = CString::new("PRAGMA journal_mode=DELETE").unwrap();
        let journal_rc = unsafe {
            sqlite3_exec(
                handle,
                journal_delete.as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if journal_rc != SQLITE_OK {
            return Err(SnapshotError::SnapshotFailed(capture_errmsg(handle)));
        }

        let conn = guard.handle.take().unwrap();
        if unsafe { sqlite3_close(conn) } != SQLITE_OK {
            let detail = capture_errmsg(conn);
            unsafe { sqlite3_close(conn) };
            return Err(SnapshotError::SnapshotFailed(detail));
        }
        Ok(())
    }

    pub fn prepare_select(&mut self, sql: &str) -> Result<Statement, CheckError> {
        self.state.clues = Clues::default();
        let previous = self.state.enter_mode(Mode::UserSelect);
        let outcome = self.prepare_single(sql);
        self.state.mode = previous;

        let statement = outcome?.ok_or(CheckError::EmptyStatement)?;
        if unsafe { sqlite3_stmt_readonly(statement.as_ptr()) } != 1 {
            return Err(CheckError::StatementNotReadOnly);
        }
        Ok(statement)
    }

    pub fn check_select(&mut self, sql: &str) -> Result<(), CheckError> {
        let _stmt = self.prepare_select(sql)?;
        Ok(())
    }

    pub fn prepare_write(&mut self, sql: &str) -> Result<Statement, CheckError> {
        self.state.clues = Clues::default();
        let previous = self.state.enter_mode(Mode::UserDml);
        let outcome = if !starts_with_write_keyword(sql) {
            Err(CheckError::StatementNotWrite)
        } else {
            self.prepare_single(sql)
                .and_then(|opt| opt.ok_or(CheckError::EmptyStatement))
        };
        let seen_write = self.state.seen_write;
        self.state.mode = previous;

        let statement = outcome?;
        if unsafe { sqlite3_stmt_readonly(statement.as_ptr()) } != 0 || !seen_write {
            return Err(CheckError::StatementNotWrite);
        }
        Ok(statement)
    }

    pub fn check_write(&mut self, sql: &str) -> Result<(), CheckError> {
        let _stmt = self.prepare_write(sql)?;
        Ok(())
    }

    pub fn read_schema_entries(&mut self) -> Result<Vec<SchemaEntry>, StepError> {
        let previous = self.state.enter_mode(Mode::UserSelect);
        let saved_clues = self.state.clues;
        let outcome = (|| {
            let statement = self
                .prepare_single("SELECT name, sql FROM main.sqlite_schema WHERE sql IS NOT NULL")
                .map_err(|_| StepError::StepFailed)?
                .ok_or(StepError::StepFailed)?;
            let mut entries = Vec::new();
            loop {
                match unsafe { sqlite3_step(statement.as_ptr()) } {
                    SQLITE_ROW => {
                        entries.push(SchemaEntry {
                            name: column_text(statement.as_ptr(), 0),
                            sql: column_text(statement.as_ptr(), 1),
                        });
                    }
                    SQLITE_DONE => return Ok(entries),
                    _ => return Err(StepError::StepFailed),
                }
            }
        })();
        self.state.mode = previous;
        self.state.clues = saved_clues;
        outcome
    }

    pub fn table_exists(
        &mut self,
        table: &str,
        control: &mut StepControl<'_>,
    ) -> Result<bool, StepError> {
        let count = self.diagnostic_int(
            "SELECT count(*) FROM main.sqlite_schema WHERE type IN ('table', 'view') AND name = ?1 COLLATE NOCASE",
            &[BindArg {
                number: 1,
                value: BindValue::Text(table.to_string()),
            }],
            control,
        )?;
        Ok(count != 0)
    }

    pub fn bytes_in_use(&mut self, control: &mut StepControl<'_>) -> Result<u64, StepError> {
        let pages = self.pragma_int("PRAGMA page_count", control)?;
        let free = self.pragma_int("PRAGMA freelist_count", control)?;
        let page_size = self.pragma_int("PRAGMA page_size", control)?;
        let used = u64::try_from((pages - free).max(0)).unwrap_or(0);
        let bytes_per_page = u64::try_from(page_size.max(0)).unwrap_or(0);
        Ok(used.saturating_mul(bytes_per_page))
    }

    fn pragma_int(&mut self, sql: &str, control: &mut StepControl<'_>) -> Result<i64, StepError> {
        let previous = self.state.enter_mode(Mode::Internal);
        let outcome = (|| {
            let statement = self
                .prepare_single(sql)
                .map_err(|_| StepError::StepFailed)?
                .ok_or(StepError::StepFailed)?;
            control.start();
            let _progress = ProgressGuard::install(self.connection(), control);
            let rc = unsafe { sqlite3_step(statement.as_ptr()) };
            if rc != SQLITE_ROW {
                return Err(control.interrupt_error(rc));
            }
            Ok(unsafe { sqlite3_column_int64(statement.as_ptr(), 0) })
        })();
        self.state.mode = previous;
        outcome
    }

    pub fn begin_write(&mut self, control: &mut StepControl<'_>) -> Result<(), StepError> {
        let previous = self.state.enter_mode(Mode::Internal);
        let outcome = (|| {
            control.start();
            if let Some(stop) = control.stop_error() {
                return Err(stop);
            }
            let sql = CString::new("BEGIN IMMEDIATE").unwrap();
            if unsafe {
                sqlite3_exec(
                    self.connection(),
                    sql.as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            } != SQLITE_OK
            {
                return Err(StepError::StepFailed);
            }
            Ok(())
        })();
        self.state.mode = previous;
        outcome
    }

    pub fn rollback_write(&mut self) -> Result<(), StepError> {
        if unsafe { sqlite3_get_autocommit(self.connection()) } != 0 {
            return Ok(());
        }
        let previous = self.state.enter_mode(Mode::Internal);
        let sql = CString::new("ROLLBACK").unwrap();
        let rc = unsafe {
            sqlite3_exec(
                self.connection(),
                sql.as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        self.state.mode = previous;
        if rc != SQLITE_OK {
            return Err(StepError::StepFailed);
        }
        Ok(())
    }

    pub fn changes(&self) -> u64 {
        u64::try_from(unsafe { sqlite3_changes64(self.connection()) }.max(0)).unwrap_or(0)
    }

    pub fn total_changes(&self) -> u64 {
        u64::try_from(unsafe { sqlite3_total_changes64(self.connection()) }.max(0)).unwrap_or(0)
    }

    pub fn check_create_index(&mut self, sql: &str) -> Result<(), CheckError> {
        let previous = self.state.enter_mode(Mode::UserDdl);
        let outcome = self.prepare_single(sql);
        let seen_create_index = self.state.seen_create_index;
        self.state.mode = previous;

        let statement = outcome?.ok_or(CheckError::EmptyStatement)?;
        if !seen_create_index || unsafe { sqlite3_stmt_readonly(statement.as_ptr()) } != 0 {
            return Err(CheckError::StatementNotCreateIndex);
        }
        Ok(())
    }

    pub fn index_target(&mut self, sql: &str) -> Result<String, CheckError> {
        self.state.capture_index_target = true;
        self.state.index_target = None;
        let check = self.check_create_index(sql);
        self.state.capture_index_target = false;
        let target = self.state.index_target.take();
        check?;
        target.ok_or(CheckError::StatementNotCreateIndex)
    }

    pub fn step_all(
        &mut self,
        statement: &mut Statement,
        control: &mut StepControl<'_>,
        collector: Option<(&mut RowCollector, &mut Budget)>,
    ) -> Result<u64, StepError> {
        self.step_all_in_mode(Mode::UserSelect, statement, control, collector)
    }

    pub fn step_dml(
        &mut self,
        statement: &mut Statement,
        control: &mut StepControl<'_>,
        collector: Option<(&mut RowCollector, &mut Budget)>,
    ) -> Result<u64, StepError> {
        self.step_all_in_mode(Mode::UserDml, statement, control, collector)
    }

    fn step_all_in_mode(
        &mut self,
        mode: Mode,
        statement: &mut Statement,
        control: &mut StepControl<'_>,
        mut collector: Option<(&mut RowCollector, &mut Budget)>,
    ) -> Result<u64, StepError> {
        let previous = self.state.enter_mode(mode);
        control.start();

        let conn = self.connection();
        let _progress = ProgressGuard::install(conn, control);

        let mut rows = 0u64;
        let outcome = loop {
            match unsafe { sqlite3_step(statement.as_ptr()) } {
                SQLITE_ROW => {
                    rows += 1;
                    if let Some((ref mut rows_out, ref mut budget)) = collector {
                        unsafe { rows_out.add(statement.as_ptr(), budget) };
                    }
                }
                SQLITE_DONE => break Ok(rows),
                rc => break Err(control.interrupt_error(rc)),
            }
        };
        drop(_progress);
        self.state.mode = previous;
        outcome
    }

    pub fn explain_plan(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: Option<&mut StepControl<'_>>,
    ) -> Result<Plan, ExplainPlanError> {
        self.explain_plan_in_mode(sql, binds, control, Mode::UserSelect)
    }

    pub fn explain_dml(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Result<Plan, ExplainPlanError> {
        self.explain_plan_in_mode(sql, binds, Some(control), Mode::UserDml)
    }

    fn explain_plan_in_mode(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        mut control: Option<&mut StepControl<'_>>,
        mode: Mode,
    ) -> Result<Plan, ExplainPlanError> {
        if let Some(ref mut running) = control {
            running.start();
            if let Some(stop) = running.stop_error() {
                return Err(ExplainPlanError::Step(stop));
            }
        }
        let conn = self.connection();
        let _progress = control
            .as_deref_mut()
            .map(|running| ProgressGuard::install(conn, running));

        let mut statement = match mode {
            Mode::UserDml => self.prepare_write(sql),
            _ => self.prepare_select(sql),
        }
        .map_err(ExplainPlanError::Check)?;
        bind_all(&mut statement, binds).map_err(ExplainPlanError::Bind)?;

        let previous = self.state.enter_mode(mode);
        let outcome = (|| {
            if unsafe { sqlite3_stmt_explain(statement.as_ptr(), 2) } != SQLITE_OK {
                return Err(ExplainPlanError::ExplainFailed);
            }
            if statement.column_count() != 4 {
                return Err(ExplainPlanError::ExplainFailed);
            }

            let mut rows = Vec::new();
            loop {
                match unsafe { sqlite3_step(statement.as_ptr()) } {
                    SQLITE_ROW => {
                        let text = unsafe { sqlite3_column_text(statement.as_ptr(), 3) };
                        if text.is_null() {
                            return Err(ExplainPlanError::ExplainFailed);
                        }
                        let len =
                            usize::try_from(unsafe { sqlite3_column_bytes(statement.as_ptr(), 3) })
                                .unwrap_or(0);
                        let detail = String::from_utf8_lossy(unsafe {
                            std::slice::from_raw_parts(text, len)
                        })
                        .into_owned();
                        let label = classify_detail(&detail);
                        rows.push(PlanRow {
                            id: unsafe { sqlite3_column_int64(statement.as_ptr(), 0) },
                            parent: unsafe { sqlite3_column_int64(statement.as_ptr(), 1) },
                            label,
                            detail,
                        });
                    }
                    SQLITE_DONE => break,
                    rc => {
                        if let Some(ref running) = control
                            && rc == SQLITE_INTERRUPT
                        {
                            return Err(ExplainPlanError::Step(running.interrupt_error(rc)));
                        }
                        return Err(ExplainPlanError::ExplainFailed);
                    }
                }
            }
            Ok(Plan { rows })
        })();

        drop(_progress);
        self.state.mode = previous;

        if outcome.is_ok()
            && let Some(ref mut running) = control
            && let Some(stop) = running.stop_error()
        {
            return Err(ExplainPlanError::Step(stop));
        }
        outcome
    }

    pub fn table_warnings(
        &mut self,
        table: &str,
        control: &mut StepControl<'_>,
    ) -> Result<TableWarnings, StepError> {
        let has_stat1 = self.diagnostic_int(
            "SELECT count(*) FROM main.sqlite_schema WHERE type = 'table' AND name = 'sqlite_stat1'",
            &[],
            control,
        )? != 0;
        let has_stats = has_stat1
            && self.diagnostic_int(
                "SELECT count(*) FROM main.sqlite_stat1 WHERE tbl = ?1 COLLATE NOCASE AND length(trim(stat)) > 0",
                &[BindArg {
                    number: 1,
                    value: BindValue::Text(table.to_string()),
                }],
                control,
            )? != 0;

        let mut query = String::from("SELECT count(*) FROM (SELECT 1 FROM main.\"");
        for ch in table.chars() {
            query.push(ch);
            if ch == '"' {
                query.push('"');
            }
        }
        query.push_str("\" LIMIT 1000)");
        let rows = self.diagnostic_int(&query, &[], control)?;
        let count = u64::try_from(rows.max(0)).unwrap_or(0);
        Ok(TableWarnings {
            no_analyze_stats: !has_stats,
            data_too_small: count < 1000,
            rows: count,
        })
    }

    pub fn find_bind_dependent_partial_index(
        &mut self,
        plan: &Plan,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Option<String> {
        if binds.is_empty() || !plan_mentions_any_index(plan) {
            return None;
        }
        let names = self
            .diagnostic_texts(
                "SELECT name FROM main.sqlite_schema WHERE type = 'index' AND sql IS NOT NULL",
                &[],
                control,
            )
            .ok()?;

        let mut used: Vec<&str> = Vec::new();
        for row in &plan.rows {
            let Some(name) = used_index_name(&row.detail, &names) else {
                continue;
            };
            if !used
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                used.push(name);
            }
        }
        if used.is_empty() {
            return None;
        }

        let unknown_binds: Vec<BindArg> = (1..=binds.len())
            .map(|n| BindArg {
                number: n as u64,
                value: BindValue::Null,
            })
            .collect();

        let saved_clues = self.state.clues;
        let unknown_plan = self.explain_plan(sql, &unknown_binds, Some(control)).ok();
        self.state.clues = saved_clues;
        let unknown_plan = unknown_plan?;

        for name in used {
            if plan_uses_index(&unknown_plan, &names, name) {
                continue;
            }
            if self.index_is_partial(name, control).ok() == Some(true) {
                return Some(name.to_string());
            }
        }
        None
    }

    fn index_is_partial(
        &mut self,
        name: &str,
        control: &mut StepControl<'_>,
    ) -> Result<bool, StepError> {
        let Some(table) = self.diagnostic_text(
            "SELECT tbl_name FROM main.sqlite_schema WHERE type = 'index' AND name = ?1 COLLATE NOCASE",
            &[BindArg {
                number: 1,
                value: BindValue::Text(name.to_string()),
            }],
            control,
        )?
        else {
            return Ok(false);
        };

        let mut query = String::from("PRAGMA main.index_list(\"");
        for ch in table.chars() {
            query.push(ch);
            if ch == '"' {
                query.push('"');
            }
        }
        query.push_str("\")");

        let previous = self.state.enter_mode(Mode::Internal);
        let prepared = self.prepare_single(&query);
        let result = (|| {
            let Some(statement) = prepared.map_err(|_| StepError::StepFailed)? else {
                return Ok(false);
            };
            if statement.column_count() < 5 {
                return Ok(false);
            }
            control.start();
            let _progress = ProgressGuard::install(self.connection(), control);
            loop {
                match unsafe { sqlite3_step(statement.as_ptr()) } {
                    SQLITE_ROW => {
                        let col = column_text(statement.as_ptr(), 1);
                        if col.eq_ignore_ascii_case(name) {
                            return Ok(unsafe { sqlite3_column_int64(statement.as_ptr(), 4) } != 0);
                        }
                    }
                    SQLITE_DONE => return Ok(false),
                    rc => return Err(control.interrupt_error(rc)),
                }
            }
        })();
        self.state.mode = previous;
        result
    }

    fn diagnostic_int(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Result<i64, StepError> {
        let previous = self.state.enter_mode(Mode::UserSelect);
        let saved_clues = self.state.clues;
        let outcome = (|| {
            let mut statement = self
                .prepare_single(sql)
                .map_err(|_| StepError::StepFailed)?
                .ok_or(StepError::StepFailed)?;
            bind_all(&mut statement, binds).map_err(|_| StepError::StepFailed)?;
            control.start();
            let _progress = ProgressGuard::install(self.connection(), control);
            let rc = unsafe { sqlite3_step(statement.as_ptr()) };
            if rc != SQLITE_ROW {
                return Err(control.interrupt_error(rc));
            }
            Ok(unsafe { sqlite3_column_int64(statement.as_ptr(), 0) })
        })();
        self.state.mode = previous;
        self.state.clues = saved_clues;
        outcome
    }

    fn diagnostic_text(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Result<Option<String>, StepError> {
        let previous = self.state.enter_mode(Mode::UserSelect);
        let saved_clues = self.state.clues;
        let outcome = (|| {
            let mut statement = self
                .prepare_single(sql)
                .map_err(|_| StepError::StepFailed)?
                .ok_or(StepError::StepFailed)?;
            bind_all(&mut statement, binds).map_err(|_| StepError::StepFailed)?;
            control.start();
            let _progress = ProgressGuard::install(self.connection(), control);
            match unsafe { sqlite3_step(statement.as_ptr()) } {
                SQLITE_DONE => Ok(None),
                SQLITE_ROW => Ok(column_text_opt(statement.as_ptr(), 0)),
                rc => Err(control.interrupt_error(rc)),
            }
        })();
        self.state.mode = previous;
        self.state.clues = saved_clues;
        outcome
    }

    fn diagnostic_texts(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Result<Vec<String>, StepError> {
        let previous = self.state.enter_mode(Mode::UserSelect);
        let saved_clues = self.state.clues;
        let outcome = (|| {
            let mut statement = self
                .prepare_single(sql)
                .map_err(|_| StepError::StepFailed)?
                .ok_or(StepError::StepFailed)?;
            bind_all(&mut statement, binds).map_err(|_| StepError::StepFailed)?;
            control.start();
            let _progress = ProgressGuard::install(self.connection(), control);
            let mut out = Vec::new();
            loop {
                match unsafe { sqlite3_step(statement.as_ptr()) } {
                    SQLITE_ROW => {
                        if let Some(text) = column_text_opt(statement.as_ptr(), 0) {
                            out.push(text);
                        }
                    }
                    SQLITE_DONE => return Ok(out),
                    rc => return Err(control.interrupt_error(rc)),
                }
            }
        })();
        self.state.mode = previous;
        self.state.clues = saved_clues;
        outcome
    }

    pub(crate) fn prepare_single(&mut self, sql: &str) -> Result<Option<Statement>, CheckError> {
        let c_sql = CString::new(sql).map_err(|_| CheckError::StatementInvalid)?;
        let mut raw: *mut sqlite3_stmt = ptr::null_mut();
        let mut tail: *const c_char = ptr::null();
        let rc = unsafe {
            sqlite3_prepare_v2(self.connection(), c_sql.as_ptr(), -1, &mut raw, &mut tail)
        };
        if rc != SQLITE_OK {
            return Err(if rc == crate::sqlite::SQLITE_AUTH {
                CheckError::StatementRejected
            } else {
                CheckError::StatementInvalid
            });
        }
        if raw.is_null() {
            return Ok(None);
        }
        let first = Statement { raw };
        if unsafe { sqlite3_stmt_isexplain(first.as_ptr()) } != 0 {
            return Err(CheckError::StatementRejected);
        }
        if !tail.is_null() {
            let mut extra: *mut sqlite3_stmt = ptr::null_mut();
            let mut extra_tail: *const c_char = ptr::null();
            let extra_rc = unsafe {
                sqlite3_prepare_v2(self.connection(), tail, -1, &mut extra, &mut extra_tail)
            };
            if !extra.is_null() {
                unsafe { sqlite3_finalize(extra) };
                return Err(CheckError::MultipleStatements);
            }
            if extra_rc != SQLITE_OK {
                return Err(CheckError::MultipleStatements);
            }
        }
        Ok(Some(first))
    }
}

pub fn apply_create_index(
    path: &Path,
    sql: &str,
    control: &mut StepControl<'_>,
) -> Result<(), ApplyError> {
    let c_path = path_to_cstring(path)
        .ok_or_else(|| ApplyError::OpenFailed("invalid database path".to_string()))?;
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_NOFOLLOW;
    let open_rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut handle, flags, ptr::null()) };
    if handle.is_null() {
        return Err(ApplyError::OpenFailed(
            "cannot allocate sqlite handle".to_string(),
        ));
    }
    if open_rc != SQLITE_OK {
        let msg = capture_errmsg(handle);
        unsafe { sqlite3_close(handle) };
        return Err(ApplyError::OpenFailed(msg));
    }

    let mut target = Db {
        handle: Some(handle),
        state: Box::new(DbState::new()),
    };
    if !disable_double_quoted_strings(handle) {
        return Err(ApplyError::GuardSetupFailed);
    }
    let state_ptr = (&mut *target.state as *mut DbState).cast::<c_void>();
    if unsafe { sqlite3_set_authorizer(handle, Some(authorizer), state_ptr) } != SQLITE_OK {
        return Err(ApplyError::GuardSetupFailed);
    }

    {
        let previous = target.state.enter_mode(Mode::UserDdl);
        let prepared = target.prepare_single(sql);
        let seen_create_index = target.state.seen_create_index;

        let statement = match prepared {
            Ok(Some(stmt)) => stmt,
            Ok(None) => {
                target.state.mode = previous;
                return Err(ApplyError::Check(CheckError::EmptyStatement));
            }
            Err(err) => {
                target.state.mode = previous;
                return Err(ApplyError::Check(err));
            }
        };
        if !seen_create_index || unsafe { sqlite3_stmt_readonly(statement.as_ptr()) } != 0 {
            target.state.mode = previous;
            return Err(ApplyError::Check(CheckError::StatementNotCreateIndex));
        }

        control.start();
        let _progress = ProgressGuard::install(handle, control);
        let step_rc = unsafe { sqlite3_step(statement.as_ptr()) };
        drop(_progress);
        drop(statement);
        target.state.mode = previous;

        if step_rc != SQLITE_DONE {
            if step_rc == SQLITE_INTERRUPT {
                match control.reason {
                    Some(InterruptReason::Timeout) => return Err(ApplyError::Timeout),
                    Some(InterruptReason::Signal) => return Err(ApplyError::Interrupted),
                    None => {}
                }
            }
            return Err(ApplyError::ApplyFailed(capture_errmsg(handle)));
        }
    }

    let conn = target.handle.take().unwrap();
    unsafe { sqlite3_set_authorizer(conn, None, ptr::null_mut()) };
    if unsafe { sqlite3_close(conn) } != SQLITE_OK {
        let detail = capture_errmsg(conn);
        unsafe { sqlite3_close(conn) };
        return Err(ApplyError::ApplyFailed(detail));
    }
    Ok(())
}

pub fn bind_all(statement: &mut Statement, binds: &[BindArg]) -> Result<(), BindError> {
    let raw_count = unsafe { sqlite3_bind_parameter_count(statement.as_ptr()) };
    let count = usize::try_from(raw_count.max(0)).unwrap_or(0);
    debug_assert!(count <= MAX_PARAMETER_NUMBER as usize);

    if binds.len() > count {
        return Err(BindError::ParameterCountMismatch);
    }

    let mut seen = vec![false; count];
    for bind in binds {
        if bind.number == 0 || bind.number > count as u64 {
            return Err(BindError::BindNumberOutOfRange);
        }
        let pos = (bind.number - 1) as usize;
        if seen[pos] {
            return Err(BindError::DuplicateBindNumber);
        }
        seen[pos] = true;
    }
    if binds.len() != count {
        return Err(BindError::MissingBindNumber);
    }

    for bind in binds {
        let index = bind.number as c_int;
        let rc = match &bind.value {
            BindValue::Int(value) => unsafe {
                sqlite3_bind_int64(statement.as_ptr(), index, *value)
            },
            BindValue::Real(value) => unsafe {
                sqlite3_bind_double(statement.as_ptr(), index, *value)
            },
            BindValue::Text(value) => {
                let bytes = value.as_bytes();
                let len = c_int::try_from(bytes.len()).map_err(|_| BindError::BindFailed)?;
                unsafe {
                    sqlite3_bind_text(
                        statement.as_ptr(),
                        index,
                        bytes.as_ptr().cast::<c_char>(),
                        len,
                        SQLITE_TRANSIENT,
                    )
                }
            }
            BindValue::Null => unsafe { sqlite3_bind_null(statement.as_ptr(), index) },
        };
        if rc != SQLITE_OK {
            return Err(BindError::BindFailed);
        }
    }
    Ok(())
}

pub fn statement_counters(statement: *mut sqlite3_stmt) -> Counters {
    Counters {
        rows_read: read_counter(statement, StmtStatusOp::RowsRead),
        rows_written: read_counter(statement, StmtStatusOp::RowsWritten),
        fullscan_steps: read_counter(statement, StmtStatusOp::FullscanStep),
        vm_steps: read_counter(statement, StmtStatusOp::VmStep),
        sort_ops: read_counter(statement, StmtStatusOp::Sort),
        autoindex_rows: read_counter(statement, StmtStatusOp::Autoindex),
    }
}

fn read_counter(statement: *mut sqlite3_stmt, op: StmtStatusOp) -> u32 {
    unsafe { stmt_status(statement, op, false) as u32 }
}

pub fn take_counters(statement: *mut sqlite3_stmt) -> Counters {
    Counters {
        rows_read: take_counter(statement, StmtStatusOp::RowsRead),
        rows_written: take_counter(statement, StmtStatusOp::RowsWritten),
        fullscan_steps: take_counter(statement, StmtStatusOp::FullscanStep),
        vm_steps: take_counter(statement, StmtStatusOp::VmStep),
        sort_ops: take_counter(statement, StmtStatusOp::Sort),
        autoindex_rows: take_counter(statement, StmtStatusOp::Autoindex),
    }
}

fn take_counter(statement: *mut sqlite3_stmt, op: StmtStatusOp) -> u32 {
    unsafe { stmt_status(statement, op, true) as u32 }
}

pub fn classify_detail(detail: &str) -> PlanLabel {
    let kind = if detail.starts_with("SCAN ") {
        PlanKind::Scan
    } else if detail.starts_with("SEARCH ") {
        PlanKind::Search
    } else if detail.starts_with("USE TEMP B-TREE") {
        PlanKind::TempBtree
    } else {
        PlanKind::Other
    };
    if kind != PlanKind::Scan && kind != PlanKind::Search {
        return PlanLabel {
            kind,
            covering: false,
            automatic: false,
        };
    }
    let Some(at) = detail.find(" USING ") else {
        return PlanLabel {
            kind,
            covering: false,
            automatic: false,
        };
    };
    let mut rest = &detail[at + " USING ".len()..];
    let automatic = rest.starts_with("AUTOMATIC ");
    if automatic {
        rest = &rest["AUTOMATIC ".len()..];
        if let Some(after) = rest.strip_prefix("PARTIAL ") {
            rest = after;
        }
    }
    PlanLabel {
        kind,
        covering: rest.starts_with("COVERING INDEX"),
        automatic,
    }
}

fn plan_mentions_any_index(plan: &Plan) -> bool {
    plan.rows.iter().any(|row| row.detail.contains("INDEX "))
}

fn plan_uses_index(plan: &Plan, names: &[String], wanted: &str) -> bool {
    plan.rows.iter().any(|row| {
        used_index_name(&row.detail, names).is_some_and(|used| used.eq_ignore_ascii_case(wanted))
    })
}

pub fn used_index_name<'a>(detail: &str, names: &'a [String]) -> Option<&'a str> {
    let mut best: Option<&'a str> = None;
    for name in names {
        if !detail_uses_index(detail, name) {
            continue;
        }
        if best.is_none_or(|prev| name.len() > prev.len()) {
            best = Some(name.as_str());
        }
    }
    best
}

fn detail_uses_index(detail: &str, name: &str) -> bool {
    let mut offset = 0usize;
    while let Some(pos) = detail[offset..].find("INDEX ") {
        let after = offset + pos + "INDEX ".len();
        if index_reference(&detail[after..], name) {
            return true;
        }
        offset = after;
    }
    false
}

fn index_reference(rest: &str, name: &str) -> bool {
    let Some(after) = rest.strip_prefix(name) else {
        return false;
    };
    after.is_empty() || after.starts_with(" (")
}

pub(crate) fn disable_double_quoted_strings(conn: *mut sqlite3) -> bool {
    let ddl = unsafe {
        sqlite3_db_config(
            conn,
            SQLITE_DBCONFIG_DQS_DDL,
            0 as c_int,
            ptr::null_mut::<c_int>(),
        )
    };
    let dml = unsafe {
        sqlite3_db_config(
            conn,
            SQLITE_DBCONFIG_DQS_DML,
            0 as c_int,
            ptr::null_mut::<c_int>(),
        )
    };
    ddl == SQLITE_OK && dml == SQLITE_OK
}

fn is_schema_table(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    let text = cstr_lossy(name);
    text == "sqlite_master" || text == "sqlite_temp_master"
}

fn is_stat_table(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    let text = cstr_lossy(name);
    text.len() >= STAT_TABLE_PREFIX.len()
        && text[..STAT_TABLE_PREFIX.len()].eq_ignore_ascii_case(STAT_TABLE_PREFIX)
}

fn is_main_schema(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    cstr_lossy(name) == "main"
}

fn is_temp_schema(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    cstr_lossy(name) == "temp"
}

fn starts_with_write_keyword(sql: &str) -> bool {
    let start = crate::sql::lexer::skip_trivia(sql, 0);
    let first = crate::sql::lexer::keyword_at(sql, start);
    first.text.eq_ignore_ascii_case("insert")
        || first.text.eq_ignore_ascii_case("replace")
        || first.text.eq_ignore_ascii_case("update")
        || first.text.eq_ignore_ascii_case("delete")
        || first.text.eq_ignore_ascii_case("with")
}

fn find_name(list: &[&'static str], name: &str) -> Option<&'static str> {
    list.iter()
        .copied()
        .find(|entry| entry.eq_ignore_ascii_case(name))
}

fn cstr_lossy<'a>(ptr: *const c_char) -> std::borrow::Cow<'a, str> {
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy()
}

fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    cstr_lossy(ptr).into_owned()
}

pub(crate) fn capture_errmsg(conn: *mut sqlite3) -> String {
    let ptr = unsafe { sqlite3_errmsg(conn) };
    cstr_to_string(ptr)
}

pub(crate) fn column_text(stmt: *mut sqlite3_stmt, column: c_int) -> String {
    column_text_opt(stmt, column).unwrap_or_default()
}

pub(crate) fn column_text_opt(stmt: *mut sqlite3_stmt, column: c_int) -> Option<String> {
    let text = unsafe { sqlite3_column_text(stmt, column) };
    if text.is_null() {
        return None;
    }
    let len = usize::try_from(unsafe { sqlite3_column_bytes(stmt, column) }).unwrap_or(0);
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

pub(crate) fn path_to_cstring(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_encoded_bytes()).ok()
}

pub(crate) unsafe extern "C" fn authorizer(
    user_data: *mut c_void,
    action_code: c_int,
    arg1: *const c_char,
    arg2: *const c_char,
    arg3: *const c_char,
    arg4: *const c_char,
) -> c_int {
    if user_data.is_null() {
        return SQLITE_DENY;
    }
    let state = unsafe { &mut *user_data.cast::<DbState>() };
    if !state.allows(action_code, arg1, arg2, arg3) {
        return SQLITE_DENY;
    }
    if state.mode == Mode::UserSelect {
        state.note_clues(action_code, arg1, arg2, arg4);
    }
    SQLITE_OK
}

unsafe extern "C" fn progress_handler(user_data: *mut c_void) -> c_int {
    if user_data.is_null() {
        return 1;
    }
    let control = unsafe { &mut *user_data.cast::<StepControl<'_>>() };
    c_int::from(control.should_stop())
}

struct ProgressGuard {
    conn: *mut sqlite3,
}

impl ProgressGuard {
    fn install(conn: *mut sqlite3, control: &mut StepControl<'_>) -> Self {
        unsafe {
            sqlite3_progress_handler(
                conn,
                PROGRESS_OPCODES,
                Some(progress_handler),
                (control as *mut StepControl<'_>).cast::<c_void>(),
            );
        }
        Self { conn }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        unsafe {
            sqlite3_progress_handler(self.conn, 0, None, ptr::null_mut());
        }
    }
}

struct RawDbGuard {
    handle: Option<*mut sqlite3>,
}

impl Drop for RawDbGuard {
    fn drop(&mut self) {
        if let Some(conn) = self.handle.take() {
            unsafe { sqlite3_close(conn) };
        }
    }
}

#[cfg(test)]
pub(crate) fn create_test_database(path: &Path, schema: &str) -> Result<(), String> {
    let c_path = path_to_cstring(path).ok_or_else(|| "invalid path".to_string())?;
    let c_schema = CString::new(schema).map_err(|_| "interior nul in schema".to_string())?;
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let rc = unsafe {
        sqlite3_open_v2(
            c_path.as_ptr(),
            &mut handle,
            SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
            ptr::null(),
        )
    };
    if handle.is_null() || rc != SQLITE_OK {
        if !handle.is_null() {
            unsafe { sqlite3_close(handle) };
        }
        return Err("open failed".to_string());
    }
    let exec_rc = unsafe {
        sqlite3_exec(
            handle,
            c_schema.as_ptr(),
            None,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    let close_rc = unsafe { sqlite3_close(handle) };
    if exec_rc != SQLITE_OK || close_rc != SQLITE_OK {
        return Err("exec or close failed".to_string());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) struct TestWriter {
    handle: *mut sqlite3,
}

#[cfg(test)]
impl Drop for TestWriter {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { sqlite3_close(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

#[cfg(test)]
pub(crate) fn open_test_writer(path: &Path, sql: &str) -> Result<TestWriter, String> {
    let c_path = path_to_cstring(path).ok_or_else(|| "invalid path".to_string())?;
    let c_sql = CString::new(sql).map_err(|_| "interior nul in sql".to_string())?;
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let rc = unsafe {
        sqlite3_open_v2(
            c_path.as_ptr(),
            &mut handle,
            SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
            ptr::null(),
        )
    };
    if handle.is_null() || rc != SQLITE_OK {
        if !handle.is_null() {
            unsafe { sqlite3_close(handle) };
        }
        return Err("open failed".to_string());
    }
    let exec_rc = unsafe {
        sqlite3_exec(
            handle,
            c_sql.as_ptr(),
            None,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if exec_rc != SQLITE_OK {
        unsafe { sqlite3_close(handle) };
        return Err("exec failed".to_string());
    }
    Ok(TestWriter { handle })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use crate::engine::result::{Budget, RowCollector};
    use crate::sqlite::test_lock;

    use super::{
        ApplyError, BindArg, BindError, BindValue, CheckError, Db, PlanKind, SnapshotError,
        StepControl, StepError, apply_create_index, bind_all, classify_detail,
        create_test_database, open_test_writer,
    };

    fn temp_db_path(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let base =
            std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        base.join(format!("qenome-rust-db-{pid}-{id}-{label}.db"))
    }

    #[test]
    fn read_only_guard_rejects_writes_explain_and_multi_statements() {
        let _guard = test_lock();
        let path = temp_db_path("guard");
        create_test_database(
            &path,
            "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x');",
        )
        .unwrap();

        let open_and_move = || Db::open_read_only(&path).unwrap();
        let mut db = open_and_move();

        assert_eq!(db.check_select(""), Err(CheckError::EmptyStatement));
        assert_eq!(
            db.check_select("   -- only comment"),
            Err(CheckError::EmptyStatement)
        );
        assert_eq!(
            db.check_select("SELECT 1; SELECT 2"),
            Err(CheckError::MultipleStatements)
        );
        assert_eq!(
            db.check_select("EXPLAIN SELECT 1"),
            Err(CheckError::StatementRejected)
        );
        assert_eq!(
            db.check_select("INSERT INTO t VALUES (2, 'y')"),
            Err(CheckError::StatementRejected)
        );
        assert_eq!(
            db.check_select("CREATE INDEX ix_a ON t(a)"),
            Err(CheckError::StatementRejected)
        );
        assert!(db.check_select("SELECT a FROM t WHERE b = 'x'").is_ok());
        assert_eq!(db.index_target("CREATE INDEX ix_a ON t(a)").unwrap(), "t");
        assert_eq!(
            db.check_create_index("SELECT a FROM t"),
            Err(CheckError::StatementRejected)
        );

        db.close().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn snapshot_copy_apply_index_plan_and_counters_work() {
        let _guard = test_lock();
        let src = temp_db_path("src");
        let dst = temp_db_path("dst");
        create_test_database(
            &src,
            "CREATE TABLE t(a INTEGER, b TEXT);\
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 200)\
             INSERT INTO t SELECT x, 'v' || (x % 20) FROM c;",
        )
        .unwrap();

        let src_bytes_before = std::fs::read(&src).unwrap();
        let db = Db::open_read_only(&src).unwrap();
        db.copy_snapshot_to(&dst).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), src_bytes_before);

        let cancel = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel);
        assert!(matches!(
            apply_create_index(&dst, "SELECT 1", &mut control),
            Err(ApplyError::Check(CheckError::StatementRejected))
        ));
        apply_create_index(&dst, "CREATE INDEX idx_b ON t(b)", &mut control).unwrap();

        let mut variant = Db::open_read_only(&dst).unwrap();
        let binds = [BindArg {
            number: 1,
            value: BindValue::Text("v1".to_string()),
        }];
        let plan = variant
            .explain_plan("SELECT a FROM t WHERE b = ?1", &binds, Some(&mut control))
            .unwrap();
        assert!(!plan.rows.is_empty());
        assert_eq!(plan.rows[0].label.kind, PlanKind::Search);

        let mut stmt = variant
            .prepare_select("SELECT a FROM t WHERE b = ?1")
            .unwrap();
        bind_all(&mut stmt, &binds).unwrap();
        let mut budget = Budget::default();
        let mut collector = RowCollector::new();
        let count = variant
            .step_all(&mut stmt, &mut control, Some((&mut collector, &mut budget)))
            .unwrap();
        assert_eq!(count, 10);
        assert_eq!(collector.row_count(), 10);
        let counters = stmt.counters();
        assert_eq!(counters.rows_read, 11);
        assert_eq!(counters.fullscan_steps, 0);
        assert_eq!(counters.rows_written, 0);

        drop(stmt);
        variant.close().unwrap();
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
    }

    #[test]
    fn bind_validation_clues_timeout_and_cancel_work() {
        let _guard = test_lock();
        let path = temp_db_path("clues");
        create_test_database(
            &path,
            "CREATE TABLE t(a INTEGER); INSERT INTO t VALUES (1), (2);",
        )
        .unwrap();
        let mut db = Db::open_read_only(&path).unwrap();

        let mut stmt = db
            .prepare_select("SELECT a FROM t WHERE a = ?1 OR a = ?2")
            .unwrap();
        assert_eq!(
            bind_all(
                &mut stmt,
                &[BindArg {
                    number: 1,
                    value: BindValue::Int(1),
                }]
            ),
            Err(BindError::MissingBindNumber)
        );
        assert_eq!(
            bind_all(
                &mut stmt,
                &[
                    BindArg {
                        number: 1,
                        value: BindValue::Int(1),
                    },
                    BindArg {
                        number: 1,
                        value: BindValue::Int(2),
                    },
                ]
            ),
            Err(BindError::DuplicateBindNumber)
        );
        assert_eq!(
            bind_all(
                &mut stmt,
                &[
                    BindArg {
                        number: 0,
                        value: BindValue::Int(1),
                    },
                    BindArg {
                        number: 2,
                        value: BindValue::Int(2),
                    },
                ]
            ),
            Err(BindError::BindNumberOutOfRange)
        );
        drop(stmt);

        db.check_select("SELECT random() FROM t").unwrap();
        assert_eq!(db.clues().nondeterministic_function, Some("random"));
        assert!(db.clues().always_incomparable());

        db.check_select("SELECT name FROM sqlite_master").unwrap();
        assert_eq!(db.clues().schema_table, Some("sqlite_master"));

        db.check_select("SELECT group_concat(a) FROM t").unwrap();
        assert_eq!(db.clues().order_dependent_function, Some("group_concat"));

        db.check_select("SELECT datetime('now')").unwrap();
        assert_eq!(db.clues().time_function, Some("datetime"));

        db.check_select("WITH c AS (SELECT a FROM t) SELECT a FROM c")
            .unwrap();
        assert!(db.clues().view_or_cte);

        let cancel = AtomicBool::new(true);
        let mut cancel_ctrl = StepControl::new(0, &cancel);
        let mut rec = db
            .prepare_select("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000) SELECT count(*) FROM c")
            .unwrap();
        assert_eq!(
            db.step_all(&mut rec, &mut cancel_ctrl, None),
            Err(StepError::Interrupted)
        );

        let no_cancel = AtomicBool::new(false);
        let mut timeout_ctrl = StepControl::new(1, &no_cancel);
        let mut rec2 = db
            .prepare_select("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000) SELECT count(*) FROM c")
            .unwrap();
        assert_eq!(
            db.step_all(&mut rec2, &mut timeout_ctrl, None),
            Err(StepError::Timeout)
        );

        drop(rec);
        drop(rec2);
        db.close().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn warnings_partial_index_plan_classify_and_locked_source_work() {
        let _guard = test_lock();
        let path = temp_db_path("warn");
        create_test_database(
            &path,
            "CREATE TABLE t(a INTEGER, status TEXT);\
             INSERT INTO t VALUES (1, 'open'), (2, 'closed');\
             CREATE INDEX idx_open ON t(a) WHERE status = 'open';",
        )
        .unwrap();

        let mut db = Db::open_read_only(&path).unwrap();
        let cancel = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel);
        let warnings = db.table_warnings("t", &mut control).unwrap();
        assert!(warnings.no_analyze_stats);
        assert!(warnings.data_too_small);
        assert_eq!(warnings.rows, 2);

        let binds = [BindArg {
            number: 1,
            value: BindValue::Text("open".to_string()),
        }];
        let plan = db
            .explain_plan(
                "SELECT a FROM t WHERE status = ?1 AND a = 1",
                &binds,
                Some(&mut control),
            )
            .unwrap();
        assert_eq!(
            db.find_bind_dependent_partial_index(
                &plan,
                "SELECT a FROM t WHERE status = ?1 AND a = 1",
                &binds,
                &mut control,
            )
            .as_deref(),
            Some("idx_open")
        );
        db.close().unwrap();

        let cov = classify_detail("SEARCH t USING COVERING INDEX idx_a (a=?)");
        assert_eq!(cov.kind, PlanKind::Search);
        assert!(cov.covering);
        assert!(!cov.automatic);

        let auto = classify_detail("SEARCH t USING AUTOMATIC PARTIAL COVERING INDEX (a=?)");
        assert!(auto.automatic);
        assert!(auto.covering);

        let locked_dst = temp_db_path("locked-dst");
        let writer =
            open_test_writer(&path, "BEGIN EXCLUSIVE; INSERT INTO t VALUES (3, 'x');").unwrap();
        let reader = Db::open_read_only(&path).unwrap();
        let err = reader.copy_snapshot_to(&locked_dst).unwrap_err();
        assert!(matches!(err, SnapshotError::SourceBusy(_)));
        drop(reader);
        drop(writer);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&locked_dst);
    }
}
