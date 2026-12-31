use std::ffi::{CStr, CString, c_char, c_int};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value as JsonValue};

use crate::sqlite::{
    SQLITE_DONE, SQLITE_NULL, SQLITE_OK, SQLITE_OPEN_NOFOLLOW, SQLITE_OPEN_READWRITE, SQLITE_ROW,
    SQLITE_TRANSIENT, sqlite3, sqlite3_bind_double, sqlite3_bind_int64, sqlite3_bind_null,
    sqlite3_bind_text, sqlite3_close, sqlite3_column_bytes, sqlite3_column_int64,
    sqlite3_column_text, sqlite3_column_type, sqlite3_errmsg, sqlite3_exec, sqlite3_finalize,
    sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_reset, sqlite3_step, sqlite3_stmt,
};

pub const MAX_SPEC_BYTES: usize = 1024 * 1024;
pub const MAX_TABLES: usize = 100;
pub const MAX_COLUMNS: usize = 2000;
pub const MAX_ROWS_PER_TABLE: u64 = 10_000_000;
pub const MAX_TOTAL_ROWS: u64 = 20_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Integer(i64),
    Real(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ratio {
    pub value: Value,
    pub otherwise: Value,
    pub ratio: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sequence {
    pub from: i64,
    pub step: i64,
}

impl Default for Sequence {
    fn default() -> Self {
        Self { from: 1, step: 1 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Distribution {
    Fixed(Value),
    Uniform(Vec<Value>),
    Ratio(Ratio),
    Sequence(Sequence),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub distribution: Distribution,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub name: String,
    pub rows: u64,
    pub columns: Vec<Column>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub path: String,
    pub seed: u64,
    pub tables: Vec<Table>,
}

impl Spec {
    pub fn total_rows(&self) -> u64 {
        self.tables.iter().map(|table| table.rows).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedLoadError {
    Unreadable(String),
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedApplyError {
    Invalid(String),
    ApplyFailed(String),
    Interrupted,
}

struct ColumnInfo {
    name: String,
    default: Option<String>,
}

const ROOT_KEYS: &[&str] = &["seed", "tables"];
const TABLE_KEYS: &[&str] = &["rows", "columns"];
const FIXED_KEYS: &[&str] = &["kind", "value"];
const UNIFORM_KEYS: &[&str] = &["kind", "values"];
const RATIO_KEYS: &[&str] = &["kind", "value", "ratio", "otherwise"];
const SEQUENCE_KEYS: &[&str] = &["kind", "from", "step"];

pub fn load(path: &Path) -> Result<Spec, SeedLoadError> {
    let display = path.to_string_lossy().into_owned();
    let text = read_spec_file(path, &display)?;
    parse_spec(&display, &text)
}

pub fn parse_spec(display: &str, text: &str) -> Result<Spec, SeedLoadError> {
    let root_value: JsonValue =
        serde_json::from_str(text).map_err(|_| invalid_load(display, "it is not valid JSON"))?;
    let Some(root) = root_value.as_object() else {
        return Err(invalid_load(display, "it must be a JSON object"));
    };
    if let Some(key) = unknown_key(root, ROOT_KEYS) {
        return Err(invalid_load(
            display,
            &format!("it has an unknown key '{key}'"),
        ));
    }

    let mut seed = 0u64;
    if let Some(seed_value) = root.get("seed") {
        let Some(number) = seed_value.as_u64() else {
            return Err(invalid_load(display, "seed must be a non-negative integer"));
        };
        seed = number;
    }

    let Some(tables_value) = root.get("tables") else {
        return Err(invalid_load(display, "it must have the key tables"));
    };
    let Some(tables_object) = tables_value.as_object() else {
        return Err(invalid_load(
            display,
            "tables must be an object keyed by table name",
        ));
    };
    if tables_object.is_empty() || tables_object.len() > MAX_TABLES {
        return Err(invalid_load(
            display,
            &format!("tables must hold 1 to {MAX_TABLES} entries"),
        ));
    }

    let mut tables = Vec::with_capacity(tables_object.len());
    let mut total_rows = 0u64;
    for (name, table_value) in tables_object {
        if name.is_empty() {
            return Err(invalid_load(display, "a table name cannot be empty"));
        }
        if name.as_bytes().contains(&0) {
            return Err(invalid_load(
                display,
                "a table name cannot contain a NUL byte",
            ));
        }
        if name.len() >= 7 && name[..7].eq_ignore_ascii_case("sqlite_") {
            return Err(invalid_load(
                display,
                &format!("the table '{name}' is internal to SQLite"),
            ));
        }
        let Some(table_object) = table_value.as_object() else {
            return Err(invalid_load(
                display,
                &format!("table '{name}' must be an object with rows and optional columns"),
            ));
        };
        if let Some(key) = unknown_key(table_object, TABLE_KEYS) {
            return Err(invalid_load(
                display,
                &format!("table '{name}' has an unknown key '{key}'"),
            ));
        }
        let Some(rows_value) = table_object.get("rows") else {
            return Err(invalid_load(
                display,
                &format!("table '{name}' must have rows"),
            ));
        };
        let Some(rows) = rows_value.as_u64() else {
            return Err(invalid_load(
                display,
                &format!("table '{name}' rows must be a non-negative integer"),
            ));
        };
        if rows > MAX_ROWS_PER_TABLE {
            return Err(invalid_load(
                display,
                &format!("table '{name}' rows must be at most {MAX_ROWS_PER_TABLE}"),
            ));
        }
        if rows > MAX_TOTAL_ROWS - total_rows {
            return Err(invalid_load(
                display,
                &format!("the total rows must be at most {MAX_TOTAL_ROWS}"),
            ));
        }
        total_rows += rows;

        let mut columns = Vec::new();
        if let Some(columns_value) = table_object.get("columns") {
            let Some(columns_object) = columns_value.as_object() else {
                return Err(invalid_load(
                    display,
                    &format!("table '{name}' columns must be an object keyed by column name"),
                ));
            };
            if columns_object.len() > MAX_COLUMNS {
                return Err(invalid_load(
                    display,
                    &format!("table '{name}' columns must hold at most {MAX_COLUMNS} entries"),
                ));
            }
            for (column_name, column_value) in columns_object {
                if column_name.is_empty() {
                    return Err(invalid_load(
                        display,
                        &format!("table '{name}' has a column with an empty name"),
                    ));
                }
                if column_name.as_bytes().contains(&0) {
                    return Err(invalid_load(
                        display,
                        &format!("table '{name}' has a column name with a NUL byte"),
                    ));
                }
                columns.push(parse_column(column_value, name, column_name, display)?);
            }
        }
        tables.push(Table {
            name: name.clone(),
            rows,
            columns,
        });
    }

    for (index, table) in tables.iter().enumerate() {
        for other in &tables[index + 1..] {
            if table.name.eq_ignore_ascii_case(&other.name) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "the tables '{}' and '{}' differ only by case; SQLite treats them as the same table",
                        table.name, other.name
                    ),
                ));
            }
        }
        for (col_index, column) in table.columns.iter().enumerate() {
            for other in &table.columns[col_index + 1..] {
                if column.name.eq_ignore_ascii_case(&other.name) {
                    return Err(invalid_load(
                        display,
                        &format!(
                            "table '{}' has columns '{}' and '{}' that differ only by case; SQLite treats them as the same column",
                            table.name, column.name, other.name
                        ),
                    ));
                }
            }
        }
    }

    Ok(Spec {
        path: display.to_string(),
        seed,
        tables,
    })
}

fn parse_column(
    value: &JsonValue,
    table_name: &str,
    column_name: &str,
    display: &str,
) -> Result<Column, SeedLoadError> {
    let Some(object) = value.as_object() else {
        return Err(invalid_load(
            display,
            &format!("table '{table_name}' column '{column_name}' must be an object"),
        ));
    };
    let Some(kind_value) = object.get("kind") else {
        return Err(invalid_load(
            display,
            &format!("table '{table_name}' column '{column_name}' must have kind"),
        ));
    };
    let Some(kind) = kind_value.as_str() else {
        return Err(invalid_load(
            display,
            &format!("table '{table_name}' column '{column_name}' kind must be a string"),
        ));
    };

    match kind {
        "fixed" => {
            if let Some(key) = unknown_key(object, FIXED_KEYS) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' has an unknown key '{key}'"
                    ),
                ));
            }
            let Some(raw) = object.get("value") else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' needs value for kind fixed"
                    ),
                ));
            };
            let Some(fixed) = parse_value(raw) else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' value must be a string, number, boolean, or null"
                    ),
                ));
            };
            Ok(Column {
                name: column_name.to_string(),
                distribution: Distribution::Fixed(fixed),
            })
        }
        "uniform" => {
            if let Some(key) = unknown_key(object, UNIFORM_KEYS) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' has an unknown key '{key}'"
                    ),
                ));
            }
            let Some(raw) = object.get("values") else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' needs values for kind uniform"
                    ),
                ));
            };
            let Some(array) = raw.as_array() else {
                return Err(invalid_load(
                    display,
                    &format!("table '{table_name}' column '{column_name}' values must be an array"),
                ));
            };
            if array.is_empty() {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' values must hold at least one value"
                    ),
                ));
            }
            let mut values = Vec::with_capacity(array.len());
            for (index, item) in array.iter().enumerate() {
                let Some(parsed) = parse_value(item) else {
                    return Err(invalid_load(
                        display,
                        &format!(
                            "table '{table_name}' column '{column_name}' values[{index}] must be a string, number, boolean, or null"
                        ),
                    ));
                };
                values.push(parsed);
            }
            Ok(Column {
                name: column_name.to_string(),
                distribution: Distribution::Uniform(values),
            })
        }
        "ratio" => {
            if let Some(key) = unknown_key(object, RATIO_KEYS) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' has an unknown key '{key}'"
                    ),
                ));
            }
            let Some(raw_value) = object.get("value") else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' needs value for kind ratio"
                    ),
                ));
            };
            let Some(ratio_value) = parse_value(raw_value) else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' value must be a string, number, boolean, or null"
                    ),
                ));
            };
            let Some(raw_ratio) = object.get("ratio") else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' needs ratio for kind ratio"
                    ),
                ));
            };
            let Some(ratio) = raw_ratio.as_f64() else {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' ratio must be a number from 0 to 1"
                    ),
                ));
            };
            if !(0.0..=1.0).contains(&ratio) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' ratio must be a number from 0 to 1"
                    ),
                ));
            }
            let otherwise = match object.get("otherwise") {
                Some(raw_otherwise) => parse_value(raw_otherwise).ok_or_else(|| {
                    invalid_load(
                        display,
                        &format!(
                            "table '{table_name}' column '{column_name}' otherwise must be a string, number, boolean, or null"
                        ),
                    )
                })?,
                None => Value::Null,
            };
            Ok(Column {
                name: column_name.to_string(),
                distribution: Distribution::Ratio(Ratio {
                    value: ratio_value,
                    otherwise,
                    ratio,
                }),
            })
        }
        "sequence" => {
            if let Some(key) = unknown_key(object, SEQUENCE_KEYS) {
                return Err(invalid_load(
                    display,
                    &format!(
                        "table '{table_name}' column '{column_name}' has an unknown key '{key}'"
                    ),
                ));
            }
            let mut sequence = Sequence::default();
            if let Some(raw) = object.get("from") {
                let Some(number) = raw.as_i64() else {
                    return Err(invalid_load(
                        display,
                        &format!(
                            "table '{table_name}' column '{column_name}' from must be an integer"
                        ),
                    ));
                };
                sequence.from = number;
            }
            if let Some(raw) = object.get("step") {
                let Some(number) = raw.as_i64() else {
                    return Err(invalid_load(
                        display,
                        &format!(
                            "table '{table_name}' column '{column_name}' step must be an integer"
                        ),
                    ));
                };
                sequence.step = number;
            }
            Ok(Column {
                name: column_name.to_string(),
                distribution: Distribution::Sequence(sequence),
            })
        }
        _ => Err(invalid_load(
            display,
            &format!(
                "table '{table_name}' column '{column_name}' kind must be fixed, uniform, ratio, or sequence"
            ),
        )),
    }
}

fn parse_value(value: &JsonValue) -> Option<Value> {
    match value {
        JsonValue::Null => Some(Value::Null),
        JsonValue::Bool(flag) => Some(Value::Boolean(*flag)),
        JsonValue::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(Value::Integer(integer))
            } else {
                number.as_f64().map(Value::Real)
            }
        }
        JsonValue::String(text) => Some(Value::Text(text.clone())),
        JsonValue::Array(_) | JsonValue::Object(_) => None,
    }
}

fn unknown_key<'a>(object: &'a Map<String, JsonValue>, allowed: &[&str]) -> Option<&'a str> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Some(key.as_str());
        }
    }
    None
}

fn invalid_load(path: &str, detail: &str) -> SeedLoadError {
    SeedLoadError::Invalid(format!(
        "the seed data spec '{path}' is not valid: {detail}"
    ))
}

fn invalid_apply(path: &str, detail: &str) -> SeedApplyError {
    SeedApplyError::Invalid(format!(
        "the seed data spec '{path}' is not valid: {detail}"
    ))
}

fn read_spec_file(path: &Path, display: &str) -> Result<String, SeedLoadError> {
    let file = fs::File::open(path).map_err(|err| {
        SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': {}",
            io_reason(&err)
        ))
    })?;
    if file.metadata().map(|meta| meta.is_dir()).unwrap_or(false) {
        return Err(SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': is a directory"
        )));
    }
    let mut bytes = Vec::new();
    let mut limited = file.take((MAX_SPEC_BYTES + 1) as u64);
    limited.read_to_end(&mut bytes).map_err(|err| {
        SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': {}",
            io_reason(&err)
        ))
    })?;
    if bytes.len() > MAX_SPEC_BYTES {
        return Err(SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': the file is larger than 1 MiB"
        )));
    }
    if bytes.contains(&0) {
        return Err(SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': the file contains a NUL byte"
        )));
    }
    String::from_utf8(bytes).map_err(|_| {
        SeedLoadError::Unreadable(format!(
            "cannot read the seed data spec '{display}': the file is not valid UTF-8"
        ))
    })
}

fn io_reason(err: &std::io::Error) -> &'static str {
    match err.kind() {
        ErrorKind::NotFound => "no such file",
        ErrorKind::PermissionDenied => "permission denied",
        ErrorKind::IsADirectory => "is a directory",
        _ => "cannot be read",
    }
}

struct Prng {
    state: [u64; 4],
}

impl Prng {
    fn new(seed: u64) -> Self {
        let mut sm = seed;
        let mut next_sm = || {
            sm = sm.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = sm;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^ (z >> 31)
        };
        Self {
            state: [next_sm(), next_sm(), next_sm(), next_sm()],
        }
    }

    fn next_u64(&mut self) -> u64 {
        let result = self.state[0]
            .wrapping_add(self.state[3])
            .rotate_left(23)
            .wrapping_add(self.state[0]);
        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);
        result
    }

    fn next_usize_below(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

pub fn apply(path: &Path, spec: &Spec, cancel: &AtomicBool) -> Result<(), SeedApplyError> {
    let path_str = path.to_string_lossy();
    let c_path = CString::new(path_str.as_ref()).map_err(|_| {
        SeedApplyError::ApplyFailed(format!(
            "the seed data could not open the sandbox copy '{path_str}'"
        ))
    })?;
    let mut handle: *mut sqlite3 = ptr::null_mut();
    let open_rc = unsafe {
        sqlite3_open_v2(
            c_path.as_ptr(),
            &mut handle,
            SQLITE_OPEN_READWRITE | SQLITE_OPEN_NOFOLLOW,
            ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(SeedApplyError::ApplyFailed(format!(
            "the seed data could not open the sandbox copy '{path_str}'"
        )));
    }
    struct ConnGuard {
        handle: *mut sqlite3,
        closed: bool,
        in_tx: bool,
    }
    impl Drop for ConnGuard {
        fn drop(&mut self) {
            if !self.closed {
                if self.in_tx {
                    let rollback = CString::new("ROLLBACK").unwrap();
                    unsafe {
                        let _ = sqlite3_exec(
                            self.handle,
                            rollback.as_ptr(),
                            None,
                            ptr::null_mut(),
                            ptr::null_mut(),
                        );
                    }
                }
                unsafe {
                    let _ = sqlite3_close(self.handle);
                }
            }
        }
    }
    let mut conn = ConnGuard {
        handle,
        closed: false,
        in_tx: false,
    };
    if open_rc != SQLITE_OK {
        return Err(engine_error("open the sandbox copy", None, conn.handle));
    }

    check_schema(spec, conn.handle, cancel)?;

    exec_sql(
        conn.handle,
        "PRAGMA synchronous=OFF",
        "set synchronous=OFF",
        None,
    )?;
    exec_sql(
        conn.handle,
        "PRAGMA journal_mode=MEMORY",
        "set journal_mode=MEMORY",
        None,
    )?;
    exec_sql(conn.handle, "BEGIN", "start a transaction", None)?;
    conn.in_tx = true;

    let mut prng = Prng::new(spec.seed);
    for table in &spec.tables {
        if cancel.load(Ordering::Relaxed) {
            return Err(SeedApplyError::Interrupted);
        }
        seed_table(spec, table, &mut prng, conn.handle, cancel)?;
    }

    for table in &spec.tables {
        let analyze_sql = format!("ANALYZE {}", quote_name(&table.name));
        exec_sql(
            conn.handle,
            &analyze_sql,
            "analyze table",
            Some(&table.name),
        )?;
    }

    exec_sql(conn.handle, "COMMIT", "commit the transaction", None)?;
    conn.in_tx = false;
    conn.closed = true;
    if unsafe { sqlite3_close(conn.handle) } != SQLITE_OK {
        return Err(SeedApplyError::ApplyFailed(
            "the seed data could not close the sandbox copy".to_string(),
        ));
    }
    Ok(())
}

fn exec_sql(
    conn: *mut sqlite3,
    sql: &str,
    action: &str,
    table: Option<&str>,
) -> Result<(), SeedApplyError> {
    let c_sql = CString::new(sql)
        .map_err(|_| SeedApplyError::ApplyFailed(format!("the seed data could not {action}")))?;
    if unsafe { sqlite3_exec(conn, c_sql.as_ptr(), None, ptr::null_mut(), ptr::null_mut()) }
        != SQLITE_OK
    {
        return Err(engine_error(action, table, conn));
    }
    Ok(())
}

fn check_schema(
    spec: &Spec,
    conn: *mut sqlite3,
    cancel: &AtomicBool,
) -> Result<(), SeedApplyError> {
    for table in &spec.tables {
        if cancel.load(Ordering::Relaxed) {
            return Err(SeedApplyError::Interrupted);
        }
        let columns = table_columns(&table.name, conn)?;
        if columns.is_empty() {
            return Err(invalid_apply(
                &spec.path,
                &format!("the database has no table '{}'", table.name),
            ));
        }
        if table_has_trigger(&table.name, conn)? {
            return Err(invalid_apply(
                &spec.path,
                &format!(
                    "table '{}' has a trigger, so Qenome cannot replace it reproducibly; drop the trigger in the local database or use a table without triggers",
                    table.name
                ),
            ));
        }
        for column in &table.columns {
            if !columns
                .iter()
                .any(|info| info.name.eq_ignore_ascii_case(&column.name))
            {
                return Err(invalid_apply(
                    &spec.path,
                    &format!("table '{}' has no column '{}'", table.name, column.name),
                ));
            }
        }
        for info in &columns {
            if table
                .columns
                .iter()
                .any(|col| col.name.eq_ignore_ascii_case(&info.name))
            {
                continue;
            }
            if let Some(text) = &info.default
                && !deterministic_default(text)
            {
                return Err(invalid_apply(
                    &spec.path,
                    &format!(
                        "table '{}' column '{}' has a default expression that Qenome cannot reproduce; list the column in the spec",
                        table.name, info.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn deterministic_default(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("null")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
    {
        return true;
    }
    if is_string_literal(trimmed) || is_blob_literal(trimmed) {
        return true;
    }
    if trimmed.parse::<i64>().is_ok() {
        return true;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        && i64::from_str_radix(hex, 16).is_ok()
    {
        return true;
    }
    trimmed.parse::<f64>().is_ok()
}

fn is_string_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'\'' || bytes[bytes.len() - 1] != b'\'' {
        return false;
    }
    let mut index = 1;
    while index + 1 < bytes.len() {
        if bytes[index] != b'\'' {
            index += 1;
            continue;
        }
        if bytes[index + 1] != b'\'' {
            return false;
        }
        index += 2;
    }
    true
}

fn is_blob_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 3
        || !(bytes[0] == b'x' || bytes[0] == b'X')
        || bytes[1] != b'\''
        || bytes[bytes.len() - 1] != b'\''
    {
        return false;
    }
    bytes[2..bytes.len() - 1]
        .iter()
        .all(|byte| byte.is_ascii_hexdigit())
}

fn table_columns(table: &str, conn: *mut sqlite3) -> Result<Vec<ColumnInfo>, SeedApplyError> {
    let sql = CString::new("SELECT name, dflt_value FROM pragma_table_info(?1)").unwrap();
    let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
    if unsafe { sqlite3_prepare_v2(conn, sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) }
        != SQLITE_OK
        || stmt.is_null()
    {
        return Err(engine_error("read the schema", None, conn));
    }
    struct StmtGuard(*mut sqlite3_stmt);
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_finalize(self.0);
            }
        }
    }
    let prepared = StmtGuard(stmt);
    if unsafe {
        sqlite3_bind_text(
            prepared.0,
            1,
            table.as_ptr().cast::<c_char>(),
            table.len() as c_int,
            SQLITE_TRANSIENT,
        )
    } != SQLITE_OK
    {
        return Err(engine_error("read the schema", None, conn));
    }
    let mut infos = Vec::new();
    loop {
        match unsafe { sqlite3_step(prepared.0) } {
            SQLITE_DONE => break,
            SQLITE_ROW => {
                let name = read_column_string(prepared.0, 0);
                let default = if unsafe { sqlite3_column_type(prepared.0, 1) } == SQLITE_NULL {
                    None
                } else {
                    Some(read_column_string(prepared.0, 1))
                };
                infos.push(ColumnInfo { name, default });
            }
            _ => return Err(engine_error("read the schema", None, conn)),
        }
    }
    Ok(infos)
}

fn table_has_trigger(table: &str, conn: *mut sqlite3) -> Result<bool, SeedApplyError> {
    let sql = CString::new(
        "SELECT count(*) FROM main.sqlite_master WHERE type = 'trigger' AND tbl_name = ?1 COLLATE NOCASE",
    )
    .unwrap();
    let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
    if unsafe { sqlite3_prepare_v2(conn, sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) }
        != SQLITE_OK
        || stmt.is_null()
    {
        return Err(engine_error("read the schema", None, conn));
    }
    struct StmtGuard(*mut sqlite3_stmt);
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_finalize(self.0);
            }
        }
    }
    let prepared = StmtGuard(stmt);
    if unsafe {
        sqlite3_bind_text(
            prepared.0,
            1,
            table.as_ptr().cast::<c_char>(),
            table.len() as c_int,
            SQLITE_TRANSIENT,
        )
    } != SQLITE_OK
    {
        return Err(engine_error("read the schema", None, conn));
    }
    match unsafe { sqlite3_step(prepared.0) } {
        SQLITE_ROW => Ok(unsafe { sqlite3_column_int64(prepared.0, 0) } != 0),
        _ => Err(engine_error("read the schema", None, conn)),
    }
}

fn read_column_string(stmt: *mut sqlite3_stmt, column: c_int) -> String {
    let ptr = unsafe { sqlite3_column_text(stmt, column) };
    if ptr.is_null() {
        return String::new();
    }
    let len = unsafe { sqlite3_column_bytes(stmt, column) }.max(0) as usize;
    let raw = unsafe { slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(raw).into_owned()
}

fn seed_table(
    spec: &Spec,
    table: &Table,
    prng: &mut Prng,
    conn: *mut sqlite3,
    cancel: &AtomicBool,
) -> Result<(), SeedApplyError> {
    let delete_sql = format!("DELETE FROM {}", quote_name(&table.name));
    exec_sql(conn, &delete_sql, "clear table", Some(&table.name))?;
    if table.rows == 0 {
        return verify_count(table, conn);
    }

    let insert_sql = build_insert(table);
    let c_insert = CString::new(insert_sql).map_err(|_| {
        SeedApplyError::ApplyFailed(format!(
            "the seed data could not insert into table '{}'",
            table.name
        ))
    })?;
    let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
    if unsafe { sqlite3_prepare_v2(conn, c_insert.as_ptr(), -1, &mut stmt, ptr::null_mut()) }
        != SQLITE_OK
        || stmt.is_null()
    {
        return Err(engine_error("insert into table", Some(&table.name), conn));
    }
    struct StmtGuard(*mut sqlite3_stmt);
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_finalize(self.0);
            }
        }
    }
    let prepared = StmtGuard(stmt);

    for row in 0..table.rows {
        if (row & 0xfff) == 0 && cancel.load(Ordering::Relaxed) {
            return Err(SeedApplyError::Interrupted);
        }
        for (index, column) in table.columns.iter().enumerate() {
            let value = draw(prng, &column.distribution, row).ok_or_else(|| {
                invalid_apply(
                    &spec.path,
                    &format!(
                        "table '{}' column '{}' sequence value overflows a 64-bit integer",
                        table.name, column.name
                    ),
                )
            })?;
            if !bind_value(prepared.0, (index + 1) as c_int, &value) {
                return Err(engine_error(
                    "bind a value for table",
                    Some(&table.name),
                    conn,
                ));
            }
        }
        if unsafe { sqlite3_step(prepared.0) } != SQLITE_DONE {
            return Err(engine_error("insert into table", Some(&table.name), conn));
        }
        let reset_rc = unsafe { sqlite3_reset(prepared.0) };
        if reset_rc != SQLITE_OK && reset_rc != SQLITE_DONE {
            return Err(engine_error("insert into table", Some(&table.name), conn));
        }
    }
    verify_count(table, conn)
}

fn verify_count(table: &Table, conn: *mut sqlite3) -> Result<(), SeedApplyError> {
    let sql = format!("SELECT count(*) FROM {}", quote_name(&table.name));
    let c_sql = CString::new(sql).unwrap();
    let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
    if unsafe { sqlite3_prepare_v2(conn, c_sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) }
        != SQLITE_OK
        || stmt.is_null()
    {
        return Err(engine_error("count table", Some(&table.name), conn));
    }
    struct StmtGuard(*mut sqlite3_stmt);
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = sqlite3_finalize(self.0);
            }
        }
    }
    let prepared = StmtGuard(stmt);
    if unsafe { sqlite3_step(prepared.0) } != SQLITE_ROW {
        return Err(engine_error("count table", Some(&table.name), conn));
    }
    let actual = unsafe { sqlite3_column_int64(prepared.0, 0) };
    if actual != table.rows as i64 {
        return Err(SeedApplyError::ApplyFailed(format!(
            "the seed data could not insert exactly {} rows into table '{}': the table holds {actual} rows after the insert",
            table.rows, table.name
        )));
    }
    Ok(())
}

fn build_insert(table: &Table) -> String {
    let mut sql = String::new();
    sql.push_str("INSERT OR ABORT INTO ");
    sql.push_str(&quote_name(&table.name));
    if table.columns.is_empty() {
        sql.push_str(" DEFAULT VALUES");
        return sql;
    }
    sql.push_str(" (");
    for (index, column) in table.columns.iter().enumerate() {
        if index != 0 {
            sql.push_str(", ");
        }
        sql.push_str(&quote_name(&column.name));
    }
    sql.push_str(") VALUES (");
    for index in 0..table.columns.len() {
        if index != 0 {
            sql.push_str(", ");
        }
        sql.push('?');
        sql.push_str(&(index + 1).to_string());
    }
    sql.push(')');
    sql
}

fn quote_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for ch in name.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn draw(prng: &mut Prng, distribution: &Distribution, row: u64) -> Option<Value> {
    match distribution {
        Distribution::Fixed(value) => Some(value.clone()),
        Distribution::Uniform(values) => Some(values[prng.next_usize_below(values.len())].clone()),
        Distribution::Ratio(ratio) => {
            if prng.next_f64() < ratio.ratio {
                Some(ratio.value.clone())
            } else {
                Some(ratio.otherwise.clone())
            }
        }
        Distribution::Sequence(sequence) => {
            let value = i128::from(sequence.from) + i128::from(sequence.step) * i128::from(row);
            i64::try_from(value).ok().map(Value::Integer)
        }
    }
}

fn bind_value(stmt: *mut sqlite3_stmt, index: c_int, value: &Value) -> bool {
    let rc = match value {
        Value::Null => unsafe { sqlite3_bind_null(stmt, index) },
        Value::Boolean(flag) => unsafe { sqlite3_bind_int64(stmt, index, i64::from(*flag)) },
        Value::Integer(number) => unsafe { sqlite3_bind_int64(stmt, index, *number) },
        Value::Real(number) => unsafe { sqlite3_bind_double(stmt, index, *number) },
        Value::Text(text) => unsafe {
            sqlite3_bind_text(
                stmt,
                index,
                text.as_ptr().cast::<c_char>(),
                text.len() as c_int,
                SQLITE_TRANSIENT,
            )
        },
    };
    rc == SQLITE_OK
}

fn engine_error(action: &str, table: Option<&str>, conn: *mut sqlite3) -> SeedApplyError {
    let raw = unsafe { sqlite3_errmsg(conn) };
    let message = if raw.is_null() {
        "unknown error".to_string()
    } else {
        unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned()
    };
    let text = match table {
        Some(name) => format!("the seed data could not {action} '{name}': {message}"),
        None => format!("the seed data could not {action}: {message}"),
    };
    SeedApplyError::ApplyFailed(text)
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use super::{
        Distribution, MAX_SPEC_BYTES, SeedApplyError, SeedLoadError, Value, apply, load, parse_spec,
    };
    use crate::sqlite::{
        SQLITE_OK, SQLITE_OPEN_CREATE, SQLITE_OPEN_READWRITE, SQLITE_ROW, sqlite3, sqlite3_close,
        sqlite3_column_int64, sqlite3_exec, sqlite3_finalize, sqlite3_open_v2, sqlite3_prepare_v2,
        sqlite3_step, sqlite3_stmt, test_lock,
    };

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("qenome-seed-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self {
                path: fs::canonicalize(&dir).unwrap(),
            }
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

    fn create_db(path: &Path, sql: &str) {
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

    fn query_i64(path: &Path, sql: &str) -> i64 {
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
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
        let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
        assert_eq!(
            unsafe { sqlite3_prepare_v2(handle, c_sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) },
            SQLITE_OK
        );
        assert_eq!(unsafe { sqlite3_step(stmt) }, SQLITE_ROW);
        let value = unsafe { sqlite3_column_int64(stmt, 0) };
        assert_eq!(unsafe { sqlite3_finalize(stmt) }, SQLITE_OK);
        assert_eq!(unsafe { sqlite3_close(handle) }, SQLITE_OK);
        value
    }

    #[test]
    fn spec_with_every_distribution_loads() {
        let spec = parse_spec(
            "seed.json",
            r#"{
              "seed": 7,
              "tables": {
                "events": {
                  "rows": 3,
                  "columns": {
                    "id": {"kind": "sequence"},
                    "status": {"kind": "uniform", "values": ["ok", "warn"]},
                    "flag": {"kind": "ratio", "value": true, "ratio": 0.25, "otherwise": false},
                    "note": {"kind": "fixed", "value": null}
                  }
                }
              }
            }"#,
        )
        .unwrap();
        assert_eq!(spec.seed, 7);
        assert_eq!(spec.tables.len(), 1);
        assert_eq!(spec.tables[0].name, "events");
        assert_eq!(spec.tables[0].rows, 3);
        assert_eq!(spec.tables[0].columns.len(), 4);
        assert!(spec.tables[0].columns.iter().any(|c| matches!(
            (&c.name[..], &c.distribution),
            ("id", Distribution::Sequence(seq)) if seq.from == 1 && seq.step == 1
        )));
        assert!(spec.tables[0].columns.iter().any(|c| matches!(
            (&c.name[..], &c.distribution),
            ("note", Distribution::Fixed(Value::Null))
        )));
    }

    #[test]
    fn invalid_specs_report_clear_messages() {
        let cases = [
            ("[]", "it must be a JSON object"),
            ("{", "it is not valid JSON"),
            ("{}", "it must have the key tables"),
            (
                "{\"seed\": -1, \"tables\": {\"t\": {\"rows\": 1}}}",
                "seed must be a non-negative integer",
            ),
            ("{\"tables\": {}}", "tables must hold 1 to 100 entries"),
            (
                "{\"tables\": {\"t\": {\"rows\": 10000001}}}",
                "rows must be at most 10000000",
            ),
            (
                "{\"tables\": {\"t\": {\"rows\": 1, \"columns\": {\"c\": {\"kind\": \"nope\"}}}}}",
                "kind must be fixed, uniform, ratio, or sequence",
            ),
            (
                "{\"tables\": {\"t\": {\"rows\": 1, \"columns\": {\"c\": {\"kind\": \"uniform\", \"values\": []}}}}}",
                "values must hold at least one value",
            ),
            (
                "{\"tables\": {\"t\": {\"rows\": 1, \"columns\": {\"c\": {\"kind\": \"ratio\", \"value\": 1, \"ratio\": 1.5}}}}}",
                "ratio must be a number from 0 to 1",
            ),
            (
                "{\"tables\": {\"sqlite_sequence\": {\"rows\": 1}}}",
                "is internal to SQLite",
            ),
            (
                "{\"tables\": {\"t\": {\"rows\": 1}, \"T\": {\"rows\": 2}}}",
                "differ only by case",
            ),
        ];
        for (text, expected) in cases {
            let Err(SeedLoadError::Invalid(message)) = parse_spec("seed.json", text) else {
                panic!("expected invalid for {text}");
            };
            assert!(
                message.contains(expected),
                "expected '{expected}' in '{message}'"
            );
        }
    }

    #[test]
    fn unreadable_or_oversized_spec_file_is_rejected() {
        let tmp = TempDir::new();
        assert!(matches!(
            load(&tmp.path().join("missing.json")),
            Err(SeedLoadError::Unreadable(msg)) if msg.contains("no such file")
        ));
        let nul = tmp.path().join("nul.json");
        fs::write(&nul, b"{\"tables\": {}}\0").unwrap();
        assert!(matches!(
            load(&nul),
            Err(SeedLoadError::Unreadable(msg)) if msg.contains("NUL byte")
        ));
        let large = tmp.path().join("large.json");
        fs::write(&large, vec![b' '; MAX_SPEC_BYTES + 2]).unwrap();
        assert!(matches!(
            load(&large),
            Err(SeedLoadError::Unreadable(msg)) if msg.contains("larger than 1 MiB")
        ));
    }

    #[test]
    fn apply_seeds_deterministically_and_populates_sqlite_stat1() {
        let _guard = test_lock();
        let tmp = TempDir::new();
        let db_path = tmp.path().join("events.db");
        create_db(
            &db_path,
            "CREATE TABLE events(id INTEGER PRIMARY KEY, status TEXT); CREATE INDEX idx_status ON events(status);",
        );
        let spec = parse_spec(
            "seed.json",
            r#"{
              "seed": 42,
              "tables": {
                "events": {
                  "rows": 1500,
                  "columns": {
                    "id": {"kind": "sequence"},
                    "status": {"kind": "uniform", "values": ["ok", "warn", "err"]}
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        apply(&db_path, &spec, &cancel).unwrap();
        assert_eq!(query_i64(&db_path, "SELECT count(*) FROM events"), 1500);
        assert!(
            query_i64(
                &db_path,
                "SELECT count(*) FROM sqlite_stat1 WHERE tbl = 'events'"
            ) >= 1
        );
    }

    #[test]
    fn apply_rejects_trigger_and_non_deterministic_default() {
        let _guard = test_lock();
        let tmp = TempDir::new();
        let triggered = tmp.path().join("triggered.db");
        create_db(
            &triggered,
            "CREATE TABLE t(a INTEGER); CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END;",
        );
        let spec = parse_spec("seed.json", "{\"tables\": {\"t\": {\"rows\": 1}}}").unwrap();
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            apply(&triggered, &spec, &cancel),
            Err(SeedApplyError::Invalid(msg)) if msg.contains("has a trigger")
        ));

        let non_det = tmp.path().join("nondet.db");
        create_db(
            &non_det,
            "CREATE TABLE t(a INTEGER, created TEXT DEFAULT CURRENT_TIMESTAMP);",
        );
        assert!(matches!(
            apply(&non_det, &spec, &cancel),
            Err(SeedApplyError::Invalid(msg)) if msg.contains("default expression")
        ));
    }
}
