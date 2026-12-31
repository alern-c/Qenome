use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;

pub const PINNED_VERSION: &str = "3.54.1";
pub const PINNED_VERSION_NUMBER: c_int = 3_054_001;
pub const PINNED_SOURCE_ID: &str =
    "2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76";

#[repr(C)]
pub struct sqlite3 {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sqlite3_stmt {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sqlite3_backup {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sqlite3expert {
    _private: [u8; 0],
}

pub type AuthorizerCallback = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
) -> c_int;

pub type ExecCallback =
    unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;

pub type ProgressCallback = unsafe extern "C" fn(*mut c_void) -> c_int;

pub type AutoExtensionFn =
    unsafe extern "C" fn(*mut sqlite3, *mut *mut c_char, *const c_void) -> c_int;

pub const SQLITE_OK: c_int = 0;
pub const SQLITE_ERROR: c_int = 1;
pub const SQLITE_BUSY: c_int = 5;
pub const SQLITE_NOMEM: c_int = 7;
pub const SQLITE_READONLY: c_int = 8;
pub const SQLITE_INTERRUPT: c_int = 9;
pub const SQLITE_TOOBIG: c_int = 18;
pub const SQLITE_CONSTRAINT: c_int = 19;
pub const SQLITE_AUTH: c_int = 23;
pub const SQLITE_ROW: c_int = 100;
pub const SQLITE_DONE: c_int = 101;

pub const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
pub const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
pub const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
pub const SQLITE_OPEN_NOFOLLOW: c_int = 0x0100_0000;

pub const SQLITE_DENY: c_int = 1;

pub const SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE: c_int = 1006;
pub const SQLITE_DBCONFIG_DQS_DML: c_int = 1013;
pub const SQLITE_DBCONFIG_DQS_DDL: c_int = 1014;

pub const SQLITE_LIMIT_LENGTH: c_int = 0;
pub const SQLITE_LIMIT_ATTACHED: c_int = 7;
pub const SQLITE_LIMIT_VARIABLE_NUMBER: c_int = 9;

pub const MAX_PARAMETER_NUMBER: u32 = 32766;

pub const SQLITE_CREATE_INDEX: c_int = 1;
pub const SQLITE_CREATE_TABLE: c_int = 2;
pub const SQLITE_DELETE: c_int = 9;
pub const SQLITE_DROP_INDEX: c_int = 10;
pub const SQLITE_INSERT: c_int = 18;
pub const SQLITE_PRAGMA: c_int = 19;
pub const SQLITE_READ: c_int = 20;
pub const SQLITE_SELECT: c_int = 21;
pub const SQLITE_TRANSACTION: c_int = 22;
pub const SQLITE_UPDATE: c_int = 23;
pub const SQLITE_ATTACH: c_int = 24;
pub const SQLITE_DETACH: c_int = 25;
pub const SQLITE_ALTER_TABLE: c_int = 26;
pub const SQLITE_REINDEX: c_int = 27;
pub const SQLITE_FUNCTION: c_int = 31;
pub const SQLITE_RECURSIVE: c_int = 33;

pub const SQLITE_INTEGER: c_int = 1;
pub const SQLITE_FLOAT: c_int = 2;
pub const SQLITE_TEXT: c_int = 3;
pub const SQLITE_BLOB: c_int = 4;
pub const SQLITE_NULL: c_int = 5;

pub const SQLITE_STATIC: *const c_void = ptr::null();
pub const SQLITE_TRANSIENT: *const c_void = (-1isize) as *const c_void;

pub const EXPERT_CONFIG_SAMPLE: c_int = 1;
pub const EXPERT_REPORT_CANDIDATES: c_int = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum StmtStatusOp {
    FullscanStep = 1,
    Sort = 2,
    Autoindex = 3,
    VmStep = 4,
    RowsRead = 1025,
    RowsWritten = 1026,
}

mod raw {
    use std::ffi::c_int;

    use super::sqlite3_stmt;

    unsafe extern "C" {
        pub fn sqlite3_stmt_status(stmt: *mut sqlite3_stmt, op: c_int, reset_flg: c_int) -> c_int;
    }
}

unsafe extern "C" {
    pub fn sqlite3_libversion() -> *const c_char;
    pub fn sqlite3_libversion_number() -> c_int;
    pub fn sqlite3_sourceid() -> *const c_char;

    pub fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    pub fn sqlite3_close(db: *mut sqlite3) -> c_int;
    pub fn sqlite3_errmsg(db: *mut sqlite3) -> *const c_char;
    pub fn sqlite3_errcode(db: *mut sqlite3) -> c_int;
    pub fn sqlite3_db_handle(stmt: *mut sqlite3_stmt) -> *mut sqlite3;
    pub fn sqlite3_db_readonly(db: *mut sqlite3, z_db_name: *const c_char) -> c_int;
    pub fn sqlite3_db_config(db: *mut sqlite3, op: c_int, ...) -> c_int;
    pub fn sqlite3_exec(
        db: *mut sqlite3,
        sql: *const c_char,
        callback: Option<ExecCallback>,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    pub fn sqlite3_prepare_v2(
        db: *mut sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut sqlite3_stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    pub fn sqlite3_set_authorizer(
        db: *mut sqlite3,
        x_auth: Option<AuthorizerCallback>,
        p_user_data: *mut c_void,
    ) -> c_int;
    pub fn sqlite3_progress_handler(
        db: *mut sqlite3,
        n_opcodes: c_int,
        callback: Option<ProgressCallback>,
        arg: *mut c_void,
    );
    pub fn sqlite3_stmt_readonly(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_stmt_isexplain(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_stmt_explain(stmt: *mut sqlite3_stmt, e_mode: c_int) -> c_int;
    pub fn sqlite3_step(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_finalize(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_reset(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_column_int64(stmt: *mut sqlite3_stmt, column: c_int) -> i64;
    pub fn sqlite3_column_double(stmt: *mut sqlite3_stmt, column: c_int) -> f64;
    pub fn sqlite3_column_text(stmt: *mut sqlite3_stmt, column: c_int) -> *const u8;
    pub fn sqlite3_column_count(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_column_type(stmt: *mut sqlite3_stmt, column: c_int) -> c_int;
    pub fn sqlite3_column_bytes(stmt: *mut sqlite3_stmt, column: c_int) -> c_int;
    pub fn sqlite3_column_blob(stmt: *mut sqlite3_stmt, column: c_int) -> *const c_void;
    pub fn sqlite3_changes64(db: *mut sqlite3) -> i64;
    pub fn sqlite3_total_changes64(db: *mut sqlite3) -> i64;
    pub fn sqlite3_get_autocommit(db: *mut sqlite3) -> c_int;
    pub fn sqlite3_backup_init(
        p_dest: *mut sqlite3,
        z_dest_name: *const c_char,
        p_source: *mut sqlite3,
        z_source_name: *const c_char,
    ) -> *mut sqlite3_backup;
    pub fn sqlite3_backup_step(p: *mut sqlite3_backup, n_page: c_int) -> c_int;
    pub fn sqlite3_backup_finish(p: *mut sqlite3_backup) -> c_int;
    pub fn sqlite3_bind_parameter_count(stmt: *mut sqlite3_stmt) -> c_int;
    pub fn sqlite3_bind_int64(stmt: *mut sqlite3_stmt, index: c_int, value: i64) -> c_int;
    pub fn sqlite3_bind_double(stmt: *mut sqlite3_stmt, index: c_int, value: f64) -> c_int;
    pub fn sqlite3_bind_null(stmt: *mut sqlite3_stmt, index: c_int) -> c_int;
    pub fn sqlite3_bind_text(
        stmt: *mut sqlite3_stmt,
        index: c_int,
        text: *const c_char,
        bytes: c_int,
        destructor: *const c_void,
    ) -> c_int;
    pub fn sqlite3_limit(db: *mut sqlite3, id: c_int, new_value: c_int) -> c_int;
    pub fn sqlite3_expert_new(db: *mut sqlite3, pz_err: *mut *mut c_char) -> *mut sqlite3expert;
    pub fn sqlite3_expert_config(p: *mut sqlite3expert, op: c_int, ...) -> c_int;
    pub fn sqlite3_expert_sql(
        p: *mut sqlite3expert,
        z_sql: *const c_char,
        pz_err: *mut *mut c_char,
    ) -> c_int;
    pub fn sqlite3_expert_analyze(p: *mut sqlite3expert, pz_err: *mut *mut c_char) -> c_int;
    pub fn sqlite3_expert_report(
        p: *mut sqlite3expert,
        i_stmt: c_int,
        e_report: c_int,
    ) -> *const c_char;
    pub fn sqlite3_expert_destroy(p: *mut sqlite3expert);
    pub fn sqlite3_free(pointer: *mut c_void);
    pub fn sqlite3_complete(sql: *const c_char) -> c_int;
    pub fn sqlite3_auto_extension(entry: AutoExtensionFn) -> c_int;
    pub fn sqlite3_cancel_auto_extension(entry: AutoExtensionFn) -> c_int;
}

#[allow(clippy::missing_safety_doc)]
pub unsafe fn stmt_status(stmt: *mut sqlite3_stmt, op: StmtStatusOp, reset: bool) -> c_int {
    unsafe { raw::sqlite3_stmt_status(stmt, op as c_int, c_int::from(reset)) }
}

pub fn libversion() -> &'static str {
    unsafe { CStr::from_ptr(sqlite3_libversion()) }
        .to_str()
        .expect("sqlite3_libversion must be valid UTF-8")
}

pub fn libversion_number() -> c_int {
    unsafe { sqlite3_libversion_number() }
}

pub fn sourceid() -> &'static str {
    unsafe { CStr::from_ptr(sqlite3_sourceid()) }
        .to_str()
        .expect("sqlite3_sourceid must be valid UTF-8")
}

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::ptr;

    use super::{
        PINNED_SOURCE_ID, PINNED_VERSION, PINNED_VERSION_NUMBER, SQLITE_DONE, SQLITE_OK,
        SQLITE_OPEN_CREATE, SQLITE_OPEN_READWRITE, SQLITE_ROW, SQLITE_STATIC, SQLITE_TRANSIENT,
        StmtStatusOp, libversion, libversion_number, sourceid, sqlite3, sqlite3_close,
        sqlite3_exec, sqlite3_expert_destroy, sqlite3_expert_new, sqlite3_finalize,
        sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_step, sqlite3_stmt, stmt_status, test_lock,
    };

    #[test]
    fn vendored_sqlite_version_matches_pinned_version() {
        let _guard = test_lock();
        assert_eq!(libversion(), PINNED_VERSION);
        assert_eq!(libversion_number(), PINNED_VERSION_NUMBER);
        assert_eq!(sourceid(), PINNED_SOURCE_ID);
    }

    #[test]
    fn stmt_status_reports_vendored_rows_read_and_rows_written() {
        let _guard = test_lock();
        let mut db: *mut sqlite3 = ptr::null_mut();
        let path = CString::new(":memory:").unwrap();
        let rc = unsafe {
            sqlite3_open_v2(
                path.as_ptr(),
                &mut db,
                SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                ptr::null(),
            )
        };
        assert_eq!(rc, SQLITE_OK);
        assert!(!db.is_null());

        let create_sql =
            CString::new("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT);").unwrap();
        let exec_rc = unsafe {
            sqlite3_exec(
                db,
                create_sql.as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        assert_eq!(exec_rc, SQLITE_OK);

        let empty_select = CString::new("SELECT id FROM items;").unwrap();
        let mut empty_stmt: *mut sqlite3_stmt = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_prepare_v2(
                    db,
                    empty_select.as_ptr(),
                    -1,
                    &mut empty_stmt,
                    ptr::null_mut(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(unsafe { sqlite3_step(empty_stmt) }, SQLITE_DONE);
        assert_eq!(
            unsafe { stmt_status(empty_stmt, StmtStatusOp::RowsRead, false) },
            1
        );
        assert_eq!(
            unsafe { stmt_status(empty_stmt, StmtStatusOp::FullscanStep, false) },
            0
        );
        assert_eq!(
            unsafe { stmt_status(empty_stmt, StmtStatusOp::RowsWritten, false) },
            0
        );
        assert_eq!(unsafe { sqlite3_finalize(empty_stmt) }, SQLITE_OK);

        let insert_sql =
            CString::new("INSERT INTO items (name) VALUES ('a'), ('b'), ('c'), ('d'), ('e');")
                .unwrap();
        let mut insert_stmt: *mut sqlite3_stmt = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_prepare_v2(
                    db,
                    insert_sql.as_ptr(),
                    -1,
                    &mut insert_stmt,
                    ptr::null_mut(),
                )
            },
            SQLITE_OK
        );
        assert_eq!(unsafe { sqlite3_step(insert_stmt) }, SQLITE_DONE);
        assert_eq!(
            unsafe { stmt_status(insert_stmt, StmtStatusOp::RowsWritten, false) },
            5
        );
        assert_eq!(unsafe { sqlite3_finalize(insert_stmt) }, SQLITE_OK);

        let select_sql = CString::new("SELECT id, name FROM items;").unwrap();
        let mut select_stmt: *mut sqlite3_stmt = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_prepare_v2(
                    db,
                    select_sql.as_ptr(),
                    -1,
                    &mut select_stmt,
                    ptr::null_mut(),
                )
            },
            SQLITE_OK
        );
        let mut count = 0;
        loop {
            let step_rc = unsafe { sqlite3_step(select_stmt) };
            if step_rc == SQLITE_ROW {
                count += 1;
            } else {
                assert_eq!(step_rc, SQLITE_DONE);
                break;
            }
        }
        assert_eq!(count, 5);
        assert_eq!(
            unsafe { stmt_status(select_stmt, StmtStatusOp::RowsRead, false) },
            5
        );
        assert_eq!(
            unsafe { stmt_status(select_stmt, StmtStatusOp::FullscanStep, false) },
            4
        );
        assert_eq!(
            unsafe { stmt_status(select_stmt, StmtStatusOp::RowsWritten, false) },
            0
        );
        assert_eq!(unsafe { sqlite3_finalize(select_stmt) }, SQLITE_OK);
        assert_eq!(unsafe { sqlite3_close(db) }, SQLITE_OK);
    }

    #[test]
    fn sqlite3_expert_links_and_round_trips() {
        let _guard = test_lock();
        let mut db: *mut sqlite3 = ptr::null_mut();
        let path = CString::new(":memory:").unwrap();
        assert_eq!(
            unsafe {
                sqlite3_open_v2(
                    path.as_ptr(),
                    &mut db,
                    SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                    ptr::null(),
                )
            },
            SQLITE_OK
        );
        let mut err_msg = ptr::null_mut();
        let expert = unsafe { sqlite3_expert_new(db, &mut err_msg) };
        assert!(!expert.is_null());
        unsafe { sqlite3_expert_destroy(expert) };
        assert_eq!(unsafe { sqlite3_close(db) }, SQLITE_OK);
    }

    #[test]
    fn destructor_sentinels_match_sqlite_values() {
        assert!(SQLITE_STATIC.is_null());
        assert_eq!(SQLITE_TRANSIENT as isize, -1);
    }
}
