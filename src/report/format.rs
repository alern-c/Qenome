use std::fmt::Write as _;

use crate::engine::db::{BindArg, BindValue};
use crate::engine::result::write_text;

pub const LINE_WIDTH: usize = 80;
pub const VALUE_COLUMN: usize = 16;

pub const MEASURE_WARMUP: &str = "1 per copy (the run whose rows were compared, not timed)";
pub const MEASURE_ORDER: &str = "each round: baseline-baseline A/A, then alternating baseline-variant or variant-baseline (ABBA)";
pub const MEASURE_SCOPE: &str = "sqlite3_step from the reset statement to SQLITE_DONE with the interrupt checks; columns are not read; prepare, bind, and the plan read are not timed";
pub const MEASURE_CACHE: &str =
    "warm; each copy reuses its connection and page cache, and its file was just written";
pub const WRITE_MEASURE_WARMUP: &str = "none (every run starts from the same rows)";
pub const WRITE_MEASURE_ORDER: &str = "baseline then variant; every run is rolled back";
pub const WRITE_MEASURE_SCOPE: &str = "sqlite3_step from the reset statement to SQLITE_DONE; rows written includes secondary-index inserts, triggers, and foreign-key cascades, but not secondary-index deletes";
pub const WRITE_MEASURE_CACHE: &str = "warm; each copy reuses its connection and page cache";

pub const D1_CAUTION: &str =
    "the times are measured on this local copy; they do not guarantee the speed on production D1";

pub fn write_d1_version_note(out: &mut String, sqlite_version: &str, d1_sqlite_version: &str) {
    let _ = write!(
        out,
        "SQLite {sqlite_version} here (bundled, runs the comparison) and SQLite {d1_sqlite_version} in D1; plans and times can differ"
    );
}

pub fn write_stats_line(
    out: &mut String,
    key: &str,
    median: u64,
    p25: u64,
    p75: u64,
    min: u64,
    max: u64,
) {
    let _ = write!(
        out,
        "{key}: median={median} p25={p25} p75={p75} min={min} max={max} (median "
    );
    write_duration(out, median);
    out.push_str(")\n");
}

pub fn write_duration(out: &mut String, ns: u64) {
    if ns < 1000 {
        let _ = write!(out, "{ns} ns");
        return;
    }
    let value = ns as f64;
    for (name, unit_ns) in [("us", 1e3_f64), ("ms", 1e6_f64)] {
        let hundredths = (value / unit_ns * 100.0).round();
        if hundredths < 100_000.0 {
            let _ = write!(out, "{:.2} {name}", hundredths / 100.0);
            return;
        }
    }
    let _ = write!(out, "{:.2} s", value / 1e9);
}

pub fn write_label(out: &mut String, label: &str) {
    out.push_str("  ");
    out.push_str(label);
    let used = 2 + label.len();
    write_indent(
        out,
        if used < VALUE_COLUMN {
            VALUE_COLUMN - used
        } else {
            1
        },
    );
}

pub fn write_field(out: &mut String, label: &str, value: &str) {
    write_label(out, label);
    write_wrapped(out, value, VALUE_COLUMN, VALUE_COLUMN);
    out.push('\n');
}

pub fn write_indent(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

pub fn write_wrapped(out: &mut String, text: &str, column: usize, indent: usize) {
    let mut at = column;
    let mut first = true;
    for token in text.split(' ').filter(|part| !part.is_empty()) {
        if !first {
            if at + 1 + token.len() > LINE_WIDTH {
                out.push('\n');
                let hang = if indent + token.len() > LINE_WIDTH && token.len() <= LINE_WIDTH {
                    0
                } else {
                    indent
                };
                write_indent(out, hang);
                at = hang;
            } else {
                out.push(' ');
                at += 1;
            }
        }
        out.push_str(token);
        at += token.len();
        first = false;
    }
}

pub fn word<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

pub fn write_cell(out: &mut String, text: &str, width: usize) {
    out.push_str(text);
    if text.len() < width {
        write_indent(out, width - text.len());
    }
}

pub fn write_count(out: &mut String, value: u128) {
    let digits = value.to_string();
    let bytes = digits.as_bytes();
    for (at, &digit) in bytes.iter().enumerate() {
        if at != 0 && (bytes.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit as char);
    }
}

pub fn write_signed(out: &mut String, value: i128) {
    if value > 0 {
        out.push('+');
    } else if value < 0 {
        out.push('-');
    }
    write_count(out, value.unsigned_abs());
}

pub fn write_mebibytes(out: &mut String, bytes: i128) {
    let mib = (bytes.unsigned_abs() as f64) / (1024.0 * 1024.0);
    let sign = if bytes > 0 {
        "+"
    } else if bytes < 0 {
        "-"
    } else {
        ""
    };
    let _ = write!(out, "{sign}{mib:.2} MiB");
}

pub fn write_bind(out: &mut String, bind: &BindArg, show: bool) {
    let _ = write!(out, "{}:", bind.number);
    if !show {
        match &bind.value {
            BindValue::Int(_) => out.push_str("int"),
            BindValue::Real(_) => out.push_str("real"),
            BindValue::Text(value) => {
                let _ = write!(out, "text ({} bytes)", value.len());
            }
            BindValue::Null => out.push_str("null"),
        }
        return;
    }
    match &bind.value {
        BindValue::Int(value) => {
            let _ = write!(out, "int:{value}");
        }
        BindValue::Real(value) => {
            let _ = write!(out, "real:{value:e}");
        }
        BindValue::Text(value) => {
            out.push_str("text:");
            write_text(out, value.as_bytes());
        }
        BindValue::Null => out.push_str("null"),
    }
}

#[cfg(test)]
mod tests {
    use super::{MEASURE_SCOPE, write_duration, write_field, write_signed};

    #[test]
    fn duration_keeps_under_1000_of_unit_after_rounding() {
        let cases = [
            (0, "0 ns"),
            (999, "999 ns"),
            (1000, "1.00 us"),
            (26_521, "26.52 us"),
            (999_994, "999.99 us"),
            (999_999, "1.00 ms"),
            (3_006_771, "3.01 ms"),
            (999_999_999, "1.00 s"),
            (61_500_000_000, "61.50 s"),
        ];
        for (ns, expected) in cases {
            let mut out = String::new();
            write_duration(&mut out, ns);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn counts_get_commas_between_groups_of_three() {
        let cases = [
            (0_i128, "0"),
            (999, "+999"),
            (1000, "+1,000"),
            (-199_999, "-199,999"),
            (2_170_880, "+2,170,880"),
        ];
        for (value, expected) in cases {
            let mut out = String::new();
            write_signed(&mut out, value);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn wrapped_text_breaks_at_spaces_within_width() {
        let mut out = String::new();
        write_field(&mut out, "scope", MEASURE_SCOPE);
        assert_eq!(
            out,
            concat!(
                "  scope         sqlite3_step from the reset statement to SQLITE_DONE with the\n",
                "                interrupt checks; columns are not read; prepare, bind, and the\n",
                "                plan read are not timed\n",
            )
        );
    }

    #[test]
    fn token_too_long_for_hanging_indent_starts_at_left_edge() {
        let mut out = String::new();
        let path = "0123456789012345678901234567890123456789012345678901234567890123456789";
        write_field(&mut out, "next", &format!("qenome {path}"));
        assert_eq!(out, format!("  next          qenome\n{path}\n"));
    }
}
