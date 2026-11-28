const std = @import("std");
const Io = std.Io;
const builtin = @import("builtin");
const db = @import("../db.zig");
const cli = @import("../cli.zig");
const support = @import("tests_support.zig");

const testing = std.testing;

const ExitCode = cli.ExitCode;
const run = cli.run;
const expectNarrow = support.expectNarrow;
const CliFixture = support.CliFixture;
const contains = support.contains;
const callRun = support.callRun;
const reordered_schema = support.reordered_schema;
const reportValue = support.reportValue;

test "runs 3 prints binds, conditions, versions, times, sizes and the verdict after row-order" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE b = ?1", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.run(&.{ "--bind", "1:text:x\n", "--runs", "3" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    const keys = [_][]const u8{
        "row-order: ",
        "bind: 1:text (2 bytes)\n",
        "measure-runs: 3 per copy\n",
        "measure-warmup: 1 per copy",
        "measure-order: ",
        "measure-scope: ",
        "measure-cache: ",
        "work-dir-parent: ",
        "zig: " ++ builtin.zig_version_string ++ "\n",
        "build-mode: ",
        "os-arch: ",
        "time-baseline-ns: median=",
        "time-variant-ns: median=",
        "time-ratio: ",
        "variant-faster-rounds: ",
        "db-bytes-baseline: ",
        "db-bytes-variant: ",
        "db-bytes-increase: ",
        "verdict: ",
    };
    var from: usize = 0;
    for (keys) |key| {
        const at = std.mem.indexOfPos(u8, result.stdout, from, key) orelse {
            std.debug.print("missing or out of order: {s}\n", .{key});
            return error.TestUnexpectedResult;
        };
        from = at + key.len;
    }
    try testing.expect(contains(result.stdout, fixture.work_parent));
    for ([_][]const u8{ "time-baseline-ns: ", "time-variant-ns: " }) |line| {
        const min = try reportValue(result.stdout, line, "min=");
        const p25 = try reportValue(result.stdout, line, "p25=");
        const median = try reportValue(result.stdout, line, "median=");
        const p75 = try reportValue(result.stdout, line, "p75=");
        const max = try reportValue(result.stdout, line, "max=");
        try testing.expect(min <= p25 and p25 <= median and median <= p75 and p75 <= max);
        const line_start = std.mem.indexOf(u8, result.stdout, line).?;
        const line_end = std.mem.indexOfScalarPos(u8, result.stdout, line_start, '\n').?;
        const tail = result.stdout[line_start..line_end];
        try testing.expect(contains(tail, " (median ") and tail[tail.len - 1] == ')');
    }
    try testing.expect(try reportValue(result.stdout, "variant-faster-rounds: ", "variant-faster-rounds: ") <= 3);
    try fixture.expectNoLeftovers();
}

test "runs 0 skips the timing and keeps exit 0" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE a = ?1", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.run(&.{ "--bind", "1:int:1", "--runs", "0" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expect(contains(result.stdout, "bind: 1:int\nmeasure-runs: 0 per copy\n"));
    try testing.expect(!contains(result.stdout, "time-baseline-ns"));
    try testing.expect(contains(result.stdout, "rows-read: 2\nrows-written: 0\n"));
    try testing.expect(contains(result.stdout, "verdict: no-effect\n"));
    try testing.expect(!contains(result.stdout, "verdict-reason"));
    try fixture.expectNoLeftovers();
}

test "a mismatch is not timed and keeps exit 3" {
    var fixture = try CliFixture.initWithSchema("SELECT a, b FROM t GROUP BY a", "CREATE INDEX idx_ab ON t(a, b DESC)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y');
    );
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.run(&.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.mismatch, result.code);
    try testing.expect(contains(result.stdout, "bind: none\nmeasure-runs: 0 per copy\n"));
    try testing.expect(!contains(result.stdout, "time-baseline-ns"));
    try testing.expect(contains(result.stdout, "verdict: not-judged\nverdict-reason: the result rows do not match, so the row counts are not judged\n"));
}

test "the size increase is the variant size minus the snapshot size" {
    var fixture = try CliFixture.init("SELECT a FROM t", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.run(&.{ "--runs", "0" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    const baseline = try reportValue(result.stdout, "db-bytes-baseline: ", "db-bytes-baseline: ");
    const variant = try reportValue(result.stdout, "db-bytes-variant: ", "db-bytes-variant: ");
    const increase = try reportValue(result.stdout, "db-bytes-increase: ", "db-bytes-increase: ");
    const stat = try Io.Dir.cwd().statFile(testing.io, fixture.db_path, .{});
    try testing.expectEqual(stat.size, baseline);
    try testing.expect(variant > baseline);
    try testing.expectEqual(variant - baseline, increase);
}

test "an incomparable select is not timed and keeps exit 4" {
    var fixture = try CliFixture.init("SELECT a, random() FROM t", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.run(&.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expect(contains(result.stdout, "measure-runs: 0 per copy\n"));
    try testing.expect(!contains(result.stdout, "time-baseline-ns"));
    try testing.expect(contains(result.stdout, "verdict: not-judged\nverdict-reason: the result rows cannot be compared, so the row counts are not judged\n"));
}

test "binds show only their shape unless --show-binds is given" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE a = ?1 AND b <> ?2 AND ?3 IS NULL AND ?4 < 9", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();
    const binds = [_][:0]const u8{ "--bind", "1:int:1", "--bind", "2:text:secret", "--bind", "3:null", "--bind", "4:real:1.5", "--runs", "0" };

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const hidden = fixture.run(&binds, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, hidden.code);
    try testing.expect(contains(hidden.stdout, "bind: 1:int\nbind: 2:text (6 bytes)\nbind: 3:null\nbind: 4:real\n"));
    try testing.expect(!contains(hidden.stdout, "secret"));
    try testing.expect(!contains(hidden.stdout, "1.5"));

    var shown_stdout_buffer: [8192]u8 = undefined;
    var shown_stderr_buffer: [1024]u8 = undefined;
    const shown = fixture.run(&(binds ++ [_][:0]const u8{"--show-binds"}), &shown_stdout_buffer, &shown_stderr_buffer);
    try testing.expectEqual(ExitCode.ok, shown.code);
    try testing.expect(contains(shown.stdout, "bind: 1:int:1\nbind: 2:text:'secret'\nbind: 3:null\nbind: 4:real:1.5e0\n"));
}

test "the default summary puts the conclusion first and the copies side by side" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE a = ?1", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = callRun(testing.allocator, &.{
        "Qenome",
        "--db",
        fixture.db_path,
        "--select",
        fixture.select_path,
        "--index-sql",
        fixture.index_path,
        "--bind",
        "1:int:1",
        "--runs",
        "2",
    }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(std.mem.startsWith(u8, result.stdout,
        \\Summary
        \\  result rows   match (the same rows on both copies)
        \\  rows read     2 -> 2
        \\  rows written  0 -> 0
        \\  verdict       no-effect: the rows match, and the variant reads the same rows
        \\
    ));

    const in_order = [_][]const u8{
        "  query plan    changed on the variant\n",
        "  time          median ",
        "  db size       +",
        "\nBaseline vs variant           baseline         variant          change\n",
        "  rows read                          2               2            same\n",
        "  rows written                       0               0            same\n",
        "  result rows                        1               1            same\n",
        "  fullscan-steps                     1               0              -1\n",
        "  time p25 ",
        "  time p75 ",
        "  db file bytes ",
        "\nQuery plan\n  baseline (candidate index not applied)\n    SCAN t  [scan]\n",
        "  variant (candidate index applied)\n    SEARCH t USING COVERING INDEX idx_a (a=?)  [search, covering]\n",
    };
    var from: usize = 0;
    for (in_order) |part| {
        const at = std.mem.indexOfPos(u8, result.stdout, from, part) orelse {
            std.debug.print("missing or out of order: {s}\n", .{part});
            return error.TestUnexpectedResult;
        };
        from = at + part.len;
    }
    for ([_][]const u8{ "Timing", "Run\n", "Result rows", "time median", "binds", "work dir", "source id" }) |gone| {
        try testing.expect(!contains(result.stdout, gone));
    }
    try expectNarrow(result.stdout);
    try fixture.expectNoLeftovers();
}

test "the default summary of a mismatch hides the one-sided rows unless --show-rows is given" {
    var fixture = try CliFixture.initWithSchema("SELECT a, b FROM t GROUP BY a", "CREATE INDEX idx_ab ON t(a, b DESC)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y');
    );
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.runFormat("human", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.mismatch, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(std.mem.startsWith(u8, result.stdout,
        \\Summary
        \\  result rows   MISMATCH (the rows differ; the cause is not determined)
        \\  rows read     4 -> 2
        \\  rows written  0 -> 0
        \\  verdict       not-judged:
        \\                - the result rows do not match, so the row counts are not judged
        \\
    ));
    try testing.expect(contains(result.stdout, "  time          not measured (0 rounds; reference only)\n"));
    try testing.expect(contains(result.stdout, "\nResult rows\n" ++
        \\  MISMATCH: the rows differ, compared as a multiset; the cause is not determined
        \\  baseline only 1 row
        \\  variant only  1 row
        \\  examples      rerun with --show-rows to see them
        \\
    ));
    try testing.expect(!contains(result.stdout, "[1, 'x']"));
    try testing.expect(!contains(result.stdout, "[1, 'y']"));
    try testing.expect(!contains(result.stdout, "time median"));
    try testing.expect(!contains(result.stdout, "row order"));
    try expectNarrow(result.stdout);

    var shown_stdout: [8192]u8 = undefined;
    var shown_stderr: [1024]u8 = undefined;
    const shown = fixture.runFormat("human", &.{"--show-rows"}, &shown_stdout, &shown_stderr);
    try testing.expectEqual(ExitCode.mismatch, shown.code);
    try testing.expect(contains(shown.stdout, "\nResult rows\n" ++
        \\  MISMATCH: the rows differ, compared as a multiset; the cause is not determined
        \\  baseline only 1 row, the first 1 below
        \\                [1, 'x']
        \\  variant only  1 row, the first 1 below
        \\                [1, 'y']
        \\
    ));
    try testing.expect(!contains(shown.stdout, "rerun with --show-rows"));
    try expectNarrow(shown.stdout);
    try fixture.expectNoLeftovers();
}

test "the default summary of an incomparable select pairs each reason with its hint" {
    var fixture = try CliFixture.initWithSchema("SELECT a FROM t WHERE a > 0 LIMIT 2", "CREATE INDEX idx_a ON t(a)", reordered_schema);
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.runFormat("human", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expect(std.mem.startsWith(u8, result.stdout, "Summary\n  result rows   INCOMPARABLE (the rows cannot be compared; see Result rows)\n"));
    try testing.expect(contains(result.stdout, "\nResult rows\n" ++
        \\  INCOMPARABLE: the rows of the two copies cannot be compared
        \\  - the rows differ, and the SELECT has LIMIT or OFFSET, which can pick other
        \\    rows when the order changes
        \\    try: to compare, end the ORDER BY next to the LIMIT with a unique NOT NULL
        \\         column, or drop LIMIT and OFFSET; then check that the plan still uses
        \\         the candidate index
        \\  baseline only 1 row
        \\  variant only  1 row
        \\  examples      rerun with --show-rows to see them
        \\
    ));
    try testing.expect(!contains(result.stdout, "the first "));
    try testing.expect(!contains(result.stdout, "row order"));
    try expectNarrow(result.stdout);
}

test "the default summary hides the bind values unless --show-binds is given" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE a = ?1 AND b <> ?2 AND ?3 IS NULL AND ?4 < 9", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();
    const binds = [_][:0]const u8{ "--bind", "1:int:1", "--bind", "2:text:secret", "--bind", "3:null", "--bind", "4:real:1.5", "--runs", "0" };

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const hidden = fixture.runFormat("human", &binds, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, hidden.code);
    try testing.expect(!contains(hidden.stdout, "binds"));
    try testing.expect(!contains(hidden.stdout, "secret"));
    try testing.expect(!contains(hidden.stdout, "1.5"));

    var shown_stdout_buffer: [8192]u8 = undefined;
    var shown_stderr_buffer: [1024]u8 = undefined;
    const shown = fixture.runFormat("human", &(binds ++ [_][:0]const u8{"--show-binds"}), &shown_stdout_buffer, &shown_stderr_buffer);
    try testing.expectEqual(ExitCode.ok, shown.code);
    try testing.expect(contains(shown.stdout, "  binds         1:int:1, 2:text:'secret', 3:null, 4:real:1.5e0\n"));
}

test "the default summary notes rows in a different order" {
    var fixture = try CliFixture.initWithSchema("SELECT a FROM t WHERE a > ?1", "CREATE INDEX idx_a ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (3, 'z'), (1, 'x'), (2, 'y');
    );
    defer fixture.deinit();

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = fixture.runFormat("human", &.{ "--bind", "1:int:0", "--runs", "0" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expect(contains(result.stdout, "\nResult rows\n  row order     differs (reference only;"));
    try testing.expect(!contains(result.stdout, "same (reference only"));
    try expectNarrow(result.stdout);
    try fixture.expectNoLeftovers();
}
