use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::cli::args::Format;
use crate::cli::control::{cancel_flag, report_interrupted, signal_pending};
use crate::compare::pair::QuerySession;
use crate::compare::verdict::Side;
use crate::compare::warnings::{
    PendingMigrations, unapplied_migrations_message, unapplied_migrations_text,
};
use crate::contract::{CommandName, ExitCode, LOCAL_MEASUREMENT_NOTE, SCHEMA_VERSION, code};
use crate::engine::catalog::{
    IndexCatalog, IndexCatalogError, IndexColumn, IndexInfo, IndexOrigin,
};
use crate::engine::db::{ExplainPlanError, StepControl, StepError, used_index_name};
use crate::modes::manifest::ManifestQuery;
use crate::report::human::write_human_warning;
use crate::sql::lexer::skip_trivia;
use crate::sqlite::libversion;

const ROWID_PRIMARY_KEY_NAME: &str = "INTEGER PRIMARY KEY";

pub struct AuditInputs<'a> {
    pub database_path: &'a str,
    pub baseline_path: &'a Path,
    pub unapplied_migrations: Option<&'a PendingMigrations>,
    pub timeout_ms: u64,
    pub format: Format,
    pub work_parent: &'a str,
}

struct Entry {
    info: IndexInfo,
    used: bool,
    redundant_by: Option<String>,
}

struct Cover {
    table: String,
    name: String,
    columns: Vec<IndexColumn>,
    partial: bool,
    unreadable: bool,
    constraint: bool,
    synthetic: bool,
}

pub fn run(
    inputs: &AuditInputs<'_>,
    queries: &[ManifestQuery],
    stdout: &mut String,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    if signal_pending() {
        return report_interrupted(stderr);
    }

    let mut session = QuerySession::new();
    let mut err_buf = Vec::new();
    if let Err(code) = session.open_database(inputs.baseline_path, Side::Baseline, &mut err_buf) {
        let msg = String::from_utf8_lossy(&err_buf);
        let _ = write!(
            stderr,
            "error: the index audit baseline: {}",
            msg.trim_start_matches("error: ")
        );
        return code;
    }

    let mut control = StepControl::new(inputs.timeout_ms, cancel_flag());
    let catalog = match session
        .database_mut()
        .expect("db open")
        .read_index_catalog(&mut control)
    {
        Ok(cat) => cat,
        Err(IndexCatalogError::Step(StepError::Interrupted)) => {
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return report_interrupted(stderr);
        }
        Err(IndexCatalogError::Step(StepError::Timeout)) => {
            let _ = writeln!(
                stderr,
                "error: the index audit could not read the index catalog within the time limit of {} ms",
                inputs.timeout_ms
            );
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Timeout;
        }
        Err(_) => {
            let _ = writeln!(
                stderr,
                "error: the index audit could not read the index catalog: {}",
                session.message()
            );
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Rejected;
        }
    };

    let mut entries: Vec<Entry> = catalog
        .indexes
        .iter()
        .cloned()
        .map(|info| Entry {
            info,
            used: false,
            redundant_by: None,
        })
        .collect();
    entries.sort_by(|a, b| {
        a.info
            .table
            .cmp(&b.info.table)
            .then_with(|| a.info.name.cmp(&b.info.name))
    });
    let names: Vec<String> = entries.iter().map(|e| e.info.name.clone()).collect();

    let mut indexed_by = false;
    for query in queries {
        if signal_pending() {
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return report_interrupted(stderr);
        }
        err_buf.clear();
        if session
            .prepare(&query.sql, &query.binds, Side::Baseline, "", &mut err_buf)
            .is_err()
        {
            let msg = String::from_utf8_lossy(&err_buf);
            let _ = write!(
                stderr,
                "error: the index audit query '{}': {}",
                query.label,
                msg.trim_start_matches("error: ")
            );
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Rejected;
        }
        if mentions_indexed_by(&query.sql) {
            indexed_by = true;
        }
        let plan = match session.database_mut().expect("db open").explain_plan(
            &query.sql,
            &query.binds,
            Some(&mut control),
        ) {
            Ok(plan) => plan,
            Err(ExplainPlanError::Step(StepError::Interrupted)) => {
                session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return report_interrupted(stderr);
            }
            Err(ExplainPlanError::Step(StepError::Timeout)) => {
                let _ = writeln!(
                    stderr,
                    "error: the index audit query '{}' exceeded the time limit of {} ms",
                    query.label, inputs.timeout_ms
                );
                session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Timeout;
            }
            Err(_) => {
                let _ = writeln!(
                    stderr,
                    "error: the index audit query '{}': the query plan could not be read: {}",
                    query.label,
                    session.message()
                );
                session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
        };
        for row in &plan.rows {
            if let Some(used_name) = used_index_name(&row.detail, &names) {
                for entry in &mut entries {
                    if entry.info.name == used_name {
                        entry.used = true;
                        break;
                    }
                }
            }
        }
    }
    session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);

    if !indexed_by {
        mark_redundant(&mut entries, &catalog);
    }

    match inputs.format {
        Format::Json => {
            if write_json(stdout, inputs, queries.len(), &entries, !indexed_by).is_err() {
                stderr.push_str("error: the index audit report could not be written\n");
                return ExitCode::Rejected;
            }
        }
        Format::Human => write_human(stdout, inputs, queries.len(), &entries, !indexed_by),
    }
    ExitCode::Ok
}

fn is_boundary_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub fn mentions_indexed_by(sql: &str) -> bool {
    let lower = sql.to_ascii_lowercase();
    let bytes = sql.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = lower[start..].find("indexed") {
        let found = start + pos;
        start = found + 1;
        if found != 0 && is_boundary_byte(bytes[found - 1]) {
            continue;
        }
        let after = skip_trivia(sql, found + "indexed".len());
        if after + 2 > sql.len() {
            continue;
        }
        if !sql[after..after + 2].eq_ignore_ascii_case("by") {
            continue;
        }
        let end = after + 2;
        if end == sql.len() || !is_boundary_byte(bytes[end]) {
            return true;
        }
    }
    false
}

fn is_constraint(info: &IndexInfo) -> bool {
    info.unique || info.origin == IndexOrigin::PrimaryKey
}

fn constraint_tag(info: &IndexInfo) -> Option<&'static str> {
    if info.origin == IndexOrigin::PrimaryKey {
        Some("primary_key")
    } else if info.unique {
        Some("unique")
    } else {
        None
    }
}

fn constraint_label(info: &IndexInfo) -> Option<&'static str> {
    if info.origin == IndexOrigin::PrimaryKey {
        Some("PRIMARY KEY")
    } else if info.unique {
        Some("UNIQUE")
    } else {
        None
    }
}

fn mark_redundant(entries: &mut [Entry], catalog: &IndexCatalog) {
    let mut covers: Vec<Cover> =
        Vec::with_capacity(entries.len() + catalog.rowid_primary_keys.len());
    for entry in entries.iter() {
        covers.push(Cover {
            table: entry.info.table.clone(),
            name: entry.info.name.clone(),
            columns: entry.info.columns.clone(),
            partial: entry.info.partial,
            unreadable: entry.info.unreadable,
            constraint: is_constraint(&entry.info),
            synthetic: false,
        });
    }
    for key in &catalog.rowid_primary_keys {
        covers.push(Cover {
            table: key.table.clone(),
            name: ROWID_PRIMARY_KEY_NAME.to_string(),
            columns: vec![IndexColumn {
                name: key.column.clone(),
                collation: "BINARY".to_string(),
                descending: false,
            }],
            partial: false,
            unreadable: false,
            constraint: true,
            synthetic: true,
        });
    }

    for entry in entries.iter_mut() {
        if is_constraint(&entry.info) || entry.info.partial || entry.info.unreadable {
            continue;
        }
        for cover in &covers {
            if !cover.table.eq_ignore_ascii_case(&entry.info.table) {
                continue;
            }
            if !cover.synthetic && cover.name == entry.info.name {
                continue;
            }
            if covered_by(&entry.info, cover) {
                entry.redundant_by = Some(cover.name.clone());
                break;
            }
        }
    }
}

fn covered_by(info: &IndexInfo, cover: &Cover) -> bool {
    if cover.partial || cover.unreadable {
        return false;
    }
    if info.columns.is_empty() || cover.columns.len() < info.columns.len() {
        return false;
    }
    for (left, right) in info.columns.iter().zip(cover.columns.iter()) {
        if !left.name.eq_ignore_ascii_case(&right.name) {
            return false;
        }
        if left.descending != right.descending {
            return false;
        }
        if !left.collation.eq_ignore_ascii_case(&right.collation) {
            return false;
        }
    }
    if info.columns.len() < cover.columns.len() {
        return true;
    }
    if cover.synthetic || cover.constraint {
        return true;
    }
    info.name > cover.name
}

fn columns_text(columns: &[IndexColumn]) -> String {
    let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    format!("({})", names.join(", "))
}

fn unused_note(info: &IndexInfo) -> &'static str {
    if info.partial && info.unreadable {
        "partial and expression index; not compared with other indexes"
    } else if info.partial {
        "partial index; a different bound value may use it"
    } else if info.unreadable {
        "expression index; not compared with other indexes"
    } else {
        "-"
    }
}

fn write_human(
    stdout: &mut String,
    inputs: &AuditInputs<'_>,
    query_count: usize,
    entries: &[Entry],
    redundancy_judged: bool,
) {
    let qword = if query_count == 1 { "query" } else { "queries" };
    let iword = if entries.len() == 1 {
        "index"
    } else {
        "indexes"
    };
    let _ = writeln!(
        stdout,
        "index audit: {query_count} {qword}, {} {iword}",
        entries.len()
    );
    let _ = writeln!(
        stdout,
        "database: {}\nsqlite: {}\nwork-dir-parent: {}",
        inputs.database_path,
        libversion(),
        inputs.work_parent
    );

    stdout.push_str("\nUnused in this manifest\n");
    let unused: Vec<&Entry> = entries
        .iter()
        .filter(|e| !is_constraint(&e.info) && !e.used)
        .collect();
    if unused.is_empty() {
        stdout.push_str("  (none)\n");
    } else {
        for entry in unused {
            let _ = writeln!(
                stdout,
                "  {}  {}  {}  {}",
                entry.info.table,
                entry.info.name,
                columns_text(&entry.info.columns),
                unused_note(&entry.info)
            );
        }
    }

    stdout.push_str("\nRedundant candidates\n");
    if !redundancy_judged {
        stdout.push_str("  (not judged: a manifest SELECT uses INDEXED BY)\n");
    } else {
        let redundant: Vec<&Entry> = entries
            .iter()
            .filter(|e| !is_constraint(&e.info) && e.redundant_by.is_some())
            .collect();
        if redundant.is_empty() {
            stdout.push_str("  (none)\n");
        } else {
            for entry in redundant {
                let _ = writeln!(
                    stdout,
                    "  {}  {}  {}  covered by {}",
                    entry.info.table,
                    entry.info.name,
                    columns_text(&entry.info.columns),
                    entry.redundant_by.as_deref().unwrap_or("")
                );
            }
        }
    }

    stdout.push_str("\nKept for constraints\n");
    let constraints: Vec<&Entry> = entries.iter().filter(|e| is_constraint(&e.info)).collect();
    if constraints.is_empty() {
        stdout.push_str("  (none)\n");
    } else {
        for entry in constraints {
            let _ = writeln!(
                stdout,
                "  {}  {}  {}  {}",
                entry.info.table,
                entry.info.name,
                constraint_label(&entry.info).unwrap_or(""),
                columns_text(&entry.info.columns)
            );
        }
    }

    stdout.push_str(
        "\nNotes\n  Unused means the plans for this manifest did not name the index. It is not a drop instruction.\n",
    );
    let _ = writeln!(stdout, "  {LOCAL_MEASUREMENT_NOTE}");
    if let Some(pending) = inputs.unapplied_migrations {
        stdout.push_str("\nWarnings\n");
        let msg = unapplied_migrations_text(pending);
        write_human_warning(stdout, code::UNAPPLIED_MIGRATIONS, &msg);
    }
}

fn write_json(
    stdout: &mut String,
    inputs: &AuditInputs<'_>,
    query_count: usize,
    entries: &[Entry],
    redundancy_judged: bool,
) -> Result<(), serde_json::Error> {
    let warnings = inputs
        .unapplied_migrations
        .map(|pending| {
            vec![AuditWarning {
                code: code::UNAPPLIED_MIGRATIONS,
                message: unapplied_migrations_message(pending),
            }]
        })
        .unwrap_or_default();
    let payload = AuditJson {
        schema_version: SCHEMA_VERSION,
        command: CommandName::Audit.as_str(),
        ok: true,
        exit_code: ExitCode::Ok.as_u8(),
        database: inputs.database_path,
        queries: query_count,
        redundancy_judged,
        indexes: entries
            .iter()
            .map(|entry| {
                let constraint = constraint_tag(&entry.info);
                AuditJsonIndex {
                    name: &entry.info.name,
                    table: &entry.info.table,
                    columns: entry.info.columns.iter().map(|c| c.name.as_str()).collect(),
                    unique: entry.info.unique,
                    partial: entry.info.partial,
                    expression: entry.info.unreadable,
                    constraint,
                    used: if constraint.is_some() {
                        None
                    } else {
                        Some(entry.used)
                    },
                    redundant_by: entry.redundant_by.as_deref(),
                }
            })
            .collect(),
        warnings,
        local_measurement_note: LOCAL_MEASUREMENT_NOTE,
    };
    let text = serde_json::to_string_pretty(&payload)?;
    stdout.push_str(&text);
    stdout.push('\n');
    Ok(())
}

#[derive(Serialize)]
struct AuditWarning {
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct AuditJsonIndex<'a> {
    name: &'a str,
    table: &'a str,
    columns: Vec<&'a str>,
    unique: bool,
    partial: bool,
    expression: bool,
    constraint: Option<&'static str>,
    used: Option<bool>,
    redundant_by: Option<&'a str>,
}

#[derive(Serialize)]
struct AuditJson<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    database: &'a str,
    queries: usize,
    redundancy_judged: bool,
    indexes: Vec<AuditJsonIndex<'a>>,
    warnings: Vec<AuditWarning>,
    local_measurement_note: &'static str,
}
