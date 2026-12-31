use crate::compare::warnings::bare_scan;
use crate::engine::db::{BindArg, BindValue, Db, Plan};
use crate::sql::lint::{Bound, PlanCheck, lint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlWarning {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: &'static str,
    pub line: u32,
    pub column: u32,
    pub plan_checked: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SqlWarningInputs<'a> {
    pub sql: &'a str,
    pub plan: Option<&'a Plan>,
    pub binds: &'a [BindArg],
    pub enabled: bool,
    pub ignored: &'a [&'a str],
}

impl<'a> SqlWarningInputs<'a> {
    pub fn new(sql: &'a str) -> Self {
        Self {
            sql,
            plan: None,
            binds: &[],
            enabled: true,
            ignored: &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

pub fn collect(inputs: SqlWarningInputs<'_>) -> Vec<SqlWarning> {
    if !inputs.enabled {
        return Vec::new();
    }
    let bounds = bound_values(inputs.binds);
    let findings = lint(inputs.sql, &bounds);
    let mut warnings = Vec::new();
    let mut cursor = Cursor::new(inputs.sql);
    for finding in findings {
        if ignored_code(inputs.ignored, finding.code) {
            continue;
        }
        let mut plan_checked = false;
        match finding.plan_check {
            PlanCheck::None => {}
            PlanCheck::IndexOnTable => {
                let Some(table) = finding.table else {
                    continue;
                };
                if let Some(plan) = inputs.plan {
                    if uses_index(plan, table) {
                        continue;
                    }
                    plan_checked = true;
                }
            }
            PlanCheck::FullScanOfTable => {
                let Some(table) = finding.table else {
                    continue;
                };
                let Some(plan) = inputs.plan else {
                    continue;
                };
                if !full_scan(plan, table) {
                    continue;
                }
                plan_checked = true;
            }
        }
        let at = cursor.at(finding.offset);
        warnings.push(SqlWarning {
            code: finding.code,
            severity: finding.severity,
            message: finding.message,
            line: at.line,
            column: at.column,
            plan_checked,
        });
    }
    warnings
}

pub fn collect_for_query(
    database: &mut Db,
    sql: &str,
    binds: &[BindArg],
    enabled: bool,
    ignored: &[&str],
) -> Vec<SqlWarning> {
    if !enabled {
        return Vec::new();
    }
    let plan = database.explain_plan(sql, binds, None).ok();
    collect(SqlWarningInputs {
        sql,
        plan: plan.as_ref(),
        binds,
        enabled: true,
        ignored,
    })
}

fn bound_values<'a>(binds: &'a [BindArg]) -> Vec<Bound<'a>> {
    binds
        .iter()
        .map(|bind| match &bind.value {
            BindValue::Text(text) => Bound {
                parameter: bind.number,
                text: Some(text.as_str()),
                int: None,
            },
            BindValue::Int(value) => Bound {
                parameter: bind.number,
                text: None,
                int: Some(*value),
            },
            BindValue::Real(_) | BindValue::Null => Bound {
                parameter: bind.number,
                text: None,
                int: None,
            },
        })
        .collect()
}

fn ignored_code(ignored: &[&str], code_str: &str) -> bool {
    ignored.contains(&code_str)
}

pub fn position(sql: &str, offset: usize) -> Position {
    let mut cursor = Cursor::new(sql);
    cursor.at(offset)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    index: usize,
    line: u32,
    line_start: usize,
}

impl<'a> Cursor<'a> {
    fn new(sql: &'a str) -> Self {
        Self {
            bytes: sql.as_bytes(),
            index: 0,
            line: 1,
            line_start: 0,
        }
    }

    fn at(&mut self, offset: usize) -> Position {
        let target = offset.min(self.bytes.len());
        if target < self.index {
            self.index = 0;
            self.line = 1;
            self.line_start = 0;
        }
        while self.index < target {
            if self.bytes[self.index] == b'\n' {
                self.line += 1;
                self.line_start = self.index + 1;
            }
            self.index += 1;
        }
        Position {
            line: self.line,
            column: (target - self.line_start + 1) as u32,
        }
    }
}

pub fn uses_index(plan: &Plan, table: &str) -> bool {
    for row in &plan.rows {
        let detail = row.detail.as_str();
        let Some(rest) = detail
            .strip_prefix("SEARCH ")
            .or_else(|| detail.strip_prefix("SCAN "))
        else {
            continue;
        };
        let Some(separator) = rest.find(" USING ") else {
            continue;
        };
        if !rest[..separator].eq_ignore_ascii_case(table) {
            continue;
        }
        let usage = &rest[separator + " USING ".len()..];
        if usage.starts_with("AUTOMATIC ") {
            continue;
        }
        if usage.contains("INDEX ") {
            return true;
        }
    }
    false
}

pub fn full_scan(plan: &Plan, table: &str) -> bool {
    plan.rows.iter().any(|row| bare_scan(&row.detail, table))
}

#[cfg(test)]
mod tests {
    use crate::contract::code;
    use crate::engine::db::{BindArg, BindValue, Plan, PlanKind, PlanLabel, PlanRow};

    use super::{SqlWarningInputs, collect, position};

    fn plan(details: &[&str]) -> Plan {
        Plan {
            rows: details
                .iter()
                .map(|detail| {
                    let kind = if detail.starts_with("SEARCH ") {
                        PlanKind::Search
                    } else {
                        PlanKind::Scan
                    };
                    PlanRow {
                        id: 2,
                        parent: 0,
                        label: PlanLabel {
                            kind,
                            covering: false,
                            automatic: false,
                        },
                        detail: (*detail).to_string(),
                    }
                })
                .collect(),
        }
    }

    #[test]
    fn position_counts_lines_and_bytes_from_one() {
        let p0 = position("SELECT 1", 0);
        assert_eq!((p0.line, p0.column), (1, 1));
        let p1 = position("SELECT id\nFROM t\nWHERE lower(email) = ?", 24);
        assert_eq!((p1.line, p1.column), (3, 8));
        let p2 = position("SELECT id\n", 10);
        assert_eq!((p2.line, p2.column), (2, 1));
    }

    #[test]
    fn plan_check_keeps_function_on_column_unless_table_uses_index() {
        let sql = "SELECT id FROM t WHERE lower(email) = ?";
        let scan = plan(&["SCAN t"]);
        let kept = collect(SqlWarningInputs {
            plan: Some(&scan),
            ..SqlWarningInputs::new(sql)
        });
        assert_eq!(kept.len(), 1);
        assert!(kept[0].plan_checked);

        let index = plan(&["SEARCH t USING INDEX ix_lower (lower(email)=?)"]);
        assert!(
            collect(SqlWarningInputs {
                plan: Some(&index),
                ..SqlWarningInputs::new(sql)
            })
            .is_empty()
        );

        let covering = plan(&["SCAN t USING COVERING INDEX ix_lower"]);
        assert!(
            collect(SqlWarningInputs {
                plan: Some(&covering),
                ..SqlWarningInputs::new(sql)
            })
            .is_empty()
        );

        let primary = plan(&["SEARCH t USING INTEGER PRIMARY KEY (rowid=?)"]);
        assert_eq!(
            collect(SqlWarningInputs {
                plan: Some(&primary),
                ..SqlWarningInputs::new(sql)
            })
            .len(),
            1
        );

        let automatic = plan(&["SEARCH t USING AUTOMATIC COVERING INDEX (id=?)"]);
        assert_eq!(
            collect(SqlWarningInputs {
                plan: Some(&automatic),
                ..SqlWarningInputs::new(sql)
            })
            .len(),
            1
        );

        let other = plan(&["SEARCH u USING INDEX ix_email (email=?)"]);
        assert_eq!(
            collect(SqlWarningInputs {
                plan: Some(&other),
                ..SqlWarningInputs::new(sql)
            })
            .len(),
            1
        );

        let without_plan = collect(SqlWarningInputs::new(sql));
        assert_eq!(without_plan.len(), 1);
        assert!(!without_plan[0].plan_checked);
    }

    #[test]
    fn or_finding_requires_full_scan_of_table() {
        let sql = "SELECT id FROM t WHERE a = 1 OR b = 2";
        let scan = plan(&["SCAN t"]);
        let kept = collect(SqlWarningInputs {
            plan: Some(&scan),
            ..SqlWarningInputs::new(sql)
        });
        assert_eq!(kept.len(), 1);
        assert!(kept[0].plan_checked);

        for details in [
            &["SCAN t USING COVERING INDEX ix_a"][..],
            &["SEARCH t USING INDEX ix_a (a=?)"][..],
            &["SCAN u"][..],
        ] {
            let p = plan(details);
            assert!(
                collect(SqlWarningInputs {
                    plan: Some(&p),
                    ..SqlWarningInputs::new(sql)
                })
                .is_empty()
            );
        }
        assert!(collect(SqlWarningInputs::new(sql)).is_empty());
    }

    #[test]
    fn flags_and_binds_control_collected_warnings() {
        let sql = "SELECT * FROM t WHERE a = 1 OR b = 2";
        let scan = plan(&["SCAN t"]);
        assert_eq!(
            collect(SqlWarningInputs {
                plan: Some(&scan),
                ..SqlWarningInputs::new(sql)
            })
            .len(),
            2
        );
        assert!(
            collect(SqlWarningInputs {
                plan: Some(&scan),
                enabled: false,
                ..SqlWarningInputs::new(sql)
            })
            .is_empty()
        );
        let ignored = collect(SqlWarningInputs {
            plan: Some(&scan),
            ignored: &[code::SELECT_STAR],
            ..SqlWarningInputs::new(sql)
        });
        assert_eq!(ignored.len(), 1);
        assert_eq!(ignored[0].code, code::OR_ACROSS_COLUMNS);

        let binds = [BindArg {
            number: 1,
            value: BindValue::Text("%x".to_string()),
        }];
        let found = collect(SqlWarningInputs {
            binds: &binds,
            ..SqlWarningInputs::new("SELECT id FROM t WHERE name LIKE ?")
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, code::LEADING_WILDCARD_LIKE);
        assert_eq!(found[0].line, 1);
        assert_eq!(found[0].column, 34);
    }

    #[test]
    fn collect_for_query_uses_real_sqlite_plan_for_expression_index_and_or() {
        let _guard = crate::sqlite::test_lock();
        let pid = std::process::id();
        let plain_path = std::env::temp_dir().join(format!("qenome-rust-sqlw-plain-{pid}.db"));
        let indexed_path = std::env::temp_dir().join(format!("qenome-rust-sqlw-idx-{pid}.db"));
        crate::engine::db::create_test_database(
            &plain_path,
            "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);",
        )
        .unwrap();
        crate::engine::db::create_test_database(
            &indexed_path,
            "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);\
             CREATE INDEX idx_lower ON t(lower(b));\
             CREATE INDEX idx_a ON t(a);\
             CREATE INDEX idx_b ON t(b);",
        )
        .unwrap();

        let bind = [BindArg {
            number: 1,
            value: BindValue::Text("x".to_string()),
        }];
        let mut plain_db = crate::engine::db::Db::open_read_only(&plain_path).unwrap();
        let kept_fn = super::collect_for_query(
            &mut plain_db,
            "SELECT id FROM t WHERE lower(b) = ?",
            &bind,
            true,
            &[],
        );
        assert_eq!(kept_fn.len(), 1);
        assert_eq!(kept_fn[0].code, code::FUNCTION_ON_COLUMN);
        assert!(kept_fn[0].plan_checked);

        let kept_or = super::collect_for_query(
            &mut plain_db,
            "SELECT id FROM t WHERE a = 1 OR b = 'x'",
            &[],
            true,
            &[],
        );
        assert_eq!(kept_or.len(), 1);
        assert_eq!(kept_or[0].code, code::OR_ACROSS_COLUMNS);
        plain_db.close().unwrap();

        let mut indexed_db = crate::engine::db::Db::open_read_only(&indexed_path).unwrap();
        assert!(
            super::collect_for_query(
                &mut indexed_db,
                "SELECT id FROM t WHERE lower(b) = ?",
                &bind,
                true,
                &[],
            )
            .is_empty()
        );
        assert!(
            super::collect_for_query(
                &mut indexed_db,
                "SELECT id FROM t WHERE a = 1 OR b = 'x'",
                &[],
                true,
                &[],
            )
            .is_empty()
        );
        indexed_db.close().unwrap();

        let _ = std::fs::remove_file(&plain_path);
        let _ = std::fs::remove_file(&indexed_path);
    }
}
