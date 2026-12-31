use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::args::{file_error_message, parse_bind, read_sql_file};
use crate::engine::db::BindArg;
use crate::suggest::LABEL_PREFIX;

pub const MAX_ENTRIES: usize = 100;
pub const MAX_WRITES: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestQuery {
    pub label: String,
    pub path: PathBuf,
    pub sql: String,
    pub binds: Vec<BindArg>,
    pub executions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestCandidate {
    pub label: String,
    pub path: PathBuf,
    pub sql: String,
    pub suggested: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestWrite {
    pub label: String,
    pub path: PathBuf,
    pub sql: String,
    pub binds: Vec<BindArg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedSmallTable {
    pub table: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedManifest {
    pub queries: Vec<ManifestQuery>,
    pub candidates: Vec<ManifestCandidate>,
    pub writes: Vec<ManifestWrite>,
    pub allow_small_tables: Vec<AllowedSmallTable>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadOptions {
    pub suggest: bool,
    pub migration: bool,
    pub audit: bool,
    pub rank: bool,
}

pub fn load_manifest(path: &Path, options: LoadOptions) -> Result<LoadedManifest, String> {
    let display = path.to_string_lossy();
    let data = read_sql_file(path).map_err(|err| {
        format!(
            "cannot read the manifest '{display}': {}",
            file_error_message(&err)
        )
    })?;

    let root_value: Value = serde_json::from_str(&data)
        .map_err(|_| format!("the manifest '{display}' is not valid: it is not valid JSON"))?;
    let Some(root) = root_value.as_object() else {
        return Err(format!(
            "the manifest '{display}' is not valid: it must be a JSON object"
        ));
    };

    for key in root.keys() {
        if !matches!(
            key.as_str(),
            "queries" | "candidates" | "writes" | "allow_small_tables"
        ) {
            return Err(format!(
                "the manifest '{display}' is not valid: unknown top-level key '{key}'"
            ));
        }
    }

    let manifest_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let Some(queries_value) = root.get("queries") else {
        return Err(format!(
            "the manifest '{display}' is not valid: it must have the key queries"
        ));
    };
    let Some(query_values) = queries_value.as_array() else {
        return Err(format!(
            "the manifest '{display}' is not valid: queries must be an array"
        ));
    };
    if query_values.is_empty() || query_values.len() > MAX_ENTRIES {
        return Err(format!(
            "the manifest '{display}' is not valid: queries must hold 1 to {MAX_ENTRIES} entries"
        ));
    }

    let mut queries = Vec::with_capacity(query_values.len());
    for (index, item) in query_values.iter().enumerate() {
        let pos = index + 1;
        let Some(obj) = item.as_object() else {
            return Err(format!(
                "the manifest '{display}' is not valid: query {pos} must be an object"
            ));
        };
        for key in obj.keys() {
            if !matches!(key.as_str(), "select" | "binds" | "executions") {
                return Err(format!(
                    "the manifest '{display}' is not valid: query {pos} has unknown key '{key}'"
                ));
            }
        }
        let Some(label) = obj.get("select").and_then(Value::as_str) else {
            return Err(format!(
                "the manifest '{display}' is not valid: query {pos} select must be a string"
            ));
        };
        if label.is_empty() || label.as_bytes().contains(&0) {
            return Err(format!(
                "the manifest '{display}' is not valid: query {pos} select must be a non-empty path"
            ));
        }
        if queries.iter().any(|q: &ManifestQuery| q.label == label) {
            return Err(format!(
                "the manifest '{display}' is not valid: the select path '{label}' appears more than once"
            ));
        }
        let binds = parse_manifest_binds(obj.get("binds"), &display, "query", pos)?;
        let executions = match obj.get("executions") {
            None => None,
            Some(raw) => {
                let Some(num) = raw.as_u64() else {
                    return Err(format!(
                        "the manifest '{display}' is not valid: query {pos} executions must be a whole number >= 1"
                    ));
                };
                if num < 1 {
                    return Err(format!(
                        "the manifest '{display}' is not valid: query {pos} executions must be at least 1"
                    ));
                }
                Some(num)
            }
        };
        let resolved = manifest_dir.join(label);
        let sql = read_sql_file(&resolved).map_err(|err| {
            format!(
                "cannot read the SQL file '{}' for query '{label}': {}",
                resolved.display(),
                file_error_message(&err)
            )
        })?;
        queries.push(ManifestQuery {
            label: label.to_string(),
            path: resolved,
            sql,
            binds,
            executions,
        });
    }

    let mut candidates = Vec::new();
    if !options.audit && !options.rank {
        let candidate_values = match root.get("candidates") {
            None => &[][..],
            Some(val) => val.as_array().map(Vec::as_slice).ok_or_else(|| {
                format!("the manifest '{display}' is not valid: candidates must be an array")
            })?,
        };
        if options.migration {
            if !candidate_values.is_empty() {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidates must be omitted or empty with migration"
                ));
            }
        } else if options.suggest {
            if candidate_values.len() > MAX_ENTRIES {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidates must hold 0 to {MAX_ENTRIES} entries"
                ));
            }
        } else if candidate_values.is_empty() || candidate_values.len() > MAX_ENTRIES {
            return Err(format!(
                "the manifest '{display}' is not valid: candidates must hold 1 to {MAX_ENTRIES} entries"
            ));
        }

        for (index, item) in candidate_values.iter().enumerate() {
            let pos = index + 1;
            let Some(obj) = item.as_object() else {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidate {pos} must be an object"
                ));
            };
            if obj.len() != 1 || !obj.contains_key("index_sql") {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidate {pos} must have only index_sql"
                ));
            }
            let Some(label) = obj.get("index_sql").and_then(Value::as_str) else {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidate {pos} index_sql must be a string"
                ));
            };
            if label.is_empty() || label.as_bytes().contains(&0) {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidate {pos} index_sql must be a non-empty path"
                ));
            }
            if options.suggest && label.starts_with(LABEL_PREFIX) {
                return Err(format!(
                    "the manifest '{display}' is not valid: candidate {pos} index_sql must not start with '{LABEL_PREFIX}'"
                ));
            }
            if candidates
                .iter()
                .any(|c: &ManifestCandidate| c.label == label)
            {
                return Err(format!(
                    "the manifest '{display}' is not valid: the index_sql path '{label}' appears more than once"
                ));
            }
            let resolved = manifest_dir.join(label);
            let sql = read_sql_file(&resolved).map_err(|err| {
                format!(
                    "cannot read the SQL file '{}' for candidate '{label}': {}",
                    resolved.display(),
                    file_error_message(&err)
                )
            })?;
            candidates.push(ManifestCandidate {
                label: label.to_string(),
                path: resolved,
                sql,
                suggested: false,
            });
        }
    }

    let mut writes = Vec::new();
    if !options.rank
        && !options.audit
        && let Some(writes_value) = root.get("writes")
    {
        let Some(write_values) = writes_value.as_array() else {
            return Err(format!(
                "the manifest '{display}' is not valid: writes must be an array"
            ));
        };
        if write_values.len() > MAX_WRITES {
            return Err(format!(
                "the manifest '{display}' is not valid: writes must hold at most {MAX_WRITES} entries"
            ));
        }
        for (index, item) in write_values.iter().enumerate() {
            let pos = index + 1;
            let Some(obj) = item.as_object() else {
                return Err(format!(
                    "the manifest '{display}' is not valid: write {pos} must be an object"
                ));
            };
            for key in obj.keys() {
                if !matches!(key.as_str(), "write" | "binds") {
                    return Err(format!(
                        "the manifest '{display}' is not valid: write {pos} has unknown key '{key}'"
                    ));
                }
            }
            let Some(label) = obj.get("write").and_then(Value::as_str) else {
                return Err(format!(
                    "the manifest '{display}' is not valid: write {pos} write must be a string"
                ));
            };
            if label.is_empty() || label.as_bytes().contains(&0) {
                return Err(format!(
                    "the manifest '{display}' is not valid: write {pos} write must be a non-empty path"
                ));
            }
            if writes.iter().any(|w: &ManifestWrite| w.label == label) {
                return Err(format!(
                    "the manifest '{display}' is not valid: the write path '{label}' appears more than once"
                ));
            }
            let binds = parse_manifest_binds(obj.get("binds"), &display, "write", pos)?;
            let resolved = manifest_dir.join(label);
            let sql = read_sql_file(&resolved).map_err(|err| {
                format!(
                    "cannot read the SQL file '{}' for write '{label}': {}",
                    resolved.display(),
                    file_error_message(&err)
                )
            })?;
            writes.push(ManifestWrite {
                label: label.to_string(),
                path: resolved,
                sql,
                binds,
            });
        }
    }

    let mut allow_small_tables = Vec::new();
    if let Some(allowed_val) = root.get("allow_small_tables") {
        let Some(items) = allowed_val.as_array() else {
            return Err(format!(
                "the manifest '{display}' is not valid: allow_small_tables must be an array"
            ));
        };
        for (index, item) in items.iter().enumerate() {
            let pos = index + 1;
            if let Some(table) = item.as_str() {
                if table.is_empty() {
                    return Err(format!(
                        "the manifest '{display}' is not valid: allow_small_tables[{pos}] must not be empty"
                    ));
                }
                allow_small_tables.push(AllowedSmallTable {
                    table: table.to_string(),
                    reason: None,
                });
            } else if let Some(obj) = item.as_object() {
                for key in obj.keys() {
                    if !matches!(key.as_str(), "table" | "reason") {
                        return Err(format!(
                            "the manifest '{display}' is not valid: allow_small_tables[{pos}] has unknown key '{key}'"
                        ));
                    }
                }
                let Some(table) = obj.get("table").and_then(Value::as_str) else {
                    return Err(format!(
                        "the manifest '{display}' is not valid: allow_small_tables[{pos}].table must be a string"
                    ));
                };
                if table.is_empty() {
                    return Err(format!(
                        "the manifest '{display}' is not valid: allow_small_tables[{pos}].table must not be empty"
                    ));
                }
                let reason = match obj.get("reason") {
                    None => None,
                    Some(val) => Some(
                        val.as_str()
                            .ok_or_else(|| {
                                format!(
                                    "the manifest '{display}' is not valid: allow_small_tables[{pos}].reason must be a string"
                                )
                            })?
                            .to_string(),
                    ),
                };
                allow_small_tables.push(AllowedSmallTable {
                    table: table.to_string(),
                    reason,
                });
            } else {
                return Err(format!(
                    "the manifest '{display}' is not valid: allow_small_tables[{pos}] must be a string or object"
                ));
            }
        }
    }

    Ok(LoadedManifest {
        queries,
        candidates,
        writes,
        allow_small_tables,
    })
}

fn parse_manifest_binds(
    raw: Option<&Value>,
    display: &str,
    role: &str,
    pos: usize,
) -> Result<Vec<BindArg>, String> {
    let Some(binds_value) = raw else {
        return Ok(Vec::new());
    };
    let Some(bind_values) = binds_value.as_array() else {
        return Err(format!(
            "the manifest '{display}' is not valid: {role} {pos} binds must be an array"
        ));
    };
    let mut binds = Vec::with_capacity(bind_values.len());
    for (bind_index, item) in bind_values.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(format!(
                "the manifest '{display}' is not valid: {role} {pos} bind {} must be a string",
                bind_index + 1
            ));
        };
        if text.as_bytes().contains(&0) {
            return Err(format!(
                "the manifest '{display}' is not valid: {role} {pos} bind {} contains a NUL byte",
                bind_index + 1
            ));
        }
        let parsed = parse_bind(text).map_err(|msg| {
            format!(
                "the manifest '{display}' is not valid: {role} {pos} bind {}: {msg}",
                bind_index + 1
            )
        })?;
        binds.push(parsed);
    }
    Ok(binds)
}
