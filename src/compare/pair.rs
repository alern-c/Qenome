use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::compare::timing::{DEFAULT_PROGRESS_INTERVAL_NS, TimeSummary, TimingOptions, time_runs};
use crate::compare::verdict::{
    Hints, Judgement, Measurement, Outcome, ResultState, Side, WriteInfo, WriteLimit, decide,
    judge_select, judge_write, write_changes_mismatch, write_incomparable, write_repeat_mismatch,
};
use crate::compare::warnings::{
    ExtraWarning, PendingMigrations, RerunTarget, Warnings, attach_small_data, bare_scan,
};
use crate::contract::{ExitCode, Verdict, code};
use crate::engine::db::{
    ApplyError, BindArg, BindError, CheckError, Clues, Counters, Db, ExplainPlanError, OpenError,
    Plan, Statement, StepControl, StepError, TableWarnings, bind_all,
};
use crate::engine::result::{Budget, RowCollector};
use crate::engine::sandbox::{WorkDir, file_size};
use crate::sql::classify::{StatementKind, WriteKind, classify_sql};
use crate::sql::lexer::{Lexer, TokenKind, mentions_limit_or_offset};
use crate::sqlite::{
    SQLITE_DONE, SQLITE_OK, SQLITE_ROW, sqlite3_bind_parameter_count, sqlite3_column_int64,
    sqlite3_step,
};
use crate::write_runner::Runner as WriteRunner;

const SWAPPED_HINT: &str = "hint: the SELECT and CREATE INDEX files may be swapped\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CancelSignal {
    None = 0,
    Int = 1,
    Term = 2,
    Hup = 3,
}

#[derive(Clone, Copy)]
pub struct Cancellation<'a> {
    pub flag: &'a AtomicBool,
    pub signal: Option<&'a AtomicU8>,
}

impl<'a> Cancellation<'a> {
    pub const fn new(flag: &'a AtomicBool, signal: Option<&'a AtomicU8>) -> Self {
        Self { flag, signal }
    }

    pub fn is_pending(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    pub fn report_interrupted(&self, stderr: &mut dyn Write) -> ExitCode {
        let raw = self
            .signal
            .map_or(CancelSignal::None as u8, |sig| sig.load(Ordering::Acquire));
        let (code, name) = if raw == CancelSignal::Term as u8 {
            (ExitCode::Terminated, "SIGTERM")
        } else if raw == CancelSignal::Hup as u8 {
            (ExitCode::Hangup, "SIGHUP")
        } else {
            (ExitCode::Interrupted, "SIGINT")
        };
        let _ = writeln!(stderr, "error: interrupted by {name}");
        code
    }
}

pub struct QuerySession {
    statement: Option<Statement>,
    database: Option<Db>,
}

impl Default for QuerySession {
    fn default() -> Self {
        Self::new()
    }
}

impl QuerySession {
    pub const fn new() -> Self {
        Self {
            statement: None,
            database: None,
        }
    }

    pub fn open_database(
        &mut self,
        path: &Path,
        side: Side,
        stderr: &mut dyn Write,
    ) -> Result<(), ExitCode> {
        match Db::open_read_only(path) {
            Ok(db) => {
                self.database = Some(db);
                Ok(())
            }
            Err(err) => {
                let detail = open_error_message(err);
                let display = path.display();
                match side {
                    Side::Baseline => {
                        let _ = writeln!(
                            stderr,
                            "error: cannot open the baseline '{display}' read-only: {detail}"
                        );
                    }
                    Side::Variant => {
                        let _ = writeln!(
                            stderr,
                            "error: cannot open the variant '{display}' read-only: {detail}"
                        );
                    }
                }
                Err(ExitCode::Rejected)
            }
        }
    }

    pub fn prepare(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        side: Side,
        index_sql: &str,
        stderr: &mut dyn Write,
    ) -> Result<(), ExitCode> {
        self.finalize();
        let db = self
            .database
            .as_mut()
            .expect("database must be open before prepare");

        let mut statement = match db.prepare_select(sql) {
            Ok(stmt) => stmt,
            Err(err) => {
                match side {
                    Side::Baseline => {
                        report_select_failure(stderr, err, db, index_sql);
                        if db.check_create_index(sql).is_ok() {
                            let _ = stderr.write_all(SWAPPED_HINT.as_bytes());
                        }
                    }
                    Side::Variant => {
                        report_check_failure(stderr, "--select on the variant", err, db);
                    }
                }
                return Err(ExitCode::Rejected);
            }
        };

        if let Err(err) = bind_all(&mut statement, binds) {
            let parameters = unsafe { sqlite3_bind_parameter_count(statement.as_ptr()) };
            let detail = bind_detail(err, binds, parameters);
            let given = binds.len();
            match side {
                Side::Baseline => {
                    let _ = writeln!(
                        stderr,
                        "error: --bind: {detail} (parameters in the SELECT: {parameters}; --bind given: {given})"
                    );
                }
                Side::Variant => {
                    let _ = writeln!(
                        stderr,
                        "error: --bind on the variant: {detail} (parameters in the SELECT: {parameters}; --bind given: {given})"
                    );
                }
            }
            drop(statement);
            return Err(ExitCode::Rejected);
        }
        self.statement = Some(statement);
        Ok(())
    }

    pub fn open(
        &mut self,
        path: &Path,
        sql: &str,
        binds: &[BindArg],
        side: Side,
        index_sql: &str,
        stderr: &mut dyn Write,
    ) -> Result<(), ExitCode> {
        self.open_database(path, side, stderr)?;
        self.prepare(sql, binds, side, index_sql, stderr)
    }

    pub fn finalize(&mut self) {
        self.statement = None;
    }

    pub fn close(&mut self, side: Side, stderr: &mut dyn Write, cleanup_failed: &mut bool) {
        self.finalize();
        let Some(db) = self.database.take() else {
            return;
        };
        if db.close().is_err() {
            *cleanup_failed = true;
            let detail = "unable to close due to unfinalized statements or unfinished backups";
            match side {
                Side::Baseline => {
                    let _ = writeln!(
                        stderr,
                        "error: the database connection could not be closed: {detail}"
                    );
                }
                Side::Variant => {
                    let _ = writeln!(
                        stderr,
                        "error: the database connection of the variant could not be closed: {detail}"
                    );
                }
            }
        }
    }

    pub fn check_create_index(&mut self, sql: &str, stderr: &mut dyn Write) -> bool {
        let db = self.database.as_mut().expect("database must be open");
        if let Err(err) = db.check_create_index(sql) {
            report_check_failure(stderr, "--index-sql", err, db);
            if db.check_select(sql).is_ok() {
                let _ = stderr.write_all(SWAPPED_HINT.as_bytes());
            }
            return false;
        }
        true
    }

    pub fn index_target(&mut self, sql: &str) -> Result<String, CheckError> {
        self.database
            .as_mut()
            .expect("database must be open")
            .index_target(sql)
    }

    pub fn clues(&self) -> Clues {
        self.database
            .as_ref()
            .expect("database must be open")
            .clues()
    }

    pub fn counters(&self) -> Counters {
        self.statement
            .as_ref()
            .expect("statement must be prepared")
            .counters()
    }

    pub fn column_count(&self) -> i32 {
        self.statement
            .as_ref()
            .expect("statement must be prepared")
            .column_count()
    }

    pub fn message(&self) -> String {
        self.database.as_ref().map_or_else(String::new, Db::message)
    }

    pub fn reset(&mut self) {
        let _ = self
            .statement
            .as_mut()
            .expect("statement must be prepared")
            .reset();
    }

    pub fn step(&mut self, control: &mut StepControl<'_>) -> Result<u64, StepError> {
        let db = self.database.as_mut().expect("database must be open");
        let stmt = self.statement.as_mut().expect("statement must be prepared");
        db.step_all(stmt, control, None)
    }

    pub fn run(
        &mut self,
        control: &mut StepControl<'_>,
        collector: Option<(&mut RowCollector, &mut Budget)>,
    ) -> Result<u64, StepError> {
        let db = self.database.as_mut().expect("database must be open");
        let stmt = self.statement.as_mut().expect("statement must be prepared");
        db.step_all(stmt, control, collector)
    }

    pub fn first_row_int64(&mut self) -> Result<Option<i64>, StepError> {
        self.reset();
        let stmt = self.statement.as_mut().expect("statement must be prepared");
        match unsafe { sqlite3_step(stmt.as_ptr()) } {
            SQLITE_DONE => Ok(None),
            SQLITE_ROW => Ok(Some(unsafe { sqlite3_column_int64(stmt.as_ptr(), 0) })),
            _ => Err(StepError::StepFailed),
        }
    }

    pub fn plan(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        side: Side,
        stderr: &mut dyn Write,
    ) -> Result<Plan, ExitCode> {
        let db = self.database.as_mut().expect("database must be open");
        db.explain_plan(sql, binds, None).map_err(|err| {
            let detail =
                if matches!(err, ExplainPlanError::ExplainFailed) && db.error_code() != SQLITE_OK {
                    db.message()
                } else {
                    explain_error_name(err).to_string()
                };
            let _ = writeln!(
                stderr,
                "error: --select: the query plan could not be read on the {side}: {detail}"
            );
            ExitCode::Rejected
        })
    }

    pub fn table_warnings(
        &mut self,
        table: &str,
        control: &mut StepControl<'_>,
    ) -> Result<TableWarnings, StepError> {
        self.database
            .as_mut()
            .expect("database must be open")
            .table_warnings(table, control)
    }

    pub fn find_bind_dependent_partial_index(
        &mut self,
        plan: &Plan,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Option<String> {
        self.database
            .as_mut()
            .expect("database must be open")
            .find_bind_dependent_partial_index(plan, sql, binds, control)
    }

    pub fn database_mut(&mut self) -> Option<&mut Db> {
        self.database.as_mut()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn measure(
    session: &mut QuerySession,
    sql: &str,
    binds: &[BindArg],
    control: &mut StepControl<'_>,
    collector: Option<(&mut RowCollector, &mut Budget)>,
    side: Side,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> Result<Measurement, ExitCode> {
    let plan = session.plan(sql, binds, side, stderr)?;
    let rows = session.run(control, collector).map_err(|err| {
        report_step_failure(
            err,
            session,
            control.timeout_ms(),
            side,
            None,
            cancel,
            stderr,
        )
    })?;
    Ok(Measurement {
        rows,
        plan,
        counters: session.counters(),
        columns: session.column_count(),
        changes: 0,
        total_changes: 0,
        executions: 0,
    })
}

pub fn write_select_timeout_advice(stderr: &mut dyn Write, timed_run: bool) {
    if timed_run {
        let _ = stderr.write_all(
            b"; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT, or use --runs 0 to skip the timing\n",
        );
    } else {
        let _ = stderr
            .write_all(b"; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT\n");
    }
}

pub fn report_step_failure(
    err: StepError,
    session: &QuerySession,
    timeout_ms: u64,
    side: Side,
    timed_run: Option<usize>,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> ExitCode {
    let run_name = timed_run
        .map(|number| format!(" (timed run {number})"))
        .unwrap_or_default();
    match err {
        StepError::Timeout => {
            let _ = write!(
                stderr,
                "error: --select exceeded the time limit of {timeout_ms} ms on the {side}{run_name}"
            );
            write_select_timeout_advice(stderr, timed_run.is_some());
            ExitCode::Timeout
        }
        StepError::Interrupted => cancel.report_interrupted(stderr),
        StepError::StepFailed => {
            let _ = writeln!(
                stderr,
                "error: --select failed while running on the {side}{run_name}: {}",
                session.message()
            );
            ExitCode::Rejected
        }
    }
}

fn report_select_failure(
    stderr: &mut dyn Write,
    err: CheckError,
    database: &mut Db,
    index_sql: &str,
) {
    const PREFIX: &str = "no such index: ";
    if err == CheckError::StatementInvalid && database.error_code() != SQLITE_OK {
        let saved = database.message();
        if let Some(missing) = saved.strip_prefix(PREFIX)
            && saved.len() <= 512
        {
            if database.check_create_index(index_sql).is_ok()
                && let Some(name) = candidate_index_name(index_sql)
                && name.eq_ignore_ascii_case(missing)
            {
                let _ = writeln!(
                    stderr,
                    "error: --select: the SELECT (or a view it reads) names the candidate index '{name}' in INDEXED BY, but the baseline does not have that index"
                );
                return;
            }
            let _ = writeln!(
                stderr,
                "error: --select: {}: {saved}",
                check_error_message(err)
            );
            return;
        }
    }
    report_check_failure(stderr, "--select", err, database);
}

pub fn candidate_index_name(index_sql: &str) -> Option<String> {
    let mut lexer = Lexer::new(index_sql);
    let mut next_token = || loop {
        let token = lexer.next_token()?;
        if token.kind != TokenKind::Comment {
            return Some(token);
        }
    };

    let first = next_token()?;
    if first.kind != TokenKind::Word || !first.text.eq_ignore_ascii_case("create") {
        return None;
    }
    let mut token = next_token()?;
    if token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case("unique") {
        token = next_token()?;
    }
    if token.kind != TokenKind::Word || !token.text.eq_ignore_ascii_case("index") {
        return None;
    }
    token = next_token()?;
    if token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case("if") {
        let not_tok = next_token()?;
        let exists_tok = next_token()?;
        if not_tok.kind != TokenKind::Word
            || !not_tok.text.eq_ignore_ascii_case("not")
            || exists_tok.kind != TokenKind::Word
            || !exists_tok.text.eq_ignore_ascii_case("exists")
        {
            return None;
        }
        token = next_token()?;
    }
    let mut name_token = token;
    if let Some(after) = next_token()
        && after.kind == TokenKind::Punctuator
        && after.text == "."
    {
        name_token = next_token()?;
    }
    let name = match name_token.kind {
        TokenKind::Word => name_token.text.to_string(),
        TokenKind::Quoted => unquote_identifier(name_token.text)?,
        _ => return None,
    };
    if name.is_empty() || name.len() > 256 {
        return None;
    }
    Some(name)
}

fn unquote_identifier(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let (open, close) = match bytes[0] {
        b'"' => (b'"', b'"'),
        b'`' => (b'`', b'`'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    if *bytes.last()? != close {
        return None;
    }
    let inner = &text[1..text.len() - 1];
    if open == b'[' {
        return Some(inner.to_string());
    }
    let quote_char = close as char;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch == quote_char && chars.peek() == Some(&quote_char) {
            chars.next();
        }
    }
    Some(out)
}

pub fn report_check_failure(stderr: &mut dyn Write, option: &str, err: CheckError, database: &Db) {
    if database.error_code() != SQLITE_OK {
        let _ = writeln!(
            stderr,
            "error: {option}: {}: {}",
            check_error_message(err),
            database.message()
        );
    } else {
        let _ = writeln!(stderr, "error: {option}: {}", check_error_message(err));
    }
}

pub const fn open_error_message(err: OpenError) -> &'static str {
    match err {
        OpenError::OpenFailed => "the file is missing, is not a database, or is locked",
        OpenError::NotReadOnlyConnection => "the connection is not read-only",
        OpenError::NotWritableConnection => "the connection is not writable",
        OpenError::GuardSetupFailed => "the read-only guards could not be installed",
    }
}

pub const fn check_error_message(err: CheckError) -> &'static str {
    match err {
        CheckError::EmptyStatement => "the file holds no statement",
        CheckError::MultipleStatements => "the file must hold exactly one statement",
        CheckError::StatementRejected => "the statement is not allowed here",
        CheckError::StatementInvalid => "the statement is not valid for this database",
        CheckError::StatementNotReadOnly => "the statement is not read-only",
        CheckError::StatementNotWrite => {
            "the statement is not one INSERT, UPDATE, DELETE, or REPLACE"
        }
        CheckError::StatementNotCreateIndex => "the statement is not one CREATE INDEX",
    }
}

fn explain_error_name(err: ExplainPlanError) -> &'static str {
    match err {
        ExplainPlanError::Check(CheckError::EmptyStatement) => "EmptyStatement",
        ExplainPlanError::Check(CheckError::MultipleStatements) => "MultipleStatements",
        ExplainPlanError::Check(CheckError::StatementRejected) => "StatementRejected",
        ExplainPlanError::Check(CheckError::StatementInvalid) => "StatementInvalid",
        ExplainPlanError::Check(CheckError::StatementNotReadOnly) => "StatementNotReadOnly",
        ExplainPlanError::Check(CheckError::StatementNotWrite) => "StatementNotWrite",
        ExplainPlanError::Check(CheckError::StatementNotCreateIndex) => "StatementNotCreateIndex",
        ExplainPlanError::Bind(BindError::ParameterCountMismatch) => "ParameterCountMismatch",
        ExplainPlanError::Bind(BindError::BindNumberOutOfRange) => "BindNumberOutOfRange",
        ExplainPlanError::Bind(BindError::DuplicateBindNumber) => "DuplicateBindNumber",
        ExplainPlanError::Bind(BindError::MissingBindNumber) => "MissingBindNumber",
        ExplainPlanError::Bind(BindError::BindFailed) => "BindFailed",
        ExplainPlanError::ExplainFailed => "ExplainFailed",
        ExplainPlanError::Step(StepError::Timeout) => "Timeout",
        ExplainPlanError::Step(StepError::Interrupted) => "Interrupted",
        ExplainPlanError::Step(StepError::StepFailed) => "StepFailed",
    }
}

pub const fn bind_error_message(err: BindError) -> &'static str {
    match err {
        BindError::ParameterCountMismatch => {
            "more values were given than the SELECT has parameters"
        }
        BindError::BindNumberOutOfRange => "a bind number is outside 1..parameter count",
        BindError::DuplicateBindNumber => "a bind number is given more than once",
        BindError::MissingBindNumber => {
            "every number in 1..parameter count must be given exactly once"
        }
        BindError::BindFailed => "SQLite refused a bind value",
    }
}

pub fn bind_detail(err: BindError, binds: &[BindArg], count: i32) -> String {
    let total = u64::try_from(count.max(0)).unwrap_or(0);
    let problems = bind_problems(binds, total);
    let mut out = String::new();
    match err {
        BindError::MissingBindNumber => {
            let _ = write!(
                &mut out,
                "the SELECT has {total} parameter{} but ",
                plural(total)
            );
            if binds.is_empty() {
                out.push_str("no --bind was given");
            } else {
                let _ = write!(
                    &mut out,
                    "--bind is missing parameter {}",
                    problems.first_missing
                );
                if problems.missing > 1 {
                    let _ = write!(&mut out, " and {} more", problems.missing - 1);
                }
            }
            let _ = write!(
                &mut out,
                "; add one per parameter, e.g. --bind {}:int:1234",
                problems.first_missing
            );
        }
        BindError::DuplicateBindNumber => {
            let number = problems.duplicate.unwrap_or(1);
            let _ = write!(
                &mut out,
                "bind number {number} is given more than once; give each parameter once, e.g. --bind {number}:int:1234"
            );
        }
        BindError::BindNumberOutOfRange => {
            let number = problems.outside.unwrap_or(1);
            let example = if total == 0 { 1 } else { total };
            let _ = write!(
                &mut out,
                "bind number {number} is outside 1..{total}; use the parameter numbers 1 to {total}, e.g. --bind {example}:int:1234"
            );
        }
        BindError::ParameterCountMismatch => {
            if total == 0 {
                out.push_str(
                    "the SELECT has no parameters but --bind was given; remove the --bind values",
                );
            } else {
                let _ = write!(
                    &mut out,
                    "the SELECT has {total} parameter{} but {} --bind values were given; ",
                    plural(total),
                    binds.len()
                );
                if let Some(number) = problems.duplicate {
                    let _ = write!(
                        &mut out,
                        "bind number {number} is repeated (give exactly one per parameter)"
                    );
                } else if let Some(number) = problems.outside {
                    let _ = write!(
                        &mut out,
                        "bind number {number} is outside 1..{total} (give exactly one per parameter)"
                    );
                } else {
                    out.push_str("give exactly one per parameter");
                }
                out.push_str("; e.g. --bind 1:int:1234");
                if total > 1 {
                    out.push_str(" --bind 2:int:1234");
                }
            }
        }
        BindError::BindFailed => {
            out.push_str("SQLite refused a bind value; check the value for each parameter");
        }
    }
    out
}

struct BindProblems {
    first_missing: u64,
    missing: u64,
    duplicate: Option<u64>,
    outside: Option<u64>,
}

fn bind_problems(binds: &[BindArg], total: u64) -> BindProblems {
    let mut seen = vec![false; total as usize];
    let mut problems = BindProblems {
        first_missing: 1,
        missing: 0,
        duplicate: None,
        outside: None,
    };
    for bind in binds {
        if bind.number == 0 || bind.number > total {
            if problems.outside.is_none() {
                problems.outside = Some(bind.number);
            }
            continue;
        }
        let pos = (bind.number - 1) as usize;
        if seen[pos] && problems.duplicate.is_none() {
            problems.duplicate = Some(bind.number);
        }
        seen[pos] = true;
    }
    for (index, &present) in seen.iter().enumerate() {
        if present {
            continue;
        }
        let number = (index + 1) as u64;
        if problems.missing == 0 {
            problems.first_missing = number;
        }
        problems.missing += 1;
    }
    problems
}

const fn plural(number: u64) -> &'static str {
    if number == 1 { "" } else { "s" }
}

pub struct Inputs<'a> {
    pub command_name: &'a str,
    pub database_path: &'a str,
    pub baseline_path: &'a Path,
    pub variant_path: &'a Path,
    pub d1_binding: Option<&'a str>,
    pub unapplied_migrations: Option<PendingMigrations>,
    pub select_path: &'a str,
    pub write_path: Option<&'a str>,
    pub index_path: &'a str,
    pub select_sql: &'a str,
    pub index_sql: &'a str,
    pub binds: &'a [BindArg],
    pub timeout_ms: u64,
    pub runs: u32,
    pub has_seed_data: bool,
    pub max_write_increase: Option<WriteLimit>,
    pub allow_small_tables: &'a [String],
    pub progress_interval_ns: u64,
}

impl<'a> Inputs<'a> {
    pub fn new(
        database_path: &'a str,
        baseline_path: &'a Path,
        variant_path: &'a Path,
        select_path: &'a str,
        index_path: &'a str,
        select_sql: &'a str,
        index_sql: &'a str,
    ) -> Self {
        Self {
            command_name: "compare",
            database_path,
            baseline_path,
            variant_path,
            d1_binding: None,
            unapplied_migrations: None,
            select_path,
            write_path: None,
            index_path,
            select_sql,
            index_sql,
            binds: &[],
            timeout_ms: 0,
            runs: 0,
            has_seed_data: false,
            max_write_increase: None,
            allow_small_tables: &[],
            progress_interval_ns: DEFAULT_PROGRESS_INTERVAL_NS,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sizes {
    pub baseline: u64,
    pub variant: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairReport {
    pub timing: Option<TimeSummary>,
    pub sizes: Sizes,
    pub judgement: Judgement,
    pub warnings: Warnings,
    pub write_info: Option<WriteInfo>,
    pub write_runs: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Computed {
    pub before: Measurement,
    pub after: Measurement,
    pub outcome: Outcome,
    pub report: PairReport,
}

#[derive(Default)]
pub struct RowBuffers {
    pub budget: Budget,
    pub baseline: RowCollector,
    pub variant: RowCollector,
}

impl RowBuffers {
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn compute(
    inputs: &Inputs<'_>,
    rows: &mut RowBuffers,
    work: &WorkDir,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
    cleanup_failed: &mut bool,
) -> Result<Computed, ExitCode> {
    if inputs.write_path.is_some() {
        return compute_write(inputs, rows, work, cancel, stderr, cleanup_failed);
    }
    if cancel.is_pending() {
        return Err(cancel.report_interrupted(stderr));
    }

    if let StatementKind::Write(kind) = classify_sql(inputs.select_sql) {
        let db_arg = inputs
            .d1_binding
            .map(|b| format!("--d1 {b}"))
            .unwrap_or_else(|| inputs.database_path.to_string());
        let _ = writeln!(
            stderr,
            "error: --select: '{}' is a {} statement; pass --write to compare writes (e.g. `qenome compare {db_arg} --write {} {}`)",
            inputs.select_path,
            kind.as_str().to_uppercase(),
            inputs.select_path,
            inputs.index_path
        );
        return Err(ExitCode::Rejected);
    }

    let mut baseline = QuerySession::new();
    let mut variant = QuerySession::new();

    let result = (|| {
        baseline.open(
            inputs.baseline_path,
            inputs.select_sql,
            inputs.binds,
            Side::Baseline,
            inputs.index_sql,
            stderr,
        )?;

        if !baseline.check_create_index(inputs.index_sql, stderr) {
            return Err(ExitCode::Rejected);
        }
        let candidate_table = baseline
            .index_target(inputs.index_sql)
            .map_err(|_| ExitCode::Rejected)?;

        if cancel.is_pending() {
            return Err(cancel.report_interrupted(stderr));
        }

        let mut control = StepControl::new(inputs.timeout_ms, cancel.flag);
        if let Err(err) = work.apply_candidate(inputs.index_sql, &mut control) {
            return match err {
                ApplyError::Timeout => {
                    report_index_timeout(stderr, inputs.timeout_ms);
                    Err(ExitCode::Timeout)
                }
                ApplyError::Interrupted => Err(cancel.report_interrupted(stderr)),
                other => {
                    let _ = writeln!(
                        stderr,
                        "error: --index-sql: the index could not be created on the variant: {}",
                        apply_error_reason(&other)
                    );
                    Err(ExitCode::Rejected)
                }
            };
        }

        let keep_rows = !baseline.clues().always_incomparable();
        let before = measure(
            &mut baseline,
            inputs.select_sql,
            inputs.binds,
            &mut control,
            if keep_rows {
                Some((&mut rows.baseline, &mut rows.budget))
            } else {
                None
            },
            Side::Baseline,
            cancel,
            stderr,
        )?;

        if cancel.is_pending() {
            return Err(cancel.report_interrupted(stderr));
        }

        variant.open(
            inputs.variant_path,
            inputs.select_sql,
            inputs.binds,
            Side::Variant,
            inputs.index_sql,
            stderr,
        )?;

        let collect_variant = keep_rows && rows.baseline.failure().is_none();
        let after = measure(
            &mut variant,
            inputs.select_sql,
            inputs.binds,
            &mut control,
            if collect_variant {
                Some((&mut rows.variant, &mut rows.budget))
            } else {
                None
            },
            Side::Variant,
            cancel,
            stderr,
        )?;

        if cancel.is_pending() {
            return Err(cancel.report_interrupted(stderr));
        }

        let outcome = decide(
            &before,
            &after,
            &mut rows.baseline,
            &mut rows.variant,
            Hints {
                clues: Clues::merge(baseline.clues(), variant.clues()),
                limit_or_offset: mentions_limit_or_offset(inputs.select_sql),
            },
        );

        let mut judgement = match outcome.state {
            ResultState::Mismatch => {
                let mut j = Judgement::new(Verdict::Mismatch);
                j.add("the result rows do not match, so the row counts are not judged");
                j
            }
            ResultState::Incomparable => {
                let mut j = Judgement::new(Verdict::NotJudged);
                j.add("the result rows cannot be compared, so the row counts are not judged");
                j
            }
            ResultState::Match => judge_select(&before, &after),
        };

        let mut timing: Option<TimeSummary> = None;
        if outcome.state == ResultState::Match && inputs.runs != 0 {
            let measured = time_runs(
                &mut baseline,
                &mut variant,
                TimingOptions {
                    runs: inputs.runs,
                    timeout_ms: inputs.timeout_ms,
                    progress_interval_ns: inputs.progress_interval_ns,
                },
                &mut control,
                cancel,
                stderr,
            )?;
            timing = Some(measured.summary());
        }

        let table_warnings = baseline
            .table_warnings(&candidate_table, &mut control)
            .map_err(|err| diagnostic_failure(err, &baseline, &control, cancel, stderr))?;

        let mut warnings = Warnings {
            no_analyze_stats: table_warnings.no_analyze_stats,
            data_too_small: table_warnings.data_too_small,
            bind_dependent_partial_index: None,
            unapplied_migrations: inputs.unapplied_migrations.clone(),
            small_data: None,
            allowed_small_tables: Vec::new(),
            extra: Vec::new(),
        };

        apply_small_table_policy(
            baseline.database_mut().expect("baseline db open"),
            &mut warnings,
            &mut judgement,
            &outcome,
            inputs,
            &candidate_table,
            table_warnings.rows,
            &before.plan,
            &mut control,
        );

        warnings.bind_dependent_partial_index = variant.find_bind_dependent_partial_index(
            &after.plan,
            inputs.select_sql,
            inputs.binds,
            &mut control,
        );

        let sizes = Sizes {
            baseline: file_size_or_report(inputs.baseline_path, Side::Baseline, stderr)?,
            variant: file_size_or_report(inputs.variant_path, Side::Variant, stderr)?,
        };

        if cancel.is_pending() {
            return Err(cancel.report_interrupted(stderr));
        }

        Ok(Computed {
            before,
            after,
            outcome,
            report: PairReport {
                timing,
                sizes,
                judgement,
                warnings,
                write_info: None,
                write_runs: 0,
            },
        })
    })();

    variant.close(Side::Variant, stderr, cleanup_failed);
    baseline.close(Side::Baseline, stderr, cleanup_failed);
    result
}

fn compute_write(
    inputs: &Inputs<'_>,
    rows: &mut RowBuffers,
    work: &WorkDir,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
    cleanup_failed: &mut bool,
) -> Result<Computed, ExitCode> {
    if cancel.is_pending() {
        return Err(cancel.report_interrupted(stderr));
    }

    let write_kind = match classify_sql(inputs.select_sql) {
        StatementKind::Write(kind) => kind,
        _ => WriteKind::Insert,
    };

    let mut check_db = QuerySession::new();
    let mut base_runner = WriteRunner::new();
    let mut var_runner = WriteRunner::new();

    let result = (|| {
        check_db.open_database(inputs.baseline_path, Side::Baseline, stderr)?;
        if !check_db.check_create_index(inputs.index_sql, stderr) {
            return Err(ExitCode::Rejected);
        }
        let candidate_table = check_db
            .index_target(inputs.index_sql)
            .map_err(|_| ExitCode::Rejected)?;

        let mut control = StepControl::new(inputs.timeout_ms, cancel.flag);
        if let Err(err) = work.apply_candidate(inputs.index_sql, &mut control) {
            return match err {
                ApplyError::Timeout => {
                    report_index_timeout(stderr, inputs.timeout_ms);
                    Err(ExitCode::Timeout)
                }
                ApplyError::Interrupted => Err(cancel.report_interrupted(stderr)),
                other => {
                    let _ = writeln!(
                        stderr,
                        "error: --index-sql: the index could not be created on the variant: {}",
                        apply_error_reason(&other)
                    );
                    Err(ExitCode::Rejected)
                }
            };
        }

        open_write_runner(
            &mut base_runner,
            inputs.baseline_path,
            inputs.select_sql,
            inputs.binds,
            Side::Baseline,
            stderr,
        )?;
        open_write_runner(
            &mut var_runner,
            inputs.variant_path,
            inputs.select_sql,
            inputs.binds,
            Side::Variant,
            stderr,
        )?;

        let before_plan = base_runner
            .plan(inputs.select_sql, inputs.binds, &mut control)
            .map_err(|err| {
                report_write_plan_error(
                    err,
                    &base_runner,
                    Side::Baseline,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;
        let after_plan = var_runner
            .plan(inputs.select_sql, inputs.binds, &mut control)
            .map_err(|err| {
                report_write_plan_error(
                    err,
                    &var_runner,
                    Side::Variant,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;

        let clues = Clues::merge(base_runner.clues(), var_runner.clues());
        let sizes = Sizes {
            baseline: file_size_or_report(inputs.baseline_path, Side::Baseline, stderr)?,
            variant: file_size_or_report(inputs.variant_path, Side::Variant, stderr)?,
        };

        let table_warnings = check_db
            .table_warnings(&candidate_table, &mut control)
            .map_err(|err| diagnostic_failure(err, &check_db, &control, cancel, stderr))?;

        let mut warnings = Warnings {
            no_analyze_stats: table_warnings.no_analyze_stats,
            data_too_small: table_warnings.data_too_small,
            bind_dependent_partial_index: None,
            unapplied_migrations: inputs.unapplied_migrations.clone(),
            small_data: None,
            allowed_small_tables: Vec::new(),
            extra: Vec::new(),
        };

        if let Some(incomparable) = write_incomparable(clues) {
            let before = Measurement {
                rows: 0,
                plan: before_plan,
                counters: Counters::default(),
                columns: base_runner.column_count(),
                changes: 0,
                total_changes: 0,
                executions: 0,
            };
            let after = Measurement {
                rows: 0,
                plan: after_plan,
                counters: Counters::default(),
                columns: var_runner.column_count(),
                changes: 0,
                total_changes: 0,
                executions: 0,
            };
            let mut judgement = Judgement::new(Verdict::NotJudged);
            judgement.add("the write was not run, so the row counts are not judged");
            apply_small_table_policy(
                check_db.database_mut().expect("check db open"),
                &mut warnings,
                &mut judgement,
                &incomparable,
                inputs,
                &candidate_table,
                table_warnings.rows,
                &before.plan,
                &mut control,
            );
            return Ok(Computed {
                before,
                after,
                outcome: incomparable,
                report: PairReport {
                    timing: None,
                    sizes,
                    judgement,
                    warnings,
                    write_info: None,
                    write_runs: 0,
                },
            });
        }

        let before_exec = base_runner
            .execute(&mut control, Some((&mut rows.baseline, &mut rows.budget)))
            .map_err(|err| {
                report_write_step_error(
                    err,
                    &base_runner,
                    Side::Baseline,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;
        let after_exec = var_runner
            .execute(&mut control, Some((&mut rows.variant, &mut rows.budget)))
            .map_err(|err| {
                report_write_step_error(
                    err,
                    &var_runner,
                    Side::Variant,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;

        let repeat_runs = inputs.runs.max(1);
        let mut repeat_failure: Option<Outcome> = None;
        for _ in 1..repeat_runs {
            if cancel.is_pending() {
                return Err(cancel.report_interrupted(stderr));
            }
            let b_next = base_runner.execute(&mut control, None).map_err(|err| {
                report_write_step_error(
                    err,
                    &base_runner,
                    Side::Baseline,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;
            if b_next.counters != before_exec.counters
                || b_next.changes != before_exec.changes
                || b_next.total_changes != before_exec.total_changes
            {
                repeat_failure = Some(write_repeat_mismatch(Side::Baseline));
                break;
            }
            let v_next = var_runner.execute(&mut control, None).map_err(|err| {
                report_write_step_error(
                    err,
                    &var_runner,
                    Side::Variant,
                    inputs.timeout_ms,
                    cancel,
                    stderr,
                )
            })?;
            if v_next.counters != after_exec.counters
                || v_next.changes != after_exec.changes
                || v_next.total_changes != after_exec.total_changes
            {
                repeat_failure = Some(write_repeat_mismatch(Side::Variant));
                break;
            }
        }

        let before = Measurement {
            rows: before_exec.rows,
            plan: before_plan,
            counters: before_exec.counters,
            columns: base_runner.column_count(),
            changes: before_exec.changes,
            total_changes: before_exec.total_changes,
            executions: repeat_runs,
        };
        let after = Measurement {
            rows: after_exec.rows,
            plan: after_plan,
            counters: after_exec.counters,
            columns: var_runner.column_count(),
            changes: after_exec.changes,
            total_changes: after_exec.total_changes,
            executions: repeat_runs,
        };

        let mut outcome = match repeat_failure {
            Some(fail) => fail,
            None => decide(
                &before,
                &after,
                &mut rows.baseline,
                &mut rows.variant,
                Hints::default(),
            ),
        };
        let changes_mismatch =
            before.changes != after.changes || before.total_changes != after.total_changes;
        if changes_mismatch {
            outcome.state = ResultState::Mismatch;
        }

        let (mut judgement, write_info) = if changes_mismatch {
            (write_changes_mismatch(), None)
        } else if outcome.state == ResultState::Mismatch {
            let mut j = Judgement::new(Verdict::Mismatch);
            j.add("the RETURNING rows do not match, so the row counts are not judged");
            (j, None)
        } else if outcome.state == ResultState::Incomparable {
            let mut j = Judgement::new(Verdict::NotJudged);
            j.add("the result rows cannot be compared, so the row counts are not judged");
            (j, None)
        } else {
            let (j, info) = judge_write(&before, &after, write_kind, inputs.max_write_increase);
            (j, Some(info))
        };

        apply_small_table_policy(
            check_db.database_mut().expect("check db open"),
            &mut warnings,
            &mut judgement,
            &outcome,
            inputs,
            &candidate_table,
            table_warnings.rows,
            &before.plan,
            &mut control,
        );

        if let Some(db_mut) = var_runner.database_mut() {
            warnings.bind_dependent_partial_index = db_mut.find_bind_dependent_partial_index(
                &after.plan,
                inputs.select_sql,
                inputs.binds,
                &mut control,
            );
        }

        Ok(Computed {
            before,
            after,
            outcome,
            report: PairReport {
                timing: None,
                sizes,
                judgement,
                warnings,
                write_info,
                write_runs: repeat_runs,
            },
        })
    })();

    if var_runner.close().is_err() {
        *cleanup_failed = true;
    }
    if base_runner.close().is_err() {
        *cleanup_failed = true;
    }
    check_db.close(Side::Baseline, stderr, cleanup_failed);
    result
}

fn open_write_runner(
    runner: &mut WriteRunner,
    path: &Path,
    sql: &str,
    binds: &[BindArg],
    side: Side,
    stderr: &mut dyn Write,
) -> Result<(), ExitCode> {
    if let Err(err) = runner.open(path) {
        let _ = writeln!(
            stderr,
            "error: cannot open the {side} '{}' for writing: {}",
            path.display(),
            open_error_message(err)
        );
        return Err(ExitCode::Rejected);
    }
    if let Err(err) = runner.prepare(sql) {
        let detail = if runner.error_code() != SQLITE_OK {
            runner.message()
        } else {
            check_error_message(err).to_string()
        };
        let _ = writeln!(stderr, "error: --write on the {side}: {detail}");
        return Err(ExitCode::Rejected);
    }
    if let Err(err) = runner.bind(binds) {
        let parameters = runner.bind_parameter_count();
        let detail = bind_detail(err, binds, parameters);
        let _ = writeln!(
            stderr,
            "error: --bind on the {side}: {detail} (parameters in the write: {parameters}; --bind given: {})",
            binds.len()
        );
        return Err(ExitCode::Rejected);
    }
    Ok(())
}

fn report_write_plan_error(
    err: ExplainPlanError,
    runner: &WriteRunner,
    side: Side,
    timeout_ms: u64,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> ExitCode {
    match err {
        ExplainPlanError::Step(StepError::Timeout) => {
            let _ = writeln!(
                stderr,
                "error: --write exceeded the time limit of {timeout_ms} ms on the {side}"
            );
            ExitCode::Timeout
        }
        ExplainPlanError::Step(StepError::Interrupted) => cancel.report_interrupted(stderr),
        other => {
            let detail = if matches!(other, ExplainPlanError::ExplainFailed)
                && runner.error_code() != SQLITE_OK
            {
                runner.message()
            } else {
                explain_error_name(other).to_string()
            };
            let _ = writeln!(
                stderr,
                "error: --write: the query plan could not be read on the {side}: {detail}"
            );
            ExitCode::Rejected
        }
    }
}

fn report_write_step_error(
    err: StepError,
    runner: &WriteRunner,
    side: Side,
    timeout_ms: u64,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> ExitCode {
    match err {
        StepError::Timeout => {
            let _ = writeln!(
                stderr,
                "error: --write exceeded the time limit of {timeout_ms} ms on the {side}"
            );
            ExitCode::Timeout
        }
        StepError::Interrupted => cancel.report_interrupted(stderr),
        StepError::StepFailed => {
            let _ = writeln!(
                stderr,
                "error: --write failed on the {side}: {}",
                runner.message()
            );
            ExitCode::Rejected
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_small_table_policy(
    db: &mut Db,
    warnings: &mut Warnings,
    judgement: &mut Judgement,
    outcome: &Outcome,
    inputs: &Inputs<'_>,
    table: &str,
    rows: u64,
    plan: &Plan,
    control: &mut StepControl<'_>,
) {
    let scan = plan.rows.iter().any(|row| bare_scan(&row.detail, table));
    let target = RerunTarget {
        command: inputs.command_name,
        database: inputs.database_path,
        binding: inputs.d1_binding,
        select_path: inputs.select_path,
        write_path: inputs.write_path,
        index_path: Some(inputs.index_path),
        manifest_path: None,
    };

    let mut matched_allowed: Option<String> = None;
    if warnings.data_too_small {
        let is_allowed = inputs
            .allow_small_tables
            .iter()
            .any(|name| name.eq_ignore_ascii_case(table));
        if is_allowed {
            matched_allowed = Some(table.to_string());
            warnings.allowed_small_tables.push(table.to_string());
        }
        attach_small_data(warnings, table, rows, scan, is_allowed, target);

        if outcome.state == ResultState::Match && !inputs.has_seed_data && !is_allowed {
            judgement.verdict = Verdict::NotJudged;
            judgement.reasons.clear();
            let detail = warnings
                .small_data
                .as_ref()
                .expect("small_data attached when data_too_small");
            judgement.add(format!(
                "table \"{table}\" has {rows} rows (< 1000) without --seed-data; rerun with `{}` or `{}`",
                detail.seed_command, detail.allow_command
            ));
        }
    }

    for allowed_name in inputs.allow_small_tables {
        if matched_allowed
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case(allowed_name))
        {
            continue;
        }
        let exists = db.table_exists(allowed_name, control).unwrap_or(false);
        if !exists {
            warnings.extra.push(ExtraWarning {
                code: code::ALLOW_SMALL_TABLE_UNKNOWN,
                message: format!(
                    "--allow-small-table \"{allowed_name}\" does not match any table in the database; check the spelling"
                ),
            });
        } else {
            warnings.extra.push(ExtraWarning {
                code: code::ALLOW_SMALL_TABLE_UNUSED,
                message: format!(
                    "--allow-small-table \"{allowed_name}\" was not a small table in this comparison"
                ),
            });
        }
    }
}

fn file_size_or_report(path: &Path, side: Side, stderr: &mut dyn Write) -> Result<u64, ExitCode> {
    file_size(path).map_err(|err| {
        let _ = writeln!(
            stderr,
            "error: cannot read the size of the {side} '{}': {err}",
            path.display()
        );
        ExitCode::Rejected
    })
}

fn report_index_timeout(stderr: &mut dyn Write, timeout_ms: u64) {
    let _ = writeln!(
        stderr,
        "error: --index-sql exceeded the time limit of {timeout_ms} ms; raise --timeout-ms, or use --timeout-ms 0 to wait for the index build"
    );
}

fn apply_error_reason(err: &ApplyError) -> String {
    match err {
        ApplyError::OpenFailed(msg) | ApplyError::ApplyFailed(msg) => msg.clone(),
        ApplyError::GuardSetupFailed => "GuardSetupFailed".to_string(),
        ApplyError::Check(check) => check_error_message(*check).to_string(),
        ApplyError::Timeout => "Timeout".to_string(),
        ApplyError::Interrupted => "Interrupted".to_string(),
    }
}

fn diagnostic_failure(
    err: StepError,
    session: &QuerySession,
    control: &StepControl<'_>,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> ExitCode {
    match err {
        StepError::Timeout => report_step_failure(
            StepError::Timeout,
            session,
            control.timeout_ms(),
            Side::Baseline,
            None,
            cancel,
            stderr,
        ),
        StepError::Interrupted => cancel.report_interrupted(stderr),
        StepError::StepFailed => report_step_failure(
            StepError::StepFailed,
            session,
            control.timeout_ms(),
            Side::Baseline,
            None,
            cancel,
            stderr,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

    use crate::compare::verdict::{ResultState, Side};
    use crate::contract::{ExitCode, Verdict};
    use crate::engine::db::{BindArg, BindValue, StepControl, create_test_database};
    use crate::engine::sandbox::{WorkDir, prepare_copies};
    use crate::sqlite::test_lock;

    use super::{
        CancelSignal, Cancellation, Inputs, QuerySession, RowBuffers, candidate_index_name,
        compute, measure,
    };

    const FIXTURE_SCHEMA: &str = "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x'), (2, 'y'); CREATE INDEX idx_b ON t(b);";

    fn unique_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("qenome-rust-pair-{pid}-{id}-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn candidate_index_name_extracts_plain_unique_if_not_exists_and_quoted_names() {
        assert_eq!(
            candidate_index_name("CREATE INDEX idx_a ON t(a)"),
            Some("idx_a".to_string())
        );
        assert_eq!(
            candidate_index_name("CREATE UNIQUE INDEX IF NOT EXISTS main.idx_b ON t(b)"),
            Some("idx_b".to_string())
        );
        assert_eq!(
            candidate_index_name("CREATE INDEX \"my\"\"idx\" ON t(a)"),
            Some("my\"idx".to_string())
        );
        assert_eq!(
            candidate_index_name("CREATE INDEX [bracket_idx] ON t(a)"),
            Some("bracket_idx".to_string())
        );
        assert_eq!(
            candidate_index_name("-- comment\nCREATE INDEX `tick_idx` ON t(a)"),
            Some("tick_idx".to_string())
        );
        assert_eq!(candidate_index_name("SELECT 1"), None);
    }

    #[test]
    fn query_session_lifecycle_binds_and_errors_match_zig() {
        let _guard = test_lock();
        let dir = unique_dir("session");
        let db_path = dir.join("fixture.db");
        create_test_database(&db_path, FIXTURE_SCHEMA).unwrap();

        let mut stderr = Vec::new();
        let mut cleanup_failed = false;
        let mut session = QuerySession::new();
        let binds = [BindArg {
            number: 1,
            value: BindValue::Int(2),
        }];
        session
            .open(
                &db_path,
                "SELECT count(*) FROM t WHERE a = ?1",
                &binds,
                Side::Baseline,
                "",
                &mut stderr,
            )
            .unwrap();

        let cancel_flag = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel_flag);
        assert_eq!(session.run(&mut control, None).unwrap(), 1);
        assert_eq!(session.first_row_int64().unwrap(), Some(1));
        session.reset();
        assert_eq!(session.run(&mut control, None).unwrap(), 1);
        session.close(Side::Baseline, &mut stderr, &mut cleanup_failed);
        assert!(!cleanup_failed);
        assert!(stderr.is_empty());

        let mut missing_err = Vec::new();
        let mut missing_session = QuerySession::new();
        assert_eq!(
            missing_session.open(
                PathBuf::from("/nonexistent/qenome-no-such.db").as_path(),
                "SELECT 1",
                &[],
                Side::Baseline,
                "",
                &mut missing_err,
            ),
            Err(ExitCode::Rejected)
        );
        assert_eq!(
            String::from_utf8(missing_err).unwrap(),
            "error: cannot open the baseline '/nonexistent/qenome-no-such.db' read-only: the file is missing, is not a database, or is locked\n"
        );
        missing_session.close(Side::Baseline, &mut Vec::new(), &mut cleanup_failed);
        assert!(!cleanup_failed);

        let mut bind_err = Vec::new();
        let mut bind_session = QuerySession::new();
        let bad_binds = [BindArg {
            number: 2,
            value: BindValue::Int(1),
        }];
        assert_eq!(
            bind_session.open(
                &db_path,
                "SELECT count(*) FROM t WHERE a = ?1",
                &bad_binds,
                Side::Baseline,
                "",
                &mut bind_err,
            ),
            Err(ExitCode::Rejected)
        );
        assert!(
            String::from_utf8(bind_err)
                .unwrap()
                .starts_with("error: --bind:")
        );
        assert!(bind_session.statement.is_none());
        bind_session.close(Side::Baseline, &mut Vec::new(), &mut cleanup_failed);
        assert!(!cleanup_failed);

        {
            let mut dropped_session = QuerySession::new();
            dropped_session
                .open(
                    &db_path,
                    "SELECT count(*) FROM t",
                    &[],
                    Side::Baseline,
                    "",
                    &mut Vec::new(),
                )
                .unwrap();
        }

        let mut timeout_err = Vec::new();
        let slow_sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000000) SELECT count(*) FROM c";
        let mut slow_session = QuerySession::new();
        slow_session
            .open(&db_path, slow_sql, &[], Side::Variant, "", &mut timeout_err)
            .unwrap();
        let mut timeout_control = StepControl::new(1, &cancel_flag);
        let cancel = Cancellation::new(&cancel_flag, None);
        let mut rows = RowBuffers::new();
        assert_eq!(
            measure(
                &mut slow_session,
                slow_sql,
                &[],
                &mut timeout_control,
                Some((&mut rows.baseline, &mut rows.budget)),
                Side::Variant,
                cancel,
                &mut timeout_err,
            ),
            Err(ExitCode::Timeout)
        );
        assert_eq!(
            String::from_utf8(timeout_err).unwrap(),
            "error: --select exceeded the time limit of 1 ms on the variant; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT\n"
        );
        slow_session.close(Side::Variant, &mut Vec::new(), &mut cleanup_failed);
        assert!(!cleanup_failed);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_end_to_end_improves_detects_warnings_and_reports_indexed_by() {
        let _guard = test_lock();
        let dir = unique_dir("e2e");
        let source = dir.join("app.db");
        create_test_database(
            &source,
            "CREATE TABLE events(id INTEGER PRIMARY KEY, user_id INTEGER, status TEXT);\
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1200)\
             INSERT INTO events SELECT x, x % 50, CASE WHEN x % 10 = 0 THEN 'active' ELSE 'done' END FROM c;",
        )
        .unwrap();

        let work = WorkDir::create(&dir).unwrap();
        prepare_copies(&source, &work, true).unwrap();

        let select_sql = "SELECT * FROM events WHERE user_id = ?1";
        let index_sql = "CREATE INDEX idx_user ON events(user_id);";
        let binds = [BindArg {
            number: 1,
            value: BindValue::Int(7),
        }];
        let mut inputs = Inputs::new(
            "app.db",
            work.baseline_path(),
            work.variant_path(),
            "select.sql",
            "index.sql",
            select_sql,
            index_sql,
        );
        inputs.binds = &binds;
        inputs.runs = 6;

        let cancel_flag = AtomicBool::new(false);
        let cancel_sig = AtomicU8::new(CancelSignal::None as u8);
        let cancel = Cancellation::new(&cancel_flag, Some(&cancel_sig));
        let mut rows = RowBuffers::new();
        let mut stderr = Vec::new();
        let mut cleanup_failed = false;

        let computed = compute(
            &inputs,
            &mut rows,
            &work,
            cancel,
            &mut stderr,
            &mut cleanup_failed,
        )
        .unwrap();

        assert!(!cleanup_failed);
        assert_eq!(computed.outcome.state, ResultState::Match);
        assert_eq!(computed.report.judgement.verdict, Verdict::Improved);
        assert!(computed.after.counters.rows_read < computed.before.counters.rows_read);
        assert!(computed.report.timing.is_some());
        assert_eq!(computed.report.timing.as_ref().unwrap().rounds, 6);
        assert!(computed.report.warnings.no_analyze_stats);
        assert!(!computed.report.warnings.data_too_small);
        assert!(computed.report.sizes.variant >= computed.report.sizes.baseline);

        let work2 = WorkDir::create(&dir).unwrap();
        prepare_copies(&source, &work2, true).unwrap();
        let indexed_by_inputs = Inputs::new(
            "app.db",
            work2.baseline_path(),
            work2.variant_path(),
            "select.sql",
            "index.sql",
            "SELECT id FROM events INDEXED BY idx_user WHERE user_id = 7",
            index_sql,
        );
        let mut idx_err = Vec::new();
        let mut rows2 = RowBuffers::new();
        assert_eq!(
            compute(
                &indexed_by_inputs,
                &mut rows2,
                &work2,
                cancel,
                &mut idx_err,
                &mut cleanup_failed,
            ),
            Err(ExitCode::Rejected)
        );
        assert!(
            String::from_utf8(idx_err)
                .unwrap()
                .contains("names the candidate index 'idx_user' in INDEXED BY")
        );

        let work3 = WorkDir::create(&dir).unwrap();
        prepare_copies(&source, &work3, true).unwrap();
        let mut partial_inputs = Inputs::new(
            "app.db",
            work3.baseline_path(),
            work3.variant_path(),
            "select.sql",
            "index.sql",
            "SELECT id FROM events WHERE status = ?1",
            "CREATE INDEX idx_active ON events(status) WHERE status = 'active';",
        );
        let active_bind = [BindArg {
            number: 1,
            value: BindValue::Text("active".to_string()),
        }];
        partial_inputs.binds = &active_bind;
        let mut rows3 = RowBuffers::new();
        let mut partial_err = Vec::new();
        let partial_computed = compute(
            &partial_inputs,
            &mut rows3,
            &work3,
            cancel,
            &mut partial_err,
            &mut cleanup_failed,
        )
        .unwrap();
        assert_eq!(
            partial_computed
                .report
                .warnings
                .bind_dependent_partial_index
                .as_deref(),
            Some("idx_active")
        );

        work.remove().unwrap();
        work2.remove().unwrap();
        work3.remove().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_reports_incomparable_and_small_data_and_cancellation() {
        let _guard = test_lock();
        let dir = unique_dir("edge");
        let source = dir.join("small.db");
        create_test_database(
            &source,
            "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'a'), (2, 'b');",
        )
        .unwrap();

        let work = WorkDir::create(&dir).unwrap();
        prepare_copies(&source, &work, true).unwrap();
        let inputs = Inputs::new(
            "small.db",
            work.baseline_path(),
            work.variant_path(),
            "select.sql",
            "index.sql",
            "SELECT a, random() FROM t WHERE a = 1",
            "CREATE INDEX idx_a ON t(a);",
        );
        let cancel_flag = AtomicBool::new(false);
        let cancel = Cancellation::new(&cancel_flag, None);
        let mut rows = RowBuffers::new();
        let mut stderr = Vec::new();
        let mut cleanup_failed = false;

        let computed = compute(
            &inputs,
            &mut rows,
            &work,
            cancel,
            &mut stderr,
            &mut cleanup_failed,
        )
        .unwrap();
        assert_eq!(computed.outcome.state, ResultState::Incomparable);
        assert_eq!(computed.report.judgement.verdict, Verdict::NotJudged);
        assert!(computed.report.timing.is_none());
        assert!(computed.report.warnings.data_too_small);
        assert!(computed.report.warnings.small_data.is_some());
        assert_eq!(
            computed.report.warnings.small_data.as_ref().unwrap().rows,
            2
        );

        let term_flag = AtomicBool::new(true);
        let term_sig = AtomicU8::new(CancelSignal::Term as u8);
        let term_cancel = Cancellation::new(&term_flag, Some(&term_sig));
        let mut term_err = Vec::new();
        let mut rows_term = RowBuffers::new();
        assert_eq!(
            compute(
                &inputs,
                &mut rows_term,
                &work,
                term_cancel,
                &mut term_err,
                &mut cleanup_failed,
            ),
            Err(ExitCode::Terminated)
        );
        assert_eq!(
            String::from_utf8(term_err).unwrap(),
            "error: interrupted by SIGTERM\n"
        );

        work.remove().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swapped_file_hints_and_bind_detail_messages_match_zig() {
        let _guard = test_lock();
        let dir = unique_dir("hints");
        let source = dir.join("app.db");
        create_test_database(&source, "CREATE TABLE t(a INTEGER, b TEXT);").unwrap();

        let mut stderr = Vec::new();
        let mut cleanup_failed = false;
        let mut session = QuerySession::new();
        assert_eq!(
            session.open(
                &source,
                "CREATE INDEX idx_a ON t(a)",
                &[],
                Side::Baseline,
                "SELECT a FROM t",
                &mut stderr,
            ),
            Err(ExitCode::Rejected)
        );
        assert!(
            String::from_utf8(stderr)
                .unwrap()
                .contains("hint: the SELECT and CREATE INDEX files may be swapped")
        );
        session.close(Side::Baseline, &mut Vec::new(), &mut cleanup_failed);

        let mut idx_err = Vec::new();
        let mut session2 = QuerySession::new();
        session2
            .open(
                &source,
                "SELECT a FROM t",
                &[],
                Side::Baseline,
                "SELECT a FROM t",
                &mut idx_err,
            )
            .unwrap();
        assert!(!session2.check_create_index("SELECT a FROM t", &mut idx_err));
        assert!(
            String::from_utf8(idx_err)
                .unwrap()
                .contains("hint: the SELECT and CREATE INDEX files may be swapped")
        );
        session2.close(Side::Baseline, &mut Vec::new(), &mut cleanup_failed);

        assert_eq!(
            super::bind_detail(crate::engine::db::BindError::MissingBindNumber, &[], 2),
            "the SELECT has 2 parameters but no --bind was given; add one per parameter, e.g. --bind 1:int:1234"
        );
        assert_eq!(
            super::bind_detail(
                crate::engine::db::BindError::MissingBindNumber,
                &[BindArg {
                    number: 1,
                    value: BindValue::Int(1)
                }],
                3
            ),
            "the SELECT has 3 parameters but --bind is missing parameter 2 and 1 more; add one per parameter, e.g. --bind 2:int:1234"
        );
        assert_eq!(
            super::bind_detail(
                crate::engine::db::BindError::DuplicateBindNumber,
                &[
                    BindArg {
                        number: 1,
                        value: BindValue::Int(1)
                    },
                    BindArg {
                        number: 1,
                        value: BindValue::Int(2)
                    }
                ],
                2
            ),
            "bind number 1 is given more than once; give each parameter once, e.g. --bind 1:int:1234"
        );
        assert_eq!(
            super::bind_detail(
                crate::engine::db::BindError::ParameterCountMismatch,
                &[BindArg {
                    number: 1,
                    value: BindValue::Int(1)
                }],
                0
            ),
            "the SELECT has no parameters but --bind was given; remove the --bind values"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
