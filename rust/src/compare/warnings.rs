use std::fmt::Write as _;
use std::io::{self, Write};

use crate::contract::{
    DATA_TOO_SMALL_FULL_SCAN, DATA_TOO_SMALL_SUGGESTED, WARNING_CODES, WARNING_MESSAGES, code,
};
use crate::engine::result::write_escaped_text;

pub const MAX_LISTED_NAMES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMigrations {
    pub binding: String,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmallData {
    pub table: String,
    pub rows: u64,
    pub full_scan: bool,
    pub suggested: bool,
    pub next_command: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScaleTarget<'a> {
    pub database: &'a str,
    pub binding: Option<&'a str>,
    pub select_path: &'a str,
    pub write_path: Option<&'a str>,
    pub index_path: &'a str,
    pub suggested: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Warnings {
    pub no_analyze_stats: bool,
    pub data_too_small: bool,
    pub bind_dependent_partial_index: Option<String>,
    pub unapplied_migrations: Option<PendingMigrations>,
    pub small_data: Option<SmallData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonWarning {
    pub query: String,
    pub candidate: String,
    pub index_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateWarning {
    pub candidate: String,
    pub code: String,
    pub message: String,
}

pub fn any_warnings(warnings: &Warnings) -> bool {
    warnings.no_analyze_stats
        || warnings.data_too_small
        || warnings.bind_dependent_partial_index.is_some()
        || warnings.unapplied_migrations.is_some()
}

pub fn bind_dependent_partial_index_raw_message(index_name: &str) -> String {
    format!(
        "The variant plan uses the partial index \"{index_name}\" only because the bound values satisfy its WHERE clause. A different bound value changes the plan, so test with the values you deploy."
    )
}

pub fn bind_dependent_partial_index_message(index_name: &str) -> String {
    let escaped = escaped_text(index_name);
    bind_dependent_partial_index_raw_message(&escaped)
}

pub fn unapplied_migrations_message(pending: &PendingMigrations) -> String {
    unapplied_migrations(pending, false)
}

pub fn unapplied_migrations_text(pending: &PendingMigrations) -> String {
    unapplied_migrations(pending, true)
}

fn unapplied_migrations(pending: &PendingMigrations, escape: bool) -> String {
    let mut names = String::new();
    let shown = pending.names.len().min(MAX_LISTED_NAMES);
    for (index, name) in pending.names[..shown].iter().enumerate() {
        if index != 0 {
            names.push_str(", ");
        }
        if escape {
            write_escaped_text(&mut names, name.as_bytes());
        } else {
            names.push_str(name);
        }
    }
    if pending.names.len() > MAX_LISTED_NAMES {
        let _ = write!(
            &mut names,
            ", and {} more",
            pending.names.len() - MAX_LISTED_NAMES
        );
    }
    let binding = if escape {
        escaped_text(&pending.binding)
    } else {
        pending.binding.clone()
    };
    format!(
        "wrangler has not applied these migrations to the local D1 database for {binding}: {names}. Run `npx wrangler d1 migrations apply {binding} --local` and compare again; the schema under test is older than the migrations describe."
    )
}

fn escaped_text(text: &str) -> String {
    let mut out = String::new();
    write_escaped_text(&mut out, text.as_bytes());
    out
}

pub fn bare_scan(detail: &str, table: &str) -> bool {
    if table.is_empty() {
        return false;
    }
    detail.strip_prefix("SCAN ") == Some(table)
}

fn needs_quote(token: &str) -> bool {
    if token.is_empty() {
        return true;
    }
    token.bytes().any(|byte| {
        matches!(
            byte,
            b' ' | b'\t'
                | b'\n'
                | b'\''
                | b'"'
                | b'\\'
                | b'$'
                | b';'
                | b'&'
                | b'|'
                | b'<'
                | b'>'
                | b'('
                | b')'
                | b'*'
                | b'?'
                | b'['
                | b']'
                | b'#'
                | b'!'
                | b'~'
                | b'`'
                | b'{'
                | b'}'
        )
    })
}

pub fn append_token(out: &mut String, token: &str) {
    if !out.is_empty() {
        out.push(' ');
    }
    if !needs_quote(token) {
        out.push_str(token);
        return;
    }
    out.push('\'');
    for ch in token.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
}

pub fn scale_command(target: ScaleTarget<'_>) -> String {
    let mut out = String::new();
    let index_path = if target.suggested {
        "index.sql"
    } else {
        target.index_path
    };
    append_token(&mut out, "qenome");
    if let Some(binding) = target.binding {
        append_token(&mut out, "--d1");
        append_token(&mut out, binding);
    } else {
        append_token(&mut out, target.database);
    }
    if let Some(path) = target.write_path {
        append_token(&mut out, "--write");
        append_token(&mut out, path);
        append_token(&mut out, "--index-sql");
        append_token(&mut out, index_path);
    } else {
        append_token(&mut out, target.select_path);
        append_token(&mut out, index_path);
    }
    append_token(&mut out, "--seed-data");
    append_token(&mut out, "seed.json");
    append_token(&mut out, "--scale");
    append_token(&mut out, "1000,10000");
    out
}

fn lead_text(full_scan: bool, suggested: bool) -> String {
    format!(
        "{}{}",
        if full_scan {
            DATA_TOO_SMALL_FULL_SCAN
        } else {
            ""
        },
        if suggested {
            DATA_TOO_SMALL_SUGGESTED
        } else {
            ""
        }
    )
}

pub fn small_data_message(
    table: &str,
    rows: u64,
    full_scan: bool,
    target: ScaleTarget<'_>,
) -> String {
    let command = scale_command(target);
    message_with_command(table, rows, full_scan, target.suggested, &command)
}

fn message_with_command(
    table: &str,
    rows: u64,
    full_scan: bool,
    suggested: bool,
    command: &str,
) -> String {
    let lead = lead_text(full_scan, suggested);
    format!(
        "The table \"{table}\" has {rows} rows, fewer than 1000 rows, so this result is not meaningful yet. {lead}Write a seed spec that lists {table} and rerun: {command}"
    )
}

pub fn attach_small_data(
    warnings: &mut Warnings,
    table: &str,
    rows: u64,
    full_scan: bool,
    target: ScaleTarget<'_>,
) {
    if !warnings.data_too_small {
        return;
    }
    let next_command = scale_command(target);
    let message = message_with_command(table, rows, full_scan, target.suggested, &next_command);
    warnings.small_data = Some(SmallData {
        table: table.to_string(),
        rows,
        full_scan,
        suggested: target.suggested,
        next_command: Some(next_command),
        message,
    });
}

pub fn attach_scale_small_data(warnings: &mut Warnings, table: &str, rows: u64, full_scan: bool) {
    if !warnings.data_too_small {
        return;
    }
    let lead = lead_text(full_scan, false);
    let message = format!(
        "The table \"{table}\" has {rows} rows, fewer than 1000 rows, so this step is below the size where the result is meaningful. {lead}Read the comparison at a larger step."
    );
    warnings.small_data = Some(SmallData {
        table: table.to_string(),
        rows,
        full_scan,
        suggested: false,
        next_command: None,
        message,
    });
}

fn warning_text<'a>(
    warnings: &'a Warnings,
    warning_code: &str,
    default_message: &'a str,
) -> &'a str {
    if warning_code != code::DATA_TOO_SMALL {
        return default_message;
    }
    warnings
        .small_data
        .as_ref()
        .map_or(default_message, |detail| detail.message.as_str())
}

pub fn write_small_data_ranking(
    stdout: &mut dyn Write,
    table: &str,
    rows: u64,
    full_scan: bool,
    target: ScaleTarget<'_>,
) -> io::Result<()> {
    if table.is_empty() {
        return Ok(());
    }
    let command = scale_command(target);
    let scan = if full_scan {
        " A full scan reads every row, so this ranking does not show that a missing index is harmless."
    } else {
        ""
    };
    let line = format!("  {table} has {rows} rows, fewer than 1000 rows.{scan}\n");
    if line.len() <= 512 {
        stdout.write_all(line.as_bytes())?;
    } else {
        stdout.write_all(b"  fewer than 1000 rows, so this ranking is not meaningful yet.\n")?;
    }
    writeln!(stdout, "  Next: {command}")
}

pub fn write_warnings(stdout: &mut dyn Write, warnings: &Warnings) -> io::Result<()> {
    let enabled = [warnings.no_analyze_stats, warnings.data_too_small];
    for ((active, warning_code), default_message) in
        enabled.into_iter().zip(WARNING_CODES).zip(WARNING_MESSAGES)
    {
        if active {
            writeln!(
                stdout,
                "warning: {warning_code}: {}",
                warning_text(warnings, warning_code, default_message)
            )?;
        }
    }
    if let Some(name) = warnings.bind_dependent_partial_index.as_deref() {
        let message = bind_dependent_partial_index_message(name);
        writeln!(
            stdout,
            "warning: {}: {message}",
            code::BIND_DEPENDENT_PARTIAL_INDEX
        )?;
    }
    if let Some(pending) = warnings.unapplied_migrations.as_ref() {
        let message = unapplied_migrations_text(pending);
        writeln!(stdout, "warning: {}: {message}", code::UNAPPLIED_MIGRATIONS)?;
    }
    Ok(())
}

pub fn write_batch_warnings(
    stdout: &mut dyn Write,
    candidates: &[CandidateWarning],
    comparisons: &[ComparisonWarning],
) -> io::Result<()> {
    if candidates.is_empty() && comparisons.is_empty() {
        return Ok(());
    }
    stdout.write_all(b"\nWarnings\n")?;
    for entry in candidates {
        let candidate = escaped_text(&entry.candidate);
        let message = escaped_text(&entry.message);
        writeln!(stdout, "  {candidate}: {}: {message}", entry.code)?;
    }
    for entry in comparisons {
        let query = escaped_text(&entry.query);
        let candidate = escaped_text(&entry.candidate);
        let message = bind_dependent_partial_index_message(&entry.index_name);
        writeln!(
            stdout,
            "  {query} -> {candidate}: {}: {message}",
            code::BIND_DEPENDENT_PARTIAL_INDEX
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::contract::{
        DATA_TOO_SMALL_FULL_SCAN, DATA_TOO_SMALL_SUGGESTED, WARNING_MESSAGES, code,
    };

    use super::{
        CandidateWarning, ComparisonWarning, MAX_LISTED_NAMES, PendingMigrations, ScaleTarget,
        Warnings, any_warnings, attach_scale_small_data, attach_small_data, bare_scan,
        bind_dependent_partial_index_message, scale_command, small_data_message,
        unapplied_migrations_message, unapplied_migrations_text, write_batch_warnings,
        write_small_data_ranking, write_warnings,
    };

    #[test]
    fn unapplied_migration_messages_list_and_cap_and_escape_names() {
        let message = unapplied_migrations_message(&PendingMigrations {
            binding: "DB".to_string(),
            names: vec!["0001_a.sql".to_string(), "0002_b.sql".to_string()],
        });
        assert_eq!(
            message,
            "wrangler has not applied these migrations to the local D1 database for DB: 0001_a.sql, 0002_b.sql. Run `npx wrangler d1 migrations apply DB --local` and compare again; the schema under test is older than the migrations describe."
        );

        let names: Vec<String> = (1..=MAX_LISTED_NAMES + 2)
            .map(|i| format!("{i:04}_x.sql"))
            .collect();
        let capped = unapplied_migrations_message(&PendingMigrations {
            binding: "DB".to_string(),
            names,
        });
        assert!(capped.contains("0001_x.sql"));
        assert!(capped.contains("0010_x.sql"));
        assert!(!capped.contains("0011_x.sql"));
        assert!(capped.contains("0010_x.sql, and 2 more."));

        let escaped = unapplied_migrations_text(&PendingMigrations {
            binding: "DB".to_string(),
            names: vec!["a\nb.sql".to_string()],
        });
        assert!(escaped.contains("a\\nb.sql"));
        assert!(!escaped.contains('\n'));
    }

    #[test]
    fn batch_warnings_and_write_warnings_format_correctly() {
        let mut empty = Vec::new();
        write_batch_warnings(&mut empty, &[], &[]).unwrap();
        assert_eq!(String::from_utf8(empty).unwrap(), "");

        let mut buf = Vec::new();
        write_batch_warnings(
            &mut buf,
            &[CandidateWarning {
                candidate: "a.sql".to_string(),
                code: code::NO_ANALYZE_STATS.to_string(),
                message: WARNING_MESSAGES[0].to_string(),
            }],
            &[ComparisonWarning {
                query: "q.sql".to_string(),
                candidate: "a.sql".to_string(),
                index_name: "ix".to_string(),
            }],
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.starts_with("\nWarnings\n"));
        assert!(out.contains("\n  a.sql: no_analyze_stats: "));
        assert!(out.contains("\n  q.sql -> a.sql: bind_dependent_partial_index: "));

        let mut warnings = Warnings {
            no_analyze_stats: true,
            bind_dependent_partial_index: Some("ix\n1".to_string()),
            ..Warnings::default()
        };
        assert!(any_warnings(&warnings));
        let mut wbuf = Vec::new();
        write_warnings(&mut wbuf, &warnings).unwrap();
        let wout = String::from_utf8(wbuf).unwrap();
        assert!(wout.contains("warning: no_analyze_stats: "));
        assert!(wout.contains("warning: bind_dependent_partial_index: "));
        assert!(wout.contains("\"ix\\n1\""));
        assert_eq!(
            bind_dependent_partial_index_message("ix_part"),
            "The variant plan uses the partial index \"ix_part\" only because the bound values satisfy its WHERE clause. A different bound value changes the plan, so test with the values you deploy."
        );
        warnings.no_analyze_stats = false;
        warnings.bind_dependent_partial_index = None;
        assert!(!any_warnings(&warnings));
    }

    #[test]
    fn scale_command_quotes_spaces_and_shell_metacharacters() {
        let with_space = scale_command(ScaleTarget {
            database: "my db.sqlite",
            binding: None,
            select_path: "select.sql",
            write_path: None,
            index_path: "index.sql",
            suggested: false,
        });
        assert!(with_space.contains("'my db.sqlite'"));
        assert!(with_space.contains("--seed-data seed.json --scale 1000,10000"));

        let with_meta = scale_command(ScaleTarget {
            database: "db;rm -fr x.sqlite",
            binding: None,
            select_path: "select;.sql",
            write_path: None,
            index_path: "index.sql",
            suggested: false,
        });
        assert!(with_meta.contains("'db;rm -fr x.sqlite'"));
        assert!(with_meta.contains("'select;.sql'"));
    }

    #[test]
    fn bare_scan_and_small_data_messages_match_zig() {
        assert!(bare_scan("SCAN events", "events"));
        assert!(!bare_scan("SCAN events USING INDEX idx_customer", "events"));
        assert!(!bare_scan(
            "SEARCH events USING INDEX idx_customer (customer_id=?)",
            "events"
        ));
        assert!(!bare_scan("SCAN other", "events"));
        assert!(!bare_scan("SCAN events", ""));

        let target = ScaleTarget {
            database: "app.db",
            binding: None,
            select_path: "select.sql",
            write_path: None,
            index_path: "index.sql",
            suggested: false,
        };
        let message = small_data_message("events", 12, true, target);
        assert!(message.contains("events"));
        assert!(message.contains("12"));
        assert!(message.contains("fewer than 1000 rows"));
        assert!(message.contains(DATA_TOO_SMALL_FULL_SCAN));
        assert!(message.contains(
            "qenome app.db select.sql index.sql --seed-data seed.json --scale 1000,10000"
        ));

        let mut scale_warnings = Warnings {
            data_too_small: true,
            ..Warnings::default()
        };
        attach_scale_small_data(&mut scale_warnings, "events", 100, true);
        let detail = scale_warnings.small_data.as_ref().unwrap();
        assert!(detail.next_command.is_none());
        assert!(detail.message.contains("events"));
        assert!(detail.message.contains("100"));
        assert!(detail.message.contains(DATA_TOO_SMALL_FULL_SCAN));
        assert!(
            detail
                .message
                .contains("Read the comparison at a larger step.")
        );
        assert!(!detail.message.contains("seed"));
        assert!(!detail.message.contains("--scale"));

        let mut plain_warnings = Warnings {
            data_too_small: true,
            ..Warnings::default()
        };
        attach_small_data(&mut plain_warnings, "events", 12, false, target);
        let plain = plain_warnings.small_data.as_ref().unwrap();
        let command = plain.next_command.as_deref().unwrap();
        assert_eq!(
            command,
            "qenome app.db select.sql index.sql --seed-data seed.json --scale 1000,10000"
        );
        assert!(
            plain
                .message
                .contains("Write a seed spec that lists events and rerun: ")
        );
        assert!(plain.message.contains(command));

        let suggested_target = ScaleTarget {
            database: "app.db",
            binding: None,
            select_path: "select.sql",
            write_path: None,
            index_path: "suggested:1",
            suggested: true,
        };
        assert_eq!(
            scale_command(suggested_target),
            "qenome app.db select.sql index.sql --seed-data seed.json --scale 1000,10000"
        );
        let suggested_msg = small_data_message("events", 3, false, suggested_target);
        assert!(suggested_msg.contains(DATA_TOO_SMALL_SUGGESTED));
        assert!(!suggested_msg.contains(DATA_TOO_SMALL_FULL_SCAN));

        let mut rank_buf = Vec::new();
        write_small_data_ranking(
            &mut rank_buf,
            "events",
            12,
            true,
            ScaleTarget {
                database: "app.db",
                binding: Some("DB"),
                select_path: "select.sql",
                write_path: None,
                index_path: "index.sql",
                suggested: false,
            },
        )
        .unwrap();
        let rank_out = String::from_utf8(rank_buf).unwrap();
        assert!(rank_out.contains("events has 12 rows, fewer than 1000 rows."));
        assert!(rank_out.contains("full scan"));
        assert!(rank_out.contains(
            "Next: qenome --d1 DB select.sql index.sql --seed-data seed.json --scale 1000,10000\n"
        ));
    }
}
