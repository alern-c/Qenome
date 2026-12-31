use std::fmt::Write;

pub const MAX_CELLS: usize = 250_000;
pub const CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Context,
    Removed,
    Added,
}

#[derive(Debug, Clone, Copy)]
struct Op<'a> {
    kind: Kind,
    text: &'a str,
}

pub fn render(path: &str, old: &str, new: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "--- {path} (installed)");
    let _ = writeln!(out, "+++ qenome skill (this binary)");
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let ops = operations(&old_lines, &new_lines);
    if old != new && !changed(&ops) {
        out.push_str("(the installed file differs only in the final newline)\n");
        return out;
    }
    write_hunks(&mut out, &ops);
    out
}

fn changed(ops: &[Op<'_>]) -> bool {
    ops.iter().any(|op| op.kind != Kind::Context)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() {
        return Vec::new();
    }
    body.split('\n').collect()
}

fn operations<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> Vec<Op<'a>> {
    let mut ops = Vec::new();
    let old_count = old_lines.len();
    let new_count = new_lines.len();
    if old_count == 0 || new_count == 0 || old_count.saturating_mul(new_count) > MAX_CELLS {
        for &line in old_lines {
            ops.push(Op {
                kind: Kind::Removed,
                text: line,
            });
        }
        for &line in new_lines {
            ops.push(Op {
                kind: Kind::Added,
                text: line,
            });
        }
        return ops;
    }

    let columns = new_count + 1;
    let mut table = vec![0u32; (old_count + 1) * columns];
    for row in 1..=old_count {
        for column in 1..=new_count {
            table[row * columns + column] = if old_lines[row - 1] == new_lines[column - 1] {
                table[(row - 1) * columns + column - 1] + 1
            } else {
                table[(row - 1) * columns + column].max(table[row * columns + column - 1])
            };
        }
    }

    let mut row = old_count;
    let mut column = new_count;
    while row > 0 || column > 0 {
        if row > 0 && column > 0 && old_lines[row - 1] == new_lines[column - 1] {
            ops.push(Op {
                kind: Kind::Context,
                text: old_lines[row - 1],
            });
            row -= 1;
            column -= 1;
        } else if column > 0
            && (row == 0
                || table[row * columns + column - 1] >= table[(row - 1) * columns + column])
        {
            ops.push(Op {
                kind: Kind::Added,
                text: new_lines[column - 1],
            });
            column -= 1;
        } else {
            ops.push(Op {
                kind: Kind::Removed,
                text: old_lines[row - 1],
            });
            row -= 1;
        }
    }

    ops.reverse();
    reorder_removed_before_added(&mut ops);
    ops
}

fn reorder_removed_before_added(ops: &mut [Op<'_>]) {
    let mut start = 0;
    while start < ops.len() {
        if ops[start].kind == Kind::Context {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < ops.len() && ops[end].kind != Kind::Context {
            end += 1;
        }
        let mut write = start;
        for index in start..end {
            if ops[index].kind != Kind::Removed {
                continue;
            }
            let value = ops[index];
            let mut cursor = index;
            while cursor > write {
                ops[cursor] = ops[cursor - 1];
                cursor -= 1;
            }
            ops[write] = value;
            write += 1;
        }
        start = end;
    }
}

fn write_hunks(out: &mut String, ops: &[Op<'_>]) {
    if ops.is_empty() {
        return;
    }
    let mut old_before = vec![0usize; ops.len() + 1];
    let mut new_before = vec![0usize; ops.len() + 1];
    let mut old_line = 1usize;
    let mut new_line = 1usize;
    for (index, op) in ops.iter().enumerate() {
        old_before[index] = old_line;
        new_before[index] = new_line;
        match op.kind {
            Kind::Context => {
                old_line += 1;
                new_line += 1;
            }
            Kind::Removed => old_line += 1,
            Kind::Added => new_line += 1,
        }
    }
    old_before[ops.len()] = old_line;
    new_before[ops.len()] = new_line;

    let mut index = 0;
    while index < ops.len() {
        if ops[index].kind == Kind::Context {
            index += 1;
            continue;
        }
        let first = index;
        let mut last = index;
        while index < ops.len() {
            if ops[index].kind != Kind::Context {
                last = index;
                index += 1;
                continue;
            }
            let mut run = 0;
            while index + run < ops.len() && ops[index + run].kind == Kind::Context {
                run += 1;
            }
            if index + run >= ops.len() {
                index = ops.len();
                break;
            }
            if run > 2 * CONTEXT_LINES {
                break;
            }
            index += run;
        }
        let start = first.saturating_sub(CONTEXT_LINES);
        let end = ops.len().min(last + CONTEXT_LINES + 1);
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            old_before[start],
            old_before[end] - old_before[start],
            new_before[start],
            new_before[end] - new_before[start]
        );
        for op in &ops[start..end] {
            let marker = match op.kind {
                Kind::Context => ' ',
                Kind::Removed => '-',
                Kind::Added => '+',
            };
            out.push(marker);
            out.push_str(op.text);
            out.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::render;

    #[test]
    fn identical_file_has_no_line_changes() {
        let text = "alpha\nbeta\n";
        let rendered = render("SKILL.md", text, text);
        assert_eq!(
            rendered,
            "--- SKILL.md (installed)\n+++ qenome skill (this binary)\n"
        );
    }

    #[test]
    fn added_trailing_blank_line_is_shown() {
        let rendered = render("SKILL.md", "alpha\nbeta\n", "alpha\nbeta\n\n");
        assert!(rendered.contains("@@ -1,2 +1,3 @@\n"));
        assert!(rendered.contains(" alpha\n beta\n+\n"));
    }

    #[test]
    fn missing_final_newline_is_named() {
        let rendered = render("SKILL.md", "alpha\nbeta", "alpha\nbeta\n");
        assert!(rendered.contains("differs only in the final newline"));
    }

    #[test]
    fn removed_trailing_blank_line_is_shown() {
        let rendered = render("SKILL.md", "alpha\n\n", "alpha\n");
        assert!(rendered.contains("-\n"));
    }

    #[test]
    fn changed_line_is_shown_once_as_removed_and_added() {
        let rendered = render("SKILL.md", "alpha\nbeta\ngamma\n", "alpha\nBETA\ngamma\n");
        assert!(rendered.contains("@@ -1,3 +1,3 @@\n"));
        assert!(rendered.contains(" alpha\n-beta\n+BETA\n gamma\n"));
    }

    #[test]
    fn added_line_comes_after_unchanged_context() {
        let rendered = render("SKILL.md", "alpha\ngamma\n", "alpha\nbeta\ngamma\n");
        assert!(rendered.contains(" alpha\n+beta\n gamma\n"));
    }

    #[test]
    fn two_distant_changes_become_two_hunks_with_context() {
        let mut old = String::new();
        let mut new = String::new();
        for index in 0..20 {
            let _ = writeln!(old, "line {index}");
            if index == 1 || index == 18 {
                let _ = writeln!(new, "line {index} changed");
            } else {
                let _ = writeln!(new, "line {index}");
            }
        }
        let rendered = render("SKILL.md", &old, &new);
        assert_eq!(rendered.matches("@@ -").count(), 2);
        assert!(rendered.contains("-line 1\n+line 1 changed\n"));
        assert!(rendered.contains("-line 18\n+line 18 changed\n"));
    }

    #[test]
    fn empty_installed_file_shows_every_new_line() {
        let rendered = render("SKILL.md", "", "alpha\nbeta\n");
        assert!(rendered.contains("+alpha\n+beta\n"));
    }

    #[test]
    fn same_output_is_produced_twice() {
        let old = "alpha\nbeta\n";
        let new = "alpha\ngamma\ndelta\n";
        assert_eq!(render("SKILL.md", old, new), render("SKILL.md", old, new));
    }
}
