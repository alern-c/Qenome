use std::cmp::Ordering;
use std::ffi::c_int;
use std::fmt::Write as _;

use crate::sqlite::{
    SQLITE_BLOB, SQLITE_FLOAT, SQLITE_INTEGER, SQLITE_TEXT, SQLITE_TOOBIG, sqlite3_column_blob,
    sqlite3_column_bytes, sqlite3_column_count, sqlite3_column_double, sqlite3_column_int64,
    sqlite3_column_text, sqlite3_column_type, sqlite3_db_handle, sqlite3_errcode, sqlite3_stmt,
};

pub const MAX_RESULT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EXAMPLES: usize = 5;
pub const MAX_EXAMPLE_VALUE_BYTES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Tag {
    Integer = 1,
    Real = 2,
    Text = 3,
    Blob = 4,
    Null = 5,
}

impl Tag {
    fn from_byte(value: u8) -> Self {
        match value {
            1 => Self::Integer,
            2 => Self::Real,
            3 => Self::Text,
            4 => Self::Blob,
            _ => Self::Null,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    limit: usize,
    used: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self::with_limit(MAX_RESULT_BYTES)
    }
}

impl Budget {
    pub const fn with_limit(limit: usize) -> Self {
        Self { limit, used: 0 }
    }

    pub const fn limit(&self) -> usize {
        self.limit
    }

    pub const fn used(&self) -> usize {
        self.used
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectFailure {
    OverBudget,
    OutOfMemory,
    TooBig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    start: usize,
    len: usize,
}

pub struct RowCollector {
    data: Vec<u8>,
    rows: Vec<Span>,
    charged: usize,
    failure: Option<CollectFailure>,
}

impl Default for RowCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl RowCollector {
    pub const fn new() -> Self {
        Self {
            data: Vec::new(),
            rows: Vec::new(),
            charged: 0,
            failure: None,
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn failure(&self) -> Option<CollectFailure> {
        self.failure
    }

    pub fn row_at(&self, index: usize) -> &[u8] {
        self.row(self.rows[index])
    }

    fn row(&self, span: Span) -> &[u8] {
        &self.data[span.start..span.start + span.len]
    }

    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn add(&mut self, statement: *mut sqlite3_stmt, budget: &mut Budget) {
        if self.failure.is_some() {
            return;
        }
        let columns = unsafe { sqlite3_column_count(statement) };
        let column_count = usize::try_from(columns.max(0)).unwrap_or(0);

        let mut size = 0usize;
        for column in 0..column_count {
            match unsafe { value_size(statement, column as c_int) } {
                Ok(n) => {
                    size = match size.checked_add(n) {
                        Some(total) => total,
                        None => return self.fail(CollectFailure::OverBudget, budget),
                    };
                }
                Err(failure) => return self.fail(failure, budget),
            }
        }

        let cost = match size.checked_add(std::mem::size_of::<Span>()) {
            Some(total) => total,
            None => return self.fail(CollectFailure::OverBudget, budget),
        };
        if cost > budget.limit.saturating_sub(budget.used) {
            return self.fail(CollectFailure::OverBudget, budget);
        }
        if self.data.try_reserve(size).is_err() || self.rows.try_reserve(1).is_err() {
            return self.fail(CollectFailure::OutOfMemory, budget);
        }

        let start = self.data.len();
        for column in 0..column_count {
            unsafe { append_value(&mut self.data, statement, column as c_int) };
        }
        debug_assert_eq!(self.data.len() - start, size);
        self.rows.push(Span { start, len: size });
        budget.used += cost;
        self.charged += cost;
    }

    pub fn fail(&mut self, failure: CollectFailure, budget: &mut Budget) {
        self.failure = Some(failure);
        budget.used = budget.used.saturating_sub(self.charged);
        self.charged = 0;
        self.data = Vec::new();
        self.rows = Vec::new();
    }
}

unsafe fn column_failure(statement: *mut sqlite3_stmt) -> CollectFailure {
    let handle = unsafe { sqlite3_db_handle(statement) };
    if handle.is_null() {
        return CollectFailure::OutOfMemory;
    }
    if (unsafe { sqlite3_errcode(handle) } & 0xff) == SQLITE_TOOBIG {
        return CollectFailure::TooBig;
    }
    CollectFailure::OutOfMemory
}

unsafe fn value_size(statement: *mut sqlite3_stmt, column: c_int) -> Result<usize, CollectFailure> {
    match unsafe { sqlite3_column_type(statement, column) } {
        SQLITE_INTEGER | SQLITE_FLOAT => Ok(1 + 8),
        SQLITE_TEXT => {
            if unsafe { sqlite3_column_text(statement, column) }.is_null() {
                return Err(unsafe { column_failure(statement) });
            }
            let bytes = usize::try_from(unsafe { sqlite3_column_bytes(statement, column) })
                .map_err(|_| CollectFailure::TooBig)?;
            Ok(1 + 4 + bytes)
        }
        SQLITE_BLOB => {
            let blob = unsafe { sqlite3_column_blob(statement, column) };
            let bytes = unsafe { sqlite3_column_bytes(statement, column) };
            if blob.is_null()
                && (bytes != 0 || unsafe { sqlite3_column_type(statement, column) } != SQLITE_BLOB)
            {
                return Err(unsafe { column_failure(statement) });
            }
            let len = usize::try_from(bytes).map_err(|_| CollectFailure::TooBig)?;
            Ok(1 + 4 + len)
        }
        _ => Ok(1),
    }
}

unsafe fn append_value(data: &mut Vec<u8>, statement: *mut sqlite3_stmt, column: c_int) {
    match unsafe { sqlite3_column_type(statement, column) } {
        SQLITE_INTEGER => {
            data.push(Tag::Integer as u8);
            let value = unsafe { sqlite3_column_int64(statement, column) };
            data.extend_from_slice(&value.to_le_bytes());
        }
        SQLITE_FLOAT => {
            data.push(Tag::Real as u8);
            let value = unsafe { sqlite3_column_double(statement, column) };
            data.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        SQLITE_TEXT => {
            let text = unsafe { sqlite3_column_text(statement, column) };
            let len =
                usize::try_from(unsafe { sqlite3_column_bytes(statement, column) }).unwrap_or(0);
            data.push(Tag::Text as u8);
            data.extend_from_slice(&(len as u32).to_le_bytes());
            if len != 0 {
                let slice = unsafe { std::slice::from_raw_parts(text, len) };
                data.extend_from_slice(slice);
            }
        }
        SQLITE_BLOB => {
            let blob = unsafe { sqlite3_column_blob(statement, column) };
            let len =
                usize::try_from(unsafe { sqlite3_column_bytes(statement, column) }).unwrap_or(0);
            data.push(Tag::Blob as u8);
            data.extend_from_slice(&(len as u32).to_le_bytes());
            if len != 0 {
                let slice = unsafe { std::slice::from_raw_parts(blob.cast::<u8>(), len) };
                data.extend_from_slice(slice);
            }
        }
        _ => data.push(Tag::Null as u8),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub matched: bool,
    pub same_order: bool,
    pub baseline_only: usize,
    pub variant_only: usize,
    pub baseline_examples: Vec<Vec<u8>>,
    pub variant_examples: Vec<Vec<u8>>,
}

pub fn compare(baseline: &mut RowCollector, variant: &mut RowCollector) -> Comparison {
    debug_assert!(baseline.failure.is_none() && variant.failure.is_none());
    let same_order = has_same_order(baseline, variant);
    sort_rows(baseline);
    sort_rows(variant);

    let mut baseline_only = 0usize;
    let mut variant_only = 0usize;
    let mut baseline_examples = Vec::new();
    let mut variant_examples = Vec::new();

    let mut i = 0usize;
    let mut j = 0usize;
    while i < baseline.rows.len() || j < variant.rows.len() {
        let order = if i == baseline.rows.len() {
            Ordering::Greater
        } else if j == variant.rows.len() {
            Ordering::Less
        } else {
            baseline
                .row(baseline.rows[i])
                .cmp(variant.row(variant.rows[j]))
        };
        match order {
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
            Ordering::Less => {
                if baseline_examples.len() < MAX_EXAMPLES {
                    baseline_examples.push(baseline.row(baseline.rows[i]).to_vec());
                }
                baseline_only += 1;
                i += 1;
            }
            Ordering::Greater => {
                if variant_examples.len() < MAX_EXAMPLES {
                    variant_examples.push(variant.row(variant.rows[j]).to_vec());
                }
                variant_only += 1;
                j += 1;
            }
        }
    }

    Comparison {
        matched: baseline_only == 0 && variant_only == 0,
        same_order,
        baseline_only,
        variant_only,
        baseline_examples,
        variant_examples,
    }
}

fn has_same_order(baseline: &RowCollector, variant: &RowCollector) -> bool {
    if baseline.rows.len() != variant.rows.len() {
        return false;
    }
    baseline
        .rows
        .iter()
        .zip(variant.rows.iter())
        .all(|(&left, &right)| baseline.row(left) == variant.row(right))
}

fn sort_rows(collector: &mut RowCollector) {
    let data = &collector.data;
    collector
        .rows
        .sort_by(|a, b| data[a.start..a.start + a.len].cmp(&data[b.start..b.start + b.len]));
}

pub fn restore_insertion_order(collector: &mut RowCollector) {
    collector.rows.sort_unstable_by_key(|span| span.start);
}

pub fn format_row(row: &[u8]) -> String {
    let mut out = String::new();
    out.push('[');
    let mut rest = row;
    let mut first = true;
    while !rest.is_empty() {
        if !first {
            out.push_str(", ");
        }
        first = false;
        let tag = Tag::from_byte(rest[0]);
        rest = &rest[1..];
        match tag {
            Tag::Integer => {
                let value = i64::from_le_bytes(rest[..8].try_into().unwrap());
                let _ = write!(&mut out, "{value}");
                rest = &rest[8..];
            }
            Tag::Real => {
                let bits = u64::from_le_bytes(rest[..8].try_into().unwrap());
                let value = f64::from_bits(bits);
                let _ = write!(&mut out, "{value:e}");
                rest = &rest[8..];
            }
            Tag::Text | Tag::Blob => {
                let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
                let value = &rest[4..4 + len];
                rest = &rest[4 + len..];
                if tag == Tag::Text {
                    write_text(&mut out, value);
                } else {
                    write_blob(&mut out, value);
                }
            }
            Tag::Null => out.push_str("NULL"),
        }
    }
    out.push(']');
    out
}

pub fn write_text(out: &mut String, value: &[u8]) {
    let mut shown = value.len();
    if shown > MAX_EXAMPLE_VALUE_BYTES {
        shown = MAX_EXAMPLE_VALUE_BYTES;
        while shown > 0 && (value[shown] & 0xc0) == 0x80 {
            shown -= 1;
        }
    }
    out.push('\'');
    write_escaped(out, &value[..shown], true);
    out.push('\'');
    if shown != value.len() {
        let _ = write!(out, "...({} bytes)", value.len());
    }
}

pub fn write_escaped_text(out: &mut String, value: &[u8]) {
    write_escaped(out, value, false);
}

fn write_escaped(out: &mut String, mut rest: &[u8], escape_quote: bool) {
    while !rest.is_empty() {
        let byte = rest[0];
        if byte < 0x80 {
            match byte {
                b'\\' => out.push_str("\\\\"),
                b'\'' => {
                    if escape_quote {
                        out.push_str("\\'");
                    } else {
                        out.push('\'');
                    }
                }
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f => {
                    let _ = write!(out, "\\x{byte:02x}");
                }
                _ => out.push(byte as char),
            }
            rest = &rest[1..];
            continue;
        }
        let decoded = decode_utf8_char(rest);
        let Some((ch, len)) = decoded else {
            let _ = write!(out, "\\x{byte:02x}");
            rest = &rest[1..];
            continue;
        };
        let point = ch as u32;
        match point {
            0x80..=0x9f | 0x2028 | 0x2029 | 0x202a..=0x202e | 0x2066..=0x2069 => {
                let _ = write!(out, "\\u{point:04x}");
            }
            _ => out.push(ch),
        }
        rest = &rest[len..];
    }
}

fn decode_utf8_char(bytes: &[u8]) -> Option<(char, usize)> {
    let first = *bytes.first()?;
    let len = if first & 0xe0 == 0xc0 {
        2
    } else if first & 0xf0 == 0xe0 {
        3
    } else if first & 0xf8 == 0xf0 {
        4
    } else {
        return None;
    };
    if bytes.len() < len {
        return None;
    }
    let text = std::str::from_utf8(&bytes[..len]).ok()?;
    let ch = text.chars().next()?;
    Some((ch, len))
}

fn write_blob(out: &mut String, value: &[u8]) {
    let shown = value.len().min(MAX_EXAMPLE_VALUE_BYTES);
    out.push_str("x'");
    for &byte in &value[..shown] {
        let _ = write!(out, "{byte:02x}");
    }
    out.push('\'');
    if shown != value.len() {
        let _ = write!(out, "...({} bytes)", value.len());
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::ptr;

    use crate::sqlite::{
        SQLITE_DONE, SQLITE_OK, SQLITE_OPEN_CREATE, SQLITE_OPEN_READWRITE, SQLITE_ROW, sqlite3,
        sqlite3_close, sqlite3_finalize, sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_step,
        sqlite3_stmt, test_lock,
    };

    use super::{
        Budget, CollectFailure, Comparison, MAX_EXAMPLES, RowCollector, Span, compare, format_row,
        restore_insertion_order,
    };

    fn collect(collector: &mut RowCollector, budget: &mut Budget, sql: &str) {
        let mut handle: *mut sqlite3 = ptr::null_mut();
        let path = CString::new(":memory:").unwrap();
        assert_eq!(
            unsafe {
                sqlite3_open_v2(
                    path.as_ptr(),
                    &mut handle,
                    SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                    ptr::null(),
                )
            },
            SQLITE_OK
        );
        let c_sql = CString::new(sql).unwrap();
        let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
        assert_eq!(
            unsafe { sqlite3_prepare_v2(handle, c_sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) },
            SQLITE_OK
        );
        loop {
            match unsafe { sqlite3_step(stmt) } {
                SQLITE_ROW => unsafe { collector.add(stmt, budget) },
                SQLITE_DONE => break,
                rc => panic!("unexpected step rc: {rc}"),
            }
        }
        assert_eq!(unsafe { sqlite3_finalize(stmt) }, SQLITE_OK);
        assert_eq!(unsafe { sqlite3_close(handle) }, SQLITE_OK);
    }

    fn compare_queries(baseline_sql: &str, variant_sql: &str) -> Comparison {
        let mut budget = Budget::default();
        let mut baseline = RowCollector::new();
        let mut variant = RowCollector::new();
        collect(&mut baseline, &mut budget, baseline_sql);
        collect(&mut variant, &mut budget, variant_sql);
        compare(&mut baseline, &mut variant)
    }

    #[test]
    fn normalized_rows_keep_type_null_and_duplicates() {
        let _guard = test_lock();
        assert!(compare_queries("VALUES (1), ('1'), (NULL)", "VALUES (1), ('1'), (NULL)").matched);
        assert!(!compare_queries("VALUES (1)", "VALUES (1.0)").matched);
        assert!(!compare_queries("VALUES (1)", "VALUES ('1')").matched);
        let duplicates = compare_queries("VALUES (1), (1), (NULL)", "VALUES (1), (NULL), (NULL)");
        assert!(!duplicates.matched);
        assert_eq!(duplicates.baseline_only, 1);
        assert_eq!(duplicates.variant_only, 1);
    }

    #[test]
    fn multiset_match_ignores_order_and_restoring_order_repeats_comparison() {
        let _guard = test_lock();
        let reordered = compare_queries("VALUES (1, 'a'), (2, 'b')", "VALUES (2, 'b'), (1, 'a')");
        assert!(reordered.matched);
        assert!(!reordered.same_order);

        let same = compare_queries("VALUES (1, 'a'), (2, 'b')", "VALUES (1, 'a'), (2, 'b')");
        assert!(same.matched);
        assert!(same.same_order);

        let mut b1 = Budget::default();
        let mut baseline = RowCollector::new();
        collect(
            &mut baseline,
            &mut b1,
            "VALUES (3, 'c'), (1, 'a'), (2, 'b')",
        );

        let mut b2 = Budget::default();
        let mut other = RowCollector::new();
        collect(&mut other, &mut b2, "VALUES (1, 'a'), (2, 'b'), (3, 'c')");

        let first = compare(&mut baseline, &mut other);
        assert!(first.matched && !first.same_order);
        restore_insertion_order(&mut baseline);

        let mut b3 = Budget::default();
        let mut unchanged = RowCollector::new();
        collect(
            &mut unchanged,
            &mut b3,
            "VALUES (3, 'c'), (1, 'a'), (2, 'b')",
        );
        let second = compare(&mut baseline, &mut unchanged);
        assert!(second.matched && second.same_order);
    }

    #[test]
    fn mismatch_caps_examples_and_budget_releases_memory() {
        let _guard = test_lock();
        let comparison = compare_queries(
            "VALUES (0), (1), (2), (3), (4), (5), (6), (7)",
            "VALUES (0), (100)",
        );
        assert!(!comparison.matched);
        assert_eq!(comparison.baseline_only, 7);
        assert_eq!(comparison.variant_only, 1);
        assert_eq!(comparison.baseline_examples.len(), MAX_EXAMPLES);
        assert_eq!(comparison.variant_examples.len(), 1);
        assert_eq!(format_row(&comparison.variant_examples[0]), "[100]");

        let mut budget = Budget::with_limit(2 * (9 + std::mem::size_of::<Span>()));
        let mut first = RowCollector::new();
        collect(&mut first, &mut budget, "VALUES (1), (2)");
        assert_eq!(first.failure(), None);
        assert_eq!(budget.used(), budget.limit());

        let mut second = RowCollector::new();
        collect(&mut second, &mut budget, "VALUES (1)");
        assert_eq!(second.failure(), Some(CollectFailure::OverBudget));
        assert_eq!(second.row_count(), 0);
    }

    #[test]
    fn real_bits_empty_values_and_escaping_match_zig() {
        let _guard = test_lock();
        assert!(!compare_queries("SELECT 0.0", "SELECT -0.0").matched);
        assert!(!compare_queries("SELECT x''", "SELECT ''").matched);
        assert!(!compare_queries("SELECT x''", "SELECT NULL").matched);
        assert!(!compare_queries("SELECT ''", "SELECT NULL").matched);
        assert!(!compare_queries("SELECT 'ab', 'c'", "SELECT 'a', 'bc'").matched);

        let mut budget = Budget::default();
        let mut reals = RowCollector::new();
        collect(&mut reals, &mut budget, "SELECT -0.0, 1.0, 0.1, 1");
        assert_eq!(format_row(reals.row_at(0)), "[-0e0, 1e0, 1e-1, 1]");

        let mut escaped = RowCollector::new();
        collect(
            &mut escaped,
            &mut budget,
            "SELECT 'a' || char(0x85) || char(0x9b) || 'b', CAST(x'ff41' AS TEXT), char(0x2028) || char(0x202e) || '\u{00e9}'",
        );
        assert_eq!(
            format_row(escaped.row_at(0)),
            "['a\\u0085\\u009bb', '\\xffA', '\\u2028\\u202e\u{00e9}']"
        );

        let mut long_rows = RowCollector::new();
        collect(
            &mut long_rows,
            &mut budget,
            "SELECT 'a' || char(10) || 'b''c\\' || char(1) || char(9), x'00ff', NULL, replace(hex(zeroblob(150)), '0', 'z'), zeroblob(201)",
        );
        let out = format_row(long_rows.row_at(0));
        assert!(!out.contains('\n'));
        assert!(out.starts_with("['a\\nb\\'c\\\\\\x01\\t', x'00ff', NULL, 'zzz"));
        assert!(out.contains("z'...(300 bytes), x'00"));
        assert!(out.ends_with("00'...(201 bytes)]"));
    }
}
