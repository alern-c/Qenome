use std::path::Path;

use crate::engine::db::{
    BindArg, BindError, CheckError, CloseError, Clues, Counters, Db, ExplainPlanError, OpenError,
    Plan, Statement, StepControl, StepError, bind_all,
};
use crate::engine::result::{Budget, RowCollector};
use crate::sqlite::sqlite3_bind_parameter_count;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Execution {
    pub rows: u64,
    pub counters: Counters,
    pub changes: u64,
    pub total_changes: u64,
}

pub struct Runner {
    statement: Option<Statement>,
    database: Option<Db>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub const fn new() -> Self {
        Self {
            statement: None,
            database: None,
        }
    }

    pub fn open(&mut self, path: &Path) -> Result<(), OpenError> {
        self.finalize();
        self.database = Some(Db::open_writable(path)?);
        Ok(())
    }

    pub fn prepare(&mut self, sql: &str) -> Result<(), CheckError> {
        self.finalize();
        let db = self.database.as_mut().ok_or(CheckError::StatementInvalid)?;
        self.statement = Some(db.prepare_write(sql)?);
        Ok(())
    }

    pub fn bind(&mut self, binds: &[BindArg]) -> Result<(), BindError> {
        let stmt = self.statement.as_mut().ok_or(BindError::BindFailed)?;
        bind_all(stmt, binds)
    }

    pub fn bind_parameter_count(&self) -> i32 {
        let Some(stmt) = self.statement.as_ref() else {
            return 0;
        };
        unsafe { sqlite3_bind_parameter_count(stmt.as_ptr()) }
    }

    pub fn plan(
        &mut self,
        sql: &str,
        binds: &[BindArg],
        control: &mut StepControl<'_>,
    ) -> Result<Plan, ExplainPlanError> {
        let db = self
            .database
            .as_mut()
            .ok_or(ExplainPlanError::ExplainFailed)?;
        db.explain_dml(sql, binds, control)
    }

    pub fn execute(
        &mut self,
        control: &mut StepControl<'_>,
        rows_out: Option<(&mut RowCollector, &mut Budget)>,
    ) -> Result<Execution, StepError> {
        let Some(db) = self.database.as_mut() else {
            return Err(StepError::StepFailed);
        };
        let Some(stmt) = self.statement.as_mut() else {
            return Err(StepError::StepFailed);
        };
        stmt.reset()?;
        db.begin_write(control)?;

        let total_before = db.total_changes();
        let rows = match db.step_dml(stmt, control, rows_out) {
            Ok(rows) => rows,
            Err(err) => {
                let _ = db.rollback_write();
                return Err(err);
            }
        };
        let counters = stmt.take_counters();
        let changes = db.changes();
        let total_after = db.total_changes();

        db.rollback_write()?;
        Ok(Execution {
            rows,
            counters,
            changes,
            total_changes: total_after.saturating_sub(total_before),
        })
    }

    pub fn column_count(&self) -> i32 {
        self.statement.as_ref().map_or(0, Statement::column_count)
    }

    pub fn clues(&self) -> Clues {
        self.database
            .as_ref()
            .map_or_else(Clues::default, Db::clues)
    }

    pub fn message(&self) -> String {
        self.database.as_ref().map_or_else(String::new, Db::message)
    }

    pub fn error_code(&self) -> i32 {
        self.database
            .as_ref()
            .map_or(crate::sqlite::SQLITE_OK, Db::error_code)
    }

    pub fn database_mut(&mut self) -> Option<&mut Db> {
        self.database.as_mut()
    }

    pub fn finalize(&mut self) {
        self.statement = None;
    }

    pub fn close(&mut self) -> Result<(), CloseError> {
        self.finalize();
        if let Some(db) = self.database.take() {
            db.close()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use super::Runner;
    use crate::engine::db::{StepControl, StepError, create_test_database};
    use crate::engine::result::{Budget, RowCollector};
    use crate::sqlite::test_lock;

    #[test]
    fn runner_without_open_database_rejects_execution() {
        let mut runner = Runner::new();
        let cancel = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel);
        assert_eq!(
            runner.execute(&mut control, None),
            Err(StepError::StepFailed)
        );
        runner.close().unwrap();
    }

    #[test]
    fn write_execution_rolls_back_and_captures_returning_and_changes() {
        let _guard = test_lock();
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_root = fs::canonicalize(std::env::temp_dir()).unwrap();
        let db_path = temp_root.join(format!(
            "qenome-write-runner-{}-{id}.db",
            std::process::id()
        ));
        create_test_database(
            &db_path,
            "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO items VALUES (1, 'a'), (2, 'b');",
        )
        .unwrap();

        let mut runner = Runner::new();
        runner.open(&db_path).unwrap();
        runner
            .prepare("UPDATE items SET name = 'z' WHERE id = 1 RETURNING id, name")
            .unwrap();
        let cancel = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel);
        let mut budget = Budget::default();
        let mut rows = RowCollector::new();

        let exec = runner
            .execute(&mut control, Some((&mut rows, &mut budget)))
            .unwrap();
        assert_eq!(exec.rows, 1);
        assert_eq!(exec.changes, 1);
        assert_eq!(exec.total_changes, 1);

        let exec2 = runner.execute(&mut control, None).unwrap();
        assert_eq!(exec2.changes, 1);
        runner.close().unwrap();
        let _ = fs::remove_file(&db_path);
    }
}
