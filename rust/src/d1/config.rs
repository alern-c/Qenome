use serde_json::Value;

pub const DEFAULT_MIGRATIONS_DIR: &str = "migrations";
pub const DEFAULT_MIGRATIONS_TABLE: &str = "d1_migrations";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub binding: Option<String>,
    pub database_id: Option<String>,
    pub preview_database_id: Option<String>,
    pub migrations_dir: Option<String>,
    pub migrations_table: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parse {
    Entries(Vec<Entry>),
    Invalid(String),
}

pub fn parse_toml(text: &str) -> Parse {
    let mut entries: Vec<Entry> = Vec::new();
    let mut active: Option<usize> = None;
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (index, raw_line) in body.split('\n').enumerate() {
        let number = index + 1;
        let line = raw_line.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r'));
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let Some(header) = parse_table_header(line) else {
                return invalid_line(number, "the table header is malformed");
            };
            if header.array && header.names.len() == 1 && header.names[0] == "d1_databases" {
                entries.push(Entry::default());
                active = Some(entries.len() - 1);
            } else {
                active = None;
            }
            continue;
        }
        let Some(entry_index) = active else {
            continue;
        };
        let Some(equals) = line.find('=') else {
            return invalid_line(number, "expected key = value");
        };
        let mut key_text = line[..equals].trim_matches(|ch| matches!(ch, ' ' | '\t'));
        let Some(key) = parse_key(&mut key_text) else {
            return invalid_line(number, "the key is malformed");
        };
        if !key_text
            .trim_matches(|ch| matches!(ch, ' ' | '\t'))
            .is_empty()
        {
            return invalid_line(number, "the key is malformed");
        }
        let value_text = &line[equals + 1..];
        let entry = &mut entries[entry_index];
        match key.as_str() {
            "binding" => {
                let Some(value) = parse_toml_value(value_text) else {
                    return invalid_line(number, "binding must be a quoted string");
                };
                entry.binding = Some(value);
            }
            "database_id" => {
                let Some(value) = parse_toml_value(value_text) else {
                    return invalid_line(number, "database_id must be a quoted string");
                };
                entry.database_id = Some(value);
            }
            "preview_database_id" => {
                let Some(value) = parse_toml_value(value_text) else {
                    return invalid_line(number, "preview_database_id must be a quoted string");
                };
                entry.preview_database_id = Some(value);
            }
            "migrations_dir" => {
                let Some(value) = parse_toml_value(value_text) else {
                    return invalid_line(number, "migrations_dir must be a quoted string");
                };
                entry.migrations_dir = Some(value);
            }
            "migrations_table" => {
                let Some(value) = parse_toml_value(value_text) else {
                    return invalid_line(number, "migrations_table must be a quoted string");
                };
                entry.migrations_table = Some(value);
            }
            _ => {}
        }
    }
    Parse::Entries(entries)
}

fn invalid_line(number: usize, reason: &str) -> Parse {
    Parse::Invalid(format!("line {number}: {reason}"))
}

struct TableHeader {
    names: Vec<String>,
    array: bool,
}

fn parse_table_header(line: &str) -> Option<TableHeader> {
    let bytes = line.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let mut index = 1;
    let array = bytes[index] == b'[';
    if array {
        index += 1;
    }
    let start = index;
    let mut quote = 0u8;
    let mut close = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if quote != 0 {
            if byte == b'\\' && quote == b'"' {
                index += 2;
                continue;
            }
            if byte == quote {
                quote = 0;
            }
            index += 1;
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            quote = byte;
            index += 1;
            continue;
        }
        if byte == b']' {
            close = Some(index);
            break;
        }
        index += 1;
    }
    let close_index = close?;
    let inside = &line[start..close_index];
    let mut rest_index = close_index + 1;
    if array {
        if rest_index >= bytes.len() || bytes[rest_index] != b']' {
            return None;
        }
        rest_index += 1;
    }
    let rest = line[rest_index..].trim_matches(|ch| matches!(ch, ' ' | '\t'));
    if !rest.is_empty() && !rest.starts_with('#') {
        return None;
    }
    let names = split_key_path(inside)?;
    if names.is_empty() {
        return None;
    }
    Some(TableHeader { names, array })
}

fn split_key_path(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut rest = text.trim_matches(|ch| matches!(ch, ' ' | '\t'));
    if rest.is_empty() {
        return None;
    }
    loop {
        let part = parse_key(&mut rest)?;
        parts.push(part);
        rest = rest.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix('.')?;
        rest = rest.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return None;
        }
    }
    Some(parts)
}

fn parse_key(rest: &mut &str) -> Option<String> {
    let text = *rest;
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'"' || bytes[0] == b'\'' {
        let quote = bytes[0];
        let mut index = 1;
        while index < bytes.len() {
            if quote == b'"' && bytes[index] == b'\\' {
                index += 2;
                continue;
            }
            if bytes[index] == quote {
                break;
            }
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let raw = &text[..=index];
        *rest = &text[index + 1..];
        return unquote_toml(raw);
    }
    let mut end = 0;
    while end < bytes.len() && is_bare_key_byte(bytes[end]) {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    *rest = &text[end..];
    Some(text[..end].to_string())
}

fn is_bare_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn parse_toml_value(text: &str) -> Option<String> {
    let trimmed = text.trim_matches(|ch| matches!(ch, ' ' | '\t'));
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    if trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''") {
        return None;
    }
    let quote = bytes[0];
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut index = 1;
    while index < bytes.len() {
        if quote == b'"' && bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            break;
        }
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }
    let after = trimmed[index + 1..].trim_matches(|ch| matches!(ch, ' ' | '\t'));
    if !after.is_empty() && !after.starts_with('#') {
        return None;
    }
    unquote_toml(&trimmed[..=index])
}

fn unquote_toml(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if bytes[bytes.len() - 1] != quote {
        return None;
    }
    let inner = &raw[1..raw.len() - 1];
    if quote == b'\'' {
        return Some(inner.to_string());
    }
    let inner_bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut index = 0;
    while index < inner_bytes.len() {
        let byte = inner_bytes[index];
        if byte != b'\\' {
            let ch = inner[index..].chars().next()?;
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        index += 1;
        if index >= inner_bytes.len() {
            return None;
        }
        match inner_bytes[index] {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000C}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' | b'U' => {
                let width = if inner_bytes[index] == b'u' { 4 } else { 8 };
                if index + width >= inner_bytes.len() {
                    return None;
                }
                let digits = &inner[index + 1..index + 1 + width];
                if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                    return None;
                }
                let code = u32::from_str_radix(digits, 16).ok()?;
                let ch = char::from_u32(code)?;
                out.push(ch);
                index += width;
            }
            _ => return None,
        }
        index += 1;
    }
    Some(out)
}

pub fn parse_jsonc(text: &str) -> Parse {
    let cleaned = match strip_jsonc(text) {
        Ok(cleaned) => cleaned,
        Err(reason) => return Parse::Invalid(reason.to_string()),
    };
    let value: Value = match serde_json::from_str(&cleaned) {
        Ok(value) => value,
        Err(err) => return Parse::Invalid(format!("the JSON is invalid ({err})")),
    };
    let Some(object) = value.as_object() else {
        return Parse::Invalid("the top level is not a JSON object".to_string());
    };
    let Some(listed) = object.get("d1_databases") else {
        return Parse::Entries(Vec::new());
    };
    let Some(list) = listed.as_array() else {
        return Parse::Invalid("\"d1_databases\" is not an array".to_string());
    };
    let mut entries = Vec::with_capacity(list.len());
    for (at, item) in list.iter().enumerate() {
        let Some(item_object) = item.as_object() else {
            return Parse::Invalid(format!("d1_databases[{at}] is not an object"));
        };
        let mut entry = Entry::default();
        if let Some(field) = item_object.get("binding") {
            let Some(value_text) = field.as_str() else {
                return Parse::Invalid(format!("d1_databases[{at}].binding is not a string"));
            };
            entry.binding = Some(value_text.to_string());
        }
        if let Some(field) = item_object.get("database_id") {
            let Some(value_text) = field.as_str() else {
                return Parse::Invalid(format!("d1_databases[{at}].database_id is not a string"));
            };
            entry.database_id = Some(value_text.to_string());
        }
        if let Some(field) = item_object.get("preview_database_id") {
            let Some(value_text) = field.as_str() else {
                return Parse::Invalid(format!(
                    "d1_databases[{at}].preview_database_id is not a string"
                ));
            };
            entry.preview_database_id = Some(value_text.to_string());
        }
        if let Some(field) = item_object.get("migrations_dir") {
            let Some(value_text) = field.as_str() else {
                return Parse::Invalid(format!(
                    "d1_databases[{at}].migrations_dir is not a string"
                ));
            };
            entry.migrations_dir = Some(value_text.to_string());
        }
        if let Some(field) = item_object.get("migrations_table") {
            let Some(value_text) = field.as_str() else {
                return Parse::Invalid(format!(
                    "d1_databases[{at}].migrations_table is not a string"
                ));
            };
            entry.migrations_table = Some(value_text.to_string());
        }
        entries.push(entry);
    }
    Parse::Entries(entries)
}

fn strip_jsonc(text: &str) -> Result<String, &'static str> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bytes = body.as_bytes();
    let mut uncommented = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            uncommented.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            uncommented.push(byte);
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < bytes.len() {
            if bytes[index + 1] == b'/' {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            if bytes[index + 1] == b'*' {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    if bytes[index] == b'\n' {
                        uncommented.push(b'\n');
                    }
                    index += 1;
                }
                if index + 1 >= bytes.len() {
                    return Err("the block comment that starts with /* is not closed");
                }
                index += 2;
                continue;
            }
        }
        uncommented.push(byte);
        index += 1;
    }
    let cleaned = strip_trailing_commas(&uncommented);
    String::from_utf8(cleaned).map_err(|_| "the file is not valid UTF-8")
}

fn strip_trailing_commas(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut in_string = false;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        if byte == b'"' {
            in_string = true;
            out.push(byte);
            continue;
        }
        if byte == b',' {
            let mut look = index + 1;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < bytes.len() && (bytes[look] == b'}' || bytes[look] == b']') {
                continue;
            }
        }
        out.push(byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Entry, Parse, parse_jsonc, parse_toml};

    fn entries_of(parsed: Parse) -> Vec<Entry> {
        match parsed {
            Parse::Entries(entries) => entries,
            Parse::Invalid(reason) => panic!("unexpected invalid: {reason}"),
        }
    }

    #[test]
    fn toml_reads_top_level_d1_databases_and_ignores_env_tables() {
        let text = "\
name = \"app\"
# a comment
[[d1_databases]]
binding = \"DB\"
database_name = \"app-db\"
database_id = \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\"

[[d1_databases]]
binding = 'PREVIEW'
preview_database_id = \"11111111-2222-3333-4444-555555555555\"

[[env.production.d1_databases]]
binding = \"DB\"
database_id = \"deadbeef-0000-0000-0000-000000000000\"
";
        let entries = entries_of(parse_toml(text));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].binding.as_deref(), Some("DB"));
        assert_eq!(
            entries[0].database_id.as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(entries[0].preview_database_id, None);
        assert_eq!(entries[1].binding.as_deref(), Some("PREVIEW"));
        assert_eq!(
            entries[1].preview_database_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
    }

    #[test]
    fn toml_keeps_trailing_comment_and_escaped_value() {
        let text = "\
[[d1_databases]]   # the database
binding = \"DB\"     # the binding
database_id = \"aaaa\\u002dbbbb\"
";
        let entries = entries_of(parse_toml(text));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].binding.as_deref(), Some("DB"));
        assert_eq!(entries[0].database_id.as_deref(), Some("aaaa-bbbb"));
    }

    #[test]
    fn toml_rejects_malformed_d1_table() {
        let text = "[[d1_databases]]\nbinding DB\n";
        match parse_toml(text) {
            Parse::Entries(_) => panic!("expected invalid"),
            Parse::Invalid(reason) => assert!(reason.starts_with("line 2:")),
        }
    }

    #[test]
    fn toml_reads_migrations_settings() {
        let text = "\
[[d1_databases]]
binding = \"DB\"
database_id = \"x\"
migrations_dir = \"db/migrations\"
migrations_table = \"app_migrations\"
";
        let entries = entries_of(parse_toml(text));
        assert_eq!(entries[0].migrations_dir.as_deref(), Some("db/migrations"));
        assert_eq!(
            entries[0].migrations_table.as_deref(),
            Some("app_migrations")
        );
    }

    #[test]
    fn toml_rejects_non_string_migrations_setting() {
        let text = "[[d1_databases]]\nbinding = \"DB\"\nmigrations_dir = 3\n";
        match parse_toml(text) {
            Parse::Entries(_) => panic!("expected invalid"),
            Parse::Invalid(reason) => assert!(reason.contains("migrations_dir")),
        }
    }

    #[test]
    fn jsonc_reads_migrations_settings() {
        let text = "\
{
  \"d1_databases\": [
    { \"binding\": \"DB\", \"database_id\": \"x\", \"migrations_dir\": \"db/migrations\", \"migrations_table\": \"app_migrations\" },
  ],
}
";
        let entries = entries_of(parse_jsonc(text));
        assert_eq!(entries[0].migrations_dir.as_deref(), Some("db/migrations"));
        assert_eq!(
            entries[0].migrations_table.as_deref(),
            Some("app_migrations")
        );
    }

    #[test]
    fn jsonc_rejects_non_string_migrations_setting() {
        match parse_jsonc("{\"d1_databases\":[{\"binding\":\"DB\",\"migrations_table\":3}]}") {
            Parse::Entries(_) => panic!("expected invalid"),
            Parse::Invalid(reason) => assert!(reason.contains("migrations_table")),
        }
    }

    #[test]
    fn jsonc_allows_comments_trailing_commas_and_comment_like_strings() {
        let text = "\
{
  // the schema
  \"$schema\": \"node_modules/wrangler/config-schema.json\",
  /* d1 */
  \"name\": \"app\",
  \"url\": \"https://example.com/a//b\",
  \"d1_databases\": [
    {
      \"binding\": \"DB\",
      \"database_name\": \"app-db\",
      \"database_id\": \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\",
    },
    {
      \"binding\": \"PREVIEW\",
      \"preview_database_id\": \"11111111-2222-3333-4444-555555555555\",
    },
  ],
}
";
        let entries = entries_of(parse_jsonc(text));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].binding.as_deref(), Some("DB"));
        assert_eq!(
            entries[0].database_id.as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(entries[1].binding.as_deref(), Some("PREVIEW"));
        assert_eq!(
            entries[1].preview_database_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
    }

    #[test]
    fn jsonc_skips_bom_and_rejects_unterminated_block_comment() {
        let bom = "\u{feff}{\"d1_databases\":[{\"binding\":\"DB\",\"database_id\":\"x\"}]}";
        let entries = entries_of(parse_jsonc(bom));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].binding.as_deref(), Some("DB"));

        match parse_jsonc("{\"d1_databases\":[]} /* open") {
            Parse::Entries(_) => panic!("expected invalid"),
            Parse::Invalid(reason) => assert!(reason.contains("not closed")),
        }
    }

    #[test]
    fn toml_accepts_bom_and_crlf() {
        let text = "\u{feff}[[d1_databases]]\r\nbinding = \"DB\"\r\ndatabase_id = \"x\"\r\n";
        let entries = entries_of(parse_toml(text));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].binding.as_deref(), Some("DB"));
    }

    #[test]
    fn jsonc_rejects_non_object_d1_entry() {
        match parse_jsonc("{\"d1_databases\":[3]}") {
            Parse::Entries(_) => panic!("expected invalid"),
            Parse::Invalid(reason) => assert!(reason.contains("d1_databases[0]")),
        }
    }
}
