use std::cmp::Ordering;
use std::ffi::{CString, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use crate::sqlite::{
    SQLITE_DONE, SQLITE_LIMIT_LENGTH, SQLITE_OK, SQLITE_OPEN_READONLY, SQLITE_ROW, sqlite3,
    sqlite3_close, sqlite3_column_bytes, sqlite3_column_text, sqlite3_finalize, sqlite3_limit,
    sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_progress_handler, sqlite3_step, sqlite3_stmt,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub binding: String,
    pub names: Vec<String>,
}

pub const MAX_APPLIED_NAMES: usize = 10_000;
pub const MAX_DIRECTORY_ENTRIES: usize = 10_000;
pub const MAX_NAME_BYTES: usize = 4096;

const PROGRESS_OPCODES: c_int = 1000;
const PROGRESS_BUDGET: c_int = 1000;

pub fn find(
    config_path: &Path,
    migrations_dir: &str,
    migrations_table: &str,
    local_path: &Path,
    binding: &str,
) -> Option<Pending> {
    detect(
        config_path,
        migrations_dir,
        migrations_table,
        local_path,
        binding,
    )
    .ok()
    .flatten()
}

fn detect(
    config_path: &Path,
    migrations_dir: &str,
    migrations_table: &str,
    local_path: &Path,
    binding: &str,
) -> Result<Option<Pending>, ()> {
    let dir_path = Path::new(migrations_dir);
    let directory: PathBuf = if dir_path.is_absolute() {
        dir_path.to_path_buf()
    } else {
        config_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(dir_path)
    };
    let files = migration_files(&directory)?;
    if files.is_empty() {
        return Ok(None);
    }
    let applied = applied_names(migrations_table, local_path)?;
    let pending: Vec<String> = files
        .into_iter()
        .filter(|name| !applied.iter().any(|candidate| candidate == name))
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    Ok(Some(Pending {
        binding: binding.to_string(),
        names: pending,
    }))
}

fn migration_files(path: &Path) -> Result<Vec<String>, ()> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => return Ok(Vec::new()),
    };
    let mut names = Vec::new();
    let mut scanned = 0usize;
    for entry in entries {
        let entry = entry.map_err(|_| ())?;
        scanned += 1;
        if scanned > MAX_DIRECTORY_ENTRIES {
            return Err(());
        }
        let file_type = entry.file_type().map_err(|_| ())?;
        if !file_type.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.is_empty() || name.starts_with('.') || !name.ends_with(".sql") {
            continue;
        }
        if name.len() > MAX_NAME_BYTES {
            return Err(());
        }
        names.push(name);
    }
    names.sort_by(|left, right| file_order(left, right));
    Ok(names)
}

fn applied_names(table: &str, local_path: &Path) -> Result<Vec<String>, ()> {
    let path_str = local_path.to_str().ok_or(())?;
    let c_path = CString::new(path_str).map_err(|_| ())?;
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
        return Err(());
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
        return Err(());
    }
    unsafe {
        let _ = sqlite3_limit(conn.0, SQLITE_LIMIT_LENGTH, MAX_NAME_BYTES as c_int);
    }
    let query = table_query(table)?;
    let mut stmt_handle: *mut sqlite3_stmt = ptr::null_mut();
    let prep_rc = unsafe {
        sqlite3_prepare_v2(
            conn.0,
            query.as_ptr(),
            -1,
            &mut stmt_handle,
            ptr::null_mut(),
        )
    };
    if prep_rc != SQLITE_OK || stmt_handle.is_null() {
        return Err(());
    }
    struct StmtGuard(*mut sqlite3_stmt);
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_finalize(self.0);
            }
        }
    }
    let stmt = StmtGuard(stmt_handle);

    let mut budget = Box::new(PROGRESS_BUDGET);
    unsafe {
        sqlite3_progress_handler(
            conn.0,
            PROGRESS_OPCODES,
            Some(budget_handler),
            (&mut *budget as *mut c_int).cast::<c_void>(),
        );
    }
    struct ProgressGuard(*mut sqlite3);
    impl Drop for ProgressGuard {
        fn drop(&mut self) {
            unsafe {
                sqlite3_progress_handler(self.0, 0, None, ptr::null_mut());
            }
        }
    }
    let _progress = ProgressGuard(conn.0);

    let mut names = Vec::new();
    let mut rows = 0usize;
    loop {
        match unsafe { sqlite3_step(stmt.0) } {
            SQLITE_ROW => {
                rows += 1;
                if rows > MAX_APPLIED_NAMES {
                    return Err(());
                }
                let text = unsafe { sqlite3_column_text(stmt.0, 0) };
                if text.is_null() {
                    continue;
                }
                let length = unsafe { sqlite3_column_bytes(stmt.0, 0) };
                if length < 0 {
                    return Err(());
                }
                let length = length as usize;
                if length > MAX_NAME_BYTES {
                    return Err(());
                }
                let raw = unsafe { slice::from_raw_parts(text, length) };
                let name = std::str::from_utf8(raw).map_err(|_| ())?;
                names.push(name.to_string());
            }
            SQLITE_DONE => break,
            _ => return Err(()),
        }
    }
    Ok(names)
}

unsafe extern "C" fn budget_handler(user_data: *mut c_void) -> c_int {
    if user_data.is_null() {
        return 1;
    }
    let budget = unsafe { &mut *(user_data.cast::<c_int>()) };
    *budget -= 1;
    i32::from(*budget <= 0)
}

fn table_query(table: &str) -> Result<CString, ()> {
    let mut sql = String::with_capacity(table.len() + 24);
    sql.push_str("SELECT name FROM \"");
    for ch in table.chars() {
        sql.push(ch);
        if ch == '"' {
            sql.push('"');
        }
    }
    sql.push('"');
    CString::new(sql).map_err(|_| ())
}

fn file_order(left: &str, right: &str) -> Ordering {
    let left_num = leading_number(left);
    let right_num = leading_number(right);
    match (left_num, right_num) {
        (Some(a), Some(b)) if a != b => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => left.cmp(right),
    }
}

fn leading_number(name: &str) -> Option<i64> {
    let bytes = name.as_bytes();
    let mut start = 0;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut end = start;
    if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
        end += 1;
    }
    let digits = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits {
        return None;
    }
    name[start..end].parse::<i64>().ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::find;
    use crate::sqlite::{
        SQLITE_OK, SQLITE_OPEN_CREATE, SQLITE_OPEN_READWRITE, sqlite3, sqlite3_close, sqlite3_exec,
        sqlite3_open_v2, test_lock,
    };

    const RECORD_SCHEMA: &str = "CREATE TABLE d1_migrations(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL);";
    const APPLIED_SCHEMA: &str = "CREATE TABLE d1_migrations(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL); INSERT INTO d1_migrations(name) VALUES ('0001_a.sql'), ('0004_d.sql');";

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(schema: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("qenome-d1-mig-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let root = fs::canonicalize(&dir).unwrap();
            if !schema.is_empty() {
                write_database(&root.join("local.sqlite"), schema);
            }
            Self { root }
        }

        fn config_path(&self) -> PathBuf {
            self.root.join("wrangler.toml")
        }

        fn local_path(&self) -> PathBuf {
            self.root.join("local.sqlite")
        }

        fn add_migration(&self, name: &str) {
            let dir = self.root.join("migrations");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), "SELECT 1;").unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_database(path: &Path, sql: &str) {
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let c_sql = CString::new(sql).unwrap();
        let mut handle: *mut sqlite3 = ptr::null_mut();
        assert_eq!(
            unsafe {
                sqlite3_open_v2(
                    c_path.as_ptr(),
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

    #[test]
    fn unapplied_files_are_pending_in_wrangler_order() {
        let _guard = test_lock();
        let fixture = Fixture::new(APPLIED_SCHEMA);
        fixture.add_migration("0010_j.sql");
        fixture.add_migration("0004_d.sql");
        fixture.add_migration("0002_b.sql");
        fixture.add_migration("0010_j.txt");
        fixture.add_migration("init.sql");
        fixture.add_migration(".hidden.sql");

        let pending = find(
            &fixture.config_path(),
            "migrations",
            "d1_migrations",
            &fixture.local_path(),
            "DB",
        )
        .unwrap();
        assert_eq!(pending.binding, "DB");
        assert_eq!(pending.names, vec!["0002_b.sql", "0010_j.sql", "init.sql"]);
    }

    #[test]
    fn missing_or_empty_migrations_or_table_or_db_is_not_error() {
        let _guard = test_lock();
        let empty = Fixture::new(RECORD_SCHEMA);
        fs::create_dir_all(empty.root.join("migrations")).unwrap();
        assert!(
            find(
                &empty.config_path(),
                "migrations",
                "d1_migrations",
                &empty.local_path(),
                "DB"
            )
            .is_none()
        );

        let missing_dir = Fixture::new(RECORD_SCHEMA);
        assert!(
            find(
                &missing_dir.config_path(),
                "migrations",
                "d1_migrations",
                &missing_dir.local_path(),
                "DB"
            )
            .is_none()
        );

        let no_table = Fixture::new("CREATE TABLE t(a INTEGER);");
        no_table.add_migration("0001_a.sql");
        assert!(
            find(
                &no_table.config_path(),
                "migrations",
                "d1_migrations",
                &no_table.local_path(),
                "DB"
            )
            .is_none()
        );

        let no_db = Fixture::new("");
        no_db.add_migration("0001_a.sql");
        assert!(
            find(
                &no_db.config_path(),
                "migrations",
                "d1_migrations",
                &no_db.local_path(),
                "DB"
            )
            .is_none()
        );
    }

    #[test]
    fn custom_record_table_is_escaped_and_source_db_unchanged() {
        let _guard = test_lock();
        let fixture = Fixture::new(
            "CREATE TABLE \"weird\"\"table\"(name TEXT); INSERT INTO \"weird\"\"table\"(name) VALUES ('0001_a.sql');",
        );
        fixture.add_migration("0001_a.sql");
        fixture.add_migration("0002_b.sql");
        let before = fs::read(fixture.local_path()).unwrap();
        let pending = find(
            &fixture.config_path(),
            "migrations",
            "weird\"table",
            &fixture.local_path(),
            "DB",
        )
        .unwrap();
        assert_eq!(pending.names, vec!["0002_b.sql"]);
        let after = fs::read(fixture.local_path()).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn bounded_table_and_oversized_names_are_ignored() {
        let _guard = test_lock();
        let too_many = Fixture::new(&format!(
            "{RECORD_SCHEMA} INSERT INTO d1_migrations(name) WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value + 1 FROM n WHERE value < 10001) SELECT 'm' || value FROM n;"
        ));
        too_many.add_migration("0001_a.sql");
        assert!(
            find(
                &too_many.config_path(),
                "migrations",
                "d1_migrations",
                &too_many.local_path(),
                "DB"
            )
            .is_none()
        );

        let too_long = Fixture::new(&format!(
            "{RECORD_SCHEMA} INSERT INTO d1_migrations(name) SELECT printf('%.*c', 5000, 'x');"
        ));
        too_long.add_migration("0001_a.sql");
        assert!(
            find(
                &too_long.config_path(),
                "migrations",
                "d1_migrations",
                &too_long.local_path(),
                "DB"
            )
            .is_none()
        );
    }

    #[test]
    fn order_follows_wrangler_signed_leading_number() {
        let _guard = test_lock();
        let fixture = Fixture::new(RECORD_SCHEMA);
        fixture.add_migration("2_b.sql");
        fixture.add_migration("+2_next.sql");
        fixture.add_migration("0001_a.sql");
        fixture.add_migration("-1_first.sql");
        fixture.add_migration("init.sql");
        let pending = find(
            &fixture.config_path(),
            "migrations",
            "d1_migrations",
            &fixture.local_path(),
            "DB",
        )
        .unwrap();
        assert_eq!(
            pending.names,
            vec![
                "-1_first.sql",
                "0001_a.sql",
                "+2_next.sql",
                "2_b.sql",
                "init.sql"
            ]
        );
    }

    #[test]
    fn relative_migrations_dir_is_resolved_beside_config() {
        let _guard = test_lock();
        let fixture = Fixture::new(RECORD_SCHEMA);
        let dir = fixture.root.join("project/db/migrations");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("0002_b.sql"), "SELECT 1;").unwrap();
        let config_path = fixture.root.join("project/wrangler.toml");
        let pending = find(
            &config_path,
            "db/migrations",
            "d1_migrations",
            &fixture.local_path(),
            "DB",
        )
        .unwrap();
        assert_eq!(pending.names, vec!["0002_b.sql"]);
    }
}
