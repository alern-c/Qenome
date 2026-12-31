use crate::engine::db::{Db, Mode, StepControl, StepError, column_text, column_text_opt};
use crate::sqlite::{
    SQLITE_DONE, SQLITE_ROW, sqlite3_column_int64, sqlite3_progress_handler, sqlite3_step,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexOrigin {
    Created,
    UniqueConstraint,
    PrimaryKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexColumn {
    pub name: String,
    pub collation: String,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub table: String,
    pub origin: IndexOrigin,
    pub unique: bool,
    pub partial: bool,
    pub unreadable: bool,
    pub columns: Vec<IndexColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowidPrimaryKey {
    pub table: String,
    pub column: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexCatalog {
    pub indexes: Vec<IndexInfo>,
    pub rowid_primary_keys: Vec<RowidPrimaryKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexCatalogError {
    Step(StepError),
    CatalogFailed,
}

const CATALOG_TABLES: &str = "SELECT name FROM main.sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name";

impl Db {
    pub fn read_index_catalog(
        &mut self,
        control: &mut StepControl<'_>,
    ) -> Result<IndexCatalog, IndexCatalogError> {
        let previous = self.state.enter_mode(Mode::Internal);
        let saved_clues = self.state.clues;
        let outcome = self.read_index_catalog_inner(control);
        self.state.mode = previous;
        self.state.clues = saved_clues;
        outcome
    }

    fn read_index_catalog_inner(
        &mut self,
        control: &mut StepControl<'_>,
    ) -> Result<IndexCatalog, IndexCatalogError> {
        let mut tables = Vec::new();
        {
            let stmt = self
                .prepare_single(CATALOG_TABLES)
                .map_err(|_| IndexCatalogError::CatalogFailed)?
                .ok_or(IndexCatalogError::CatalogFailed)?;
            self.step_with_progress(control, || {
                loop {
                    match unsafe { sqlite3_step(stmt.as_ptr()) } {
                        SQLITE_ROW => {
                            if let Some(name) = column_text_opt(stmt.as_ptr(), 0) {
                                tables.push(name);
                            }
                        }
                        SQLITE_DONE => return Ok(()),
                        rc => return Err(rc),
                    }
                }
            })?;
        }

        let mut indexes = Vec::new();
        let mut rowid_primary_keys = Vec::new();
        for table in &tables {
            let mut has_primary_key_index = false;
            let list_sql = catalog_pragma("PRAGMA main.index_list", table);
            let mut pending = Vec::new();
            {
                let stmt = self
                    .prepare_single(&list_sql)
                    .map_err(|_| IndexCatalogError::CatalogFailed)?
                    .ok_or(IndexCatalogError::CatalogFailed)?;
                if stmt.column_count() < 5 {
                    return Err(IndexCatalogError::CatalogFailed);
                }
                self.step_with_progress(control, || {
                    loop {
                        match unsafe { sqlite3_step(stmt.as_ptr()) } {
                            SQLITE_ROW => {
                                let Some(name) = column_text_opt(stmt.as_ptr(), 1) else {
                                    continue;
                                };
                                let origin_text = column_text(stmt.as_ptr(), 3);
                                let origin = match origin_text.as_str() {
                                    "pk" => IndexOrigin::PrimaryKey,
                                    "u" => IndexOrigin::UniqueConstraint,
                                    _ => IndexOrigin::Created,
                                };
                                if origin == IndexOrigin::PrimaryKey {
                                    has_primary_key_index = true;
                                }
                                let unique = unsafe { sqlite3_column_int64(stmt.as_ptr(), 2) } != 0;
                                let partial =
                                    unsafe { sqlite3_column_int64(stmt.as_ptr(), 4) } != 0;
                                pending.push((name, origin, unique, partial));
                            }
                            SQLITE_DONE => return Ok(()),
                            rc => return Err(rc),
                        }
                    }
                })?;
            }

            for (name, origin, unique, partial) in pending {
                let info = self.read_index_info(table, name, origin, unique, partial, control)?;
                indexes.push(info);
            }

            if has_primary_key_index {
                continue;
            }
            let table_info_sql = catalog_pragma("PRAGMA main.table_info", table);
            let stmt = self
                .prepare_single(&table_info_sql)
                .map_err(|_| IndexCatalogError::CatalogFailed)?
                .ok_or(IndexCatalogError::CatalogFailed)?;
            if stmt.column_count() < 6 {
                return Err(IndexCatalogError::CatalogFailed);
            }
            self.step_with_progress(control, || {
                loop {
                    match unsafe { sqlite3_step(stmt.as_ptr()) } {
                        SQLITE_ROW => {
                            if unsafe { sqlite3_column_int64(stmt.as_ptr(), 5) } != 1 {
                                continue;
                            }
                            if !column_text(stmt.as_ptr(), 2).eq_ignore_ascii_case("INTEGER") {
                                continue;
                            }
                            rowid_primary_keys.push(RowidPrimaryKey {
                                table: table.clone(),
                                column: column_text(stmt.as_ptr(), 1),
                            });
                            return Ok(());
                        }
                        SQLITE_DONE => return Ok(()),
                        rc => return Err(rc),
                    }
                }
            })?;
        }

        Ok(IndexCatalog {
            indexes,
            rowid_primary_keys,
        })
    }

    fn read_index_info(
        &mut self,
        table: &str,
        name: String,
        origin: IndexOrigin,
        unique: bool,
        partial: bool,
        control: &mut StepControl<'_>,
    ) -> Result<IndexInfo, IndexCatalogError> {
        let xinfo_sql = catalog_pragma("PRAGMA main.index_xinfo", &name);
        let stmt = self
            .prepare_single(&xinfo_sql)
            .map_err(|_| IndexCatalogError::CatalogFailed)?
            .ok_or(IndexCatalogError::CatalogFailed)?;
        let mut columns = Vec::new();
        let mut unreadable = false;
        if stmt.column_count() >= 6 {
            self.step_with_progress(control, || {
                loop {
                    match unsafe { sqlite3_step(stmt.as_ptr()) } {
                        SQLITE_ROW => {
                            if unsafe { sqlite3_column_int64(stmt.as_ptr(), 5) } == 0 {
                                continue;
                            }
                            let key_name = match column_text_opt(stmt.as_ptr(), 2) {
                                Some(text) => text,
                                None => {
                                    unreadable = true;
                                    "<expression>".to_string()
                                }
                            };
                            let collation = column_text_opt(stmt.as_ptr(), 4).unwrap_or_default();
                            let descending = unsafe { sqlite3_column_int64(stmt.as_ptr(), 3) } != 0;
                            columns.push(IndexColumn {
                                name: key_name,
                                collation,
                                descending,
                            });
                        }
                        SQLITE_DONE => return Ok(()),
                        rc => return Err(rc),
                    }
                }
            })?;
        } else {
            unreadable = true;
        }
        Ok(IndexInfo {
            name,
            table: table.to_string(),
            origin,
            unique,
            partial,
            unreadable,
            columns,
        })
    }

    fn step_with_progress<F>(
        &self,
        control: &mut StepControl<'_>,
        mut body: F,
    ) -> Result<(), IndexCatalogError>
    where
        F: FnMut() -> Result<(), std::ffi::c_int>,
    {
        control.start();
        let conn = self.connection();
        unsafe {
            sqlite3_progress_handler(
                conn,
                1000,
                Some(catalog_progress),
                (control as *mut StepControl<'_>).cast::<std::ffi::c_void>(),
            );
        }
        let result = body();
        unsafe {
            sqlite3_progress_handler(conn, 0, None, std::ptr::null_mut());
        }
        match result {
            Ok(()) => Ok(()),
            Err(rc) => Err(IndexCatalogError::Step(
                if rc == crate::sqlite::SQLITE_INTERRUPT {
                    control.start_check_error()
                } else {
                    StepError::StepFailed
                },
            )),
        }
    }
}

unsafe extern "C" fn catalog_progress(user_data: *mut std::ffi::c_void) -> std::ffi::c_int {
    if user_data.is_null() {
        return 0;
    }
    let control = unsafe { &mut *user_data.cast::<StepControl<'_>>() };
    std::ffi::c_int::from(control.check_stop())
}

fn catalog_pragma(prefix: &str, name: &str) -> String {
    let mut sql = String::with_capacity(prefix.len() + name.len() + 6);
    sql.push_str(prefix);
    sql.push_str("(\"");
    for ch in name.chars() {
        sql.push(ch);
        if ch == '"' {
            sql.push('"');
        }
    }
    sql.push_str("\")");
    sql
}
