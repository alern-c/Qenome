use std::fmt::Write as _;
use std::io::{self, Write};

use crate::contract::{DATA_TOO_SMALL_FULL_SCAN, WARNING_CODES, WARNING_MESSAGES, code};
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
    pub allowed: bool,
    pub seed_command: String,
    pub allow_command: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RerunTarget<'a> {
    pub command: &'a str,
    pub database: &'a str,
    pub binding: Option<&'a str>,
    pub select_path: &'a str,
    pub write_path: Option<&'a str>,
    pub index_path: Option<&'a str>,
    pub manifest_path: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraWarning {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Warnings {
    pub no_analyze_stats: bool,
    pub data_too_small: bool,
    pub bind_dependent_partial_index: Option<String>,
    pub unapplied_migrations: Option<PendingMigrations>,
    pub small_data: Option<SmallData>,
    pub allowed_small_tables: Vec<String>,
    pub extra: Vec<ExtraWarning>,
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
        || !warnings.extra.is_empty()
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

fn base_command(target: RerunTarget<'_>) -> String {
    let mut out = String::new();
    append_token(&mut out, "qenome");
    append_token(&mut out, target.command);
    if let Some(binding) = target.binding {
        append_token(&mut out, "--d1");
        append_token(&mut out, binding);
    } else {
        append_token(&mut out, target.database);
    }
    if let Some(manifest) = target.manifest_path {
        append_token(&mut out, "--manifest");
        append_token(&mut out, manifest);
    } else if let Some(write_path) = target.write_path {
        append_token(&mut out, "--write");
        append_token(&mut out, write_path);
        if let Some(index_path) = target.index_path {
            append_token(&mut out, index_path);
        }
    } else {
        append_token(&mut out, target.select_path);
        if let Some(index_path) = target.index_path {
            append_token(&mut out, index_path);
        }
    }
    out
}

pub fn seed_rerun_command(target: RerunTarget<'_>) -> String {
    let mut out = base_command(target);
    append_token(&mut out, "--seed-data");
    append_token(&mut out, "seed.json");
    out
}

pub fn allow_small_table_command(target: RerunTarget<'_>, table: &str) -> String {
    let mut out = base_command(target);
    append_token(&mut out, "--allow-small-table");
    append_token(&mut out, table);
    out
}

pub fn attach_small_data(
    warnings: &mut Warnings,
    table: &str,
    rows: u64,
    full_scan: bool,
    allowed: bool,
    target: RerunTarget<'_>,
) {
    if !warnings.data_too_small {
        return;
    }
    let seed_command = seed_rerun_command(target);
    let allow_command = allow_small_table_command(target, table);
    let lead = if full_scan {
        DATA_TOO_SMALL_FULL_SCAN
    } else {
        ""
    };
    let message = if allowed {
        format!(
            "The table \"{table}\" has {rows} rows, fewer than 1000 rows, but was explicitly allowed via --allow-small-table {table}. {lead}Result judged as requested."
        )
    } else {
        format!(
            "The table \"{table}\" has {rows} rows, fewer than 1000 rows, so this result is not judged yet. {lead}Seed representative data with `{seed_command}`, or if this table is also small in production, rerun with `{allow_command}`."
        )
    };
    warnings.small_data = Some(SmallData {
        table: table.to_string(),
        rows,
        full_scan,
        allowed,
        seed_command,
        allow_command,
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
    for extra in &warnings.extra {
        writeln!(stdout, "warning: {}: {}", extra.code, extra.message)?;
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
    use super::{
        RerunTarget, Warnings, allow_small_table_command, attach_small_data, bare_scan,
        seed_rerun_command,
    };

    #[test]
    fn small_data_v3_commands_offer_seed_data_and_allow_small_table() {
        let target = RerunTarget {
            command: "compare",
            database: "app.db",
            binding: None,
            select_path: "select.sql",
            write_path: None,
            index_path: Some("index.sql"),
            manifest_path: None,
        };
        assert_eq!(
            seed_rerun_command(target),
            "qenome compare app.db select.sql index.sql --seed-data seed.json"
        );
        assert_eq!(
            allow_small_table_command(target, "events"),
            "qenome compare app.db select.sql index.sql --allow-small-table events"
        );
        let mut warnings = Warnings {
            data_too_small: true,
            ..Warnings::default()
        };
        attach_small_data(&mut warnings, "events", 500, true, false, target);
        let detail = warnings.small_data.as_ref().unwrap();
        assert!(!detail.allowed);
        assert!(detail.message.contains("--seed-data seed.json"));
        assert!(detail.message.contains("--allow-small-table events"));
        assert!(!detail.message.contains("--scale"));
        assert!(bare_scan("SCAN events", "events"));
    }
}
