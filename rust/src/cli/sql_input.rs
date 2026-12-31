use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

use crate::cli::args::{
    MAX_SQL_BYTES, SqlFileError, file_error_message, looks_like_sql, read_sql_file,
};

pub const INLINE_LABEL: &str = "--sql";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSelect {
    pub label: String,
    pub sql: String,
}

#[derive(Debug)]
enum InlineSqlError {
    Empty,
    TooLarge,
    ContainsNul,
    ReadFailed,
    InvalidUtf8,
}

pub fn load_select(
    stdin: Option<&mut dyn Read>,
    sql: Option<&str>,
    path: Option<&str>,
    stderr: &mut String,
) -> Option<LoadedSelect> {
    if let Some(text) = sql {
        return match copy_sql(text) {
            Ok(copy) => Some(LoadedSelect {
                label: INLINE_LABEL.to_string(),
                sql: copy,
            }),
            Err(err) => {
                report_sql(stderr, "--sql", err);
                None
            }
        };
    }

    let Some(file) = path else {
        stderr.push_str("error: missing the SELECT (see --help)\n");
        return None;
    };

    if file == "-" {
        let Some(reader) = stdin else {
            stderr.push_str("error: - reads the SELECT from stdin, and stdin is not available\n");
            return None;
        };
        return match read_reader(reader) {
            Ok(copy) => Some(LoadedSelect {
                label: file.to_string(),
                sql: copy,
            }),
            Err(err) => {
                report_sql(stderr, "stdin", err);
                None
            }
        };
    }

    match read_sql_file(Path::new(file)) {
        Ok(data) => Some(LoadedSelect {
            label: file.to_string(),
            sql: data,
        }),
        Err(err) => {
            report_file(stderr, "--select", file, &err);
            None
        }
    }
}

fn copy_sql(text: &str) -> Result<String, InlineSqlError> {
    if text.is_empty() {
        return Err(InlineSqlError::Empty);
    }
    if text.len() > MAX_SQL_BYTES {
        return Err(InlineSqlError::TooLarge);
    }
    if text.as_bytes().contains(&0) {
        return Err(InlineSqlError::ContainsNul);
    }
    Ok(text.to_string())
}

fn read_reader(reader: &mut dyn Read) -> Result<String, InlineSqlError> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    while bytes.len() <= MAX_SQL_BYTES {
        let room = MAX_SQL_BYTES + 1 - bytes.len();
        let take = buffer.len().min(room);
        let n = reader
            .read(&mut buffer[..take])
            .map_err(|_| InlineSqlError::ReadFailed)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    if bytes.len() > MAX_SQL_BYTES {
        return Err(InlineSqlError::TooLarge);
    }
    if bytes.is_empty() {
        return Err(InlineSqlError::Empty);
    }
    if bytes.contains(&0) {
        return Err(InlineSqlError::ContainsNul);
    }
    String::from_utf8(bytes).map_err(|_| InlineSqlError::InvalidUtf8)
}

fn report_sql(stderr: &mut String, source: &str, err: InlineSqlError) {
    let detail = match err {
        InlineSqlError::Empty => "the SQL is empty",
        InlineSqlError::TooLarge => "the SQL is larger than 1 MiB",
        InlineSqlError::ContainsNul => "the SQL contains a NUL byte",
        InlineSqlError::ReadFailed => "the read failed",
        InlineSqlError::InvalidUtf8 => "the SQL is not valid UTF-8",
    };
    let _ = writeln!(stderr, "error: cannot use the SQL from {source}: {detail}");
}

fn report_file(stderr: &mut String, option: &str, path: &str, err: &SqlFileError) {
    let _ = write!(
        stderr,
        "error: cannot read {option} file '{path}': {}",
        file_error_message(err)
    );
    if looks_like_sql(path) {
        let _ = write!(
            stderr,
            "; {option} takes a path to a file holding the SQL, not the SQL text. Pass --sql to give the SQL directly"
        );
    }
    stderr.push('\n');
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{INLINE_LABEL, load_select};

    #[test]
    fn inline_sql_and_stdin_load_cleanly() {
        let mut stderr = String::new();
        let inline = load_select(None, Some("SELECT 1"), None, &mut stderr).unwrap();
        assert_eq!(inline.label, INLINE_LABEL);
        assert_eq!(inline.sql, "SELECT 1");
        assert!(stderr.is_empty());

        let mut cursor = Cursor::new(b"SELECT 2;\n".to_vec());
        let from_stdin = load_select(Some(&mut cursor), None, Some("-"), &mut stderr).unwrap();
        assert_eq!(from_stdin.label, "-");
        assert_eq!(from_stdin.sql, "SELECT 2;\n");
        assert!(stderr.is_empty());
    }

    #[test]
    fn sql_text_as_missing_file_gets_hint() {
        let mut stderr = String::new();
        let missing = load_select(None, None, Some("SELECT 1"), &mut stderr);
        assert!(missing.is_none());
        assert_eq!(
            stderr,
            "error: cannot read --select file 'SELECT 1': no such file; --select takes a path to a file holding the SQL, not the SQL text. Pass --sql to give the SQL directly\n"
        );
    }
}
