const std = @import("std");
const cli = @import("../cli.zig");
const support = @import("tests_support.zig");

const testing = std.testing;

const ExitCode = cli.ExitCode;
const runMigration = support.runMigration;
const CliFixture = support.CliFixture;
const contains = support.contains;
const jsonGet = support.jsonGet;
const jsonText = support.jsonText;
const jsonInt = support.jsonInt;
const jsonItems = support.jsonItems;
const parseJson = support.parseJson;

test "warnings describe candidate table and preserve counters verdict and exit across formats" {
    var fixture = try CliFixture.init("SELECT a FROM t WHERE a = 1", "CREATE INDEX idx_a ON t(a)");
    defer fixture.deinit();
    var output: [32768]u8 = undefined;
    var errors: [1024]u8 = undefined;
    const json_result = fixture.runFormat("json", &.{ "--runs", "0" }, &output, &errors);
    try testing.expectEqual(ExitCode.ok, json_result.code);
    var parsed = try parseJson(json_result.stdout);
    defer parsed.deinit();
    const warnings = try jsonItems(parsed.value, "warnings");
    try testing.expectEqual(@as(usize, 2), warnings.len);
    try testing.expectEqualStrings("no_analyze_stats", try jsonText(warnings[0], "code"));
    try testing.expectEqualStrings("data_too_small", try jsonText(warnings[1], "code"));
    try testing.expectEqualStrings("no-effect", try jsonText(parsed.value, "verdict"));
    try testing.expectEqual(@as(i64, 2), try jsonInt(try jsonGet(try jsonGet(parsed.value, "baseline"), "counters"), "rows_read"));
    for ([_][:0]const u8{ "human", "kv" }) |format| {
        const text_result = fixture.runFormat(format, &.{ "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, text_result.code);
        for (warnings) |warning| {
            const code = try jsonText(warning, "code");
            try testing.expect(contains(text_result.stdout, code));
            if (std.mem.eql(u8, format, "kv")) {
                try testing.expect(contains(text_result.stdout, try jsonText(warning, "message")));
            } else {
                const snippet = if (std.mem.eql(u8, code, "no_analyze_stats")) "sqlite_stat1 entry" else "fewer than 1000 rows";
                try testing.expect(contains(text_result.stdout, snippet));
            }
        }
    }
    const timed = fixture.runFormat("json", &.{ "--runs", "6" }, &output, &errors);
    try testing.expectEqual(ExitCode.ok, timed.code);
    var timed_json = try parseJson(timed.stdout);
    defer timed_json.deinit();
    try testing.expectEqualStrings("no-effect", try jsonText(timed_json.value, "verdict"));
    const timing = try jsonGet(timed_json.value, "timing");
    try testing.expectEqual(@as(i64, 6), try jsonInt(try jsonGet(timing, "noise_band"), "pairs"));
    _ = try jsonGet(timing, "confidence_interval");
    _ = try jsonGet(timing, "effect");
    try testing.expectEqual(@as(i64, 2), try jsonInt(try jsonGet(try jsonGet(timed_json.value, "baseline"), "counters"), "rows_read"));
    try fixture.expectNoLeftovers();
}

test "small table warning boundary and missing target stats ignore unrelated ANALYZE" {
    for ([_]usize{ 999, 1000 }) |rows| {
        var buffer: [1024]u8 = undefined;
        const schema = try std.fmt.bufPrintSentinel(&buffer, "CREATE TABLE t(a INTEGER); CREATE TABLE unrelated(a INTEGER); INSERT INTO unrelated VALUES (1); ANALYZE unrelated; WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<{d}) INSERT INTO t SELECT x FROM c;", .{rows}, 0);
        var fixture = try CliFixture.initWithSchema("SELECT a FROM t WHERE a = 1", "CREATE INDEX idx_a ON t(a)", schema);
        defer fixture.deinit();
        var output: [32768]u8 = undefined;
        var errors: [1024]u8 = undefined;
        const result = fixture.runFormat("json", &.{ "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, result.code);
        var parsed = try parseJson(result.stdout);
        defer parsed.deinit();
        const warnings = try jsonItems(parsed.value, "warnings");
        try testing.expectEqual(@as(usize, if (rows == 999) 2 else 1), warnings.len);
        try testing.expectEqualStrings("no_analyze_stats", try jsonText(warnings[0], "code"));
        try testing.expectEqualStrings("improved", try jsonText(parsed.value, "verdict"));
    }
}

test "analyzed large quoted target emits no warnings and long index names remain accepted" {
    const schema =
        \\CREATE TABLE "odd""table"(a INTEGER PRIMARY KEY) WITHOUT ROWID;
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1000) INSERT INTO "odd""table" SELECT x FROM c;
        \\ANALYZE;
    ;
    const name: [300]u8 = @splat('i');
    var sql_buffer: [512]u8 = undefined;
    const index_sql = try std.fmt.bufPrint(&sql_buffer, "CREATE INDEX {s} ON \"odd\"\"table\"(a)", .{name});
    var fixture = try CliFixture.initWithSchema("SELECT a FROM \"odd\"\"table\" WHERE a=1", index_sql, schema);
    defer fixture.deinit();
    var output: [32768]u8 = undefined;
    var errors: [1024]u8 = undefined;
    const result = fixture.runFormat("json", &.{ "--runs", "0" }, &output, &errors);
    try testing.expectEqual(ExitCode.ok, result.code);
    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(usize, 0), (try jsonItems(parsed.value, "warnings")).len);
    try testing.expectEqualStrings("match", try jsonText(parsed.value, "result"));
    try fixture.expectNoLeftovers();
}

const bind_partial_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 2000)
    \\INSERT INTO t SELECT x, 'v' || x FROM c;
    \\CREATE INDEX idx_part ON t(b) WHERE a = 1;
    \\ANALYZE;
;

test "bind-dependent partial index warning appears in every format and keeps the exit code" {
    var fixture = try CliFixture.initWithSchema("SELECT b FROM t WHERE a = ?1", "CREATE INDEX idx_a ON t(a)", bind_partial_schema);
    defer fixture.deinit();
    var output: [65536]u8 = undefined;
    var errors: [2048]u8 = undefined;

    {
        const result = fixture.runFormat("json", &.{ "--bind", "1:int:1", "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, result.code);
        try testing.expectEqualStrings("", result.stderr);
        var parsed = try parseJson(result.stdout);
        defer parsed.deinit();
        const warnings = try jsonItems(parsed.value, "warnings");
        try testing.expectEqual(@as(usize, 1), warnings.len);
        try testing.expectEqualStrings("bind_dependent_partial_index", try jsonText(warnings[0], "code"));
        try testing.expect(contains(try jsonText(warnings[0], "message"), "idx_part"));
        try testing.expectEqualStrings("no-effect", try jsonText(parsed.value, "verdict"));
        try testing.expectEqual(@as(i64, 0), try jsonInt(parsed.value, "exit_code"));
    }

    for ([_][:0]const u8{ "human", "kv" }) |format| {
        const result = fixture.runFormat(format, &.{ "--bind", "1:int:1", "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, result.code);
        try testing.expect(contains(result.stdout, "bind_dependent_partial_index"));
        try testing.expect(contains(result.stdout, "idx_part"));
    }

    {
        const result = fixture.runFormat("json", &.{ "--bind", "1:int:2", "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, result.code);
        var parsed = try parseJson(result.stdout);
        defer parsed.deinit();
        try testing.expectEqual(@as(usize, 0), (try jsonItems(parsed.value, "warnings")).len);
    }
    try fixture.expectNoLeftovers();
}

test "a batch comparison carries the bind-dependent partial index warning" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", bind_partial_schema);
    defer fixture.deinit();
    try fixture.writeFile("q.sql", "SELECT b FROM t WHERE a = ?1;");
    try fixture.writeFile("c.sql", "CREATE INDEX idx_a ON t(a);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q.sql","binds":["1:int:1"]}],"candidates":[{"index_sql":"c.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(usize, 0), (try jsonItems(parsed.value, "warnings")).len);
    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqual(@as(usize, 1), results.len);
    const comparison = try jsonGet(results[0], "comparison");
    const warnings = try jsonItems(comparison, "warnings");
    try testing.expectEqual(@as(usize, 1), warnings.len);
    try testing.expectEqualStrings("bind_dependent_partial_index", try jsonText(warnings[0], "code"));
    try testing.expect(contains(try jsonText(warnings[0], "message"), "idx_part"));
    try fixture.expectNoLeftovers();
}

const batch_partial_choice_schema: [:0]const u8 =
    \\CREATE TABLE t(id INTEGER PRIMARY KEY, status INT, v TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4000)
    \\INSERT INTO t SELECT x, x % 10, 'v' || x FROM c;
    \\ANALYZE;
;

test "a batch human report lists the warning and recommends fewer rows read ahead of it" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(id)", batch_partial_choice_schema);
    defer fixture.deinit();
    try fixture.writeFile("q.sql", "SELECT id FROM t WHERE status = ?1;");
    try fixture.writeFile("p.sql", "CREATE INDEX ix_p ON t(id) WHERE status = 1;");
    try fixture.writeFile("s.sql", "CREATE INDEX ix_s ON t(status);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q.sql","binds":["1:int:1"]}],"candidates":[{"index_sql":"p.sql"},{"index_sql":"s.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const human = try fixture.runBatch(&.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, human.code);
    try testing.expectEqualStrings("", human.stderr);
    try testing.expect(contains(human.stdout, "\nWarnings\n"));
    try testing.expect(contains(human.stdout, "q.sql -> p.sql: bind_dependent_partial_index: "));
    try testing.expect(contains(human.stdout, "ix_p"));
    try testing.expect(!contains(human.stdout, "q.sql -> s.sql:"));
    try testing.expect(contains(human.stdout, "\nRecommendation: p.sql\n"));

    const json_result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, json_result.code);
    var parsed = try parseJson(json_result.stdout);
    defer parsed.deinit();
    try testing.expectEqualStrings("p.sql", try jsonText(parsed.value, "recommended"));
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(usize, 2), summary.len);
    try testing.expectEqualStrings("p.sql", try jsonText(summary[0], "candidate"));
    try testing.expectEqualStrings("s.sql", try jsonText(summary[1], "candidate"));
    const results = try jsonItems(parsed.value, "results");
    const warned = try jsonItems(try jsonGet(results[0], "comparison"), "warnings");
    try testing.expectEqual(@as(usize, 1), warned.len);
    try testing.expectEqualStrings("bind_dependent_partial_index", try jsonText(warned[0], "code"));
    try testing.expectEqual(@as(usize, 0), (try jsonItems(try jsonGet(results[1], "comparison"), "warnings")).len);
    try fixture.expectNoLeftovers();
}

test "a batch human warning escapes control characters in the partial index name" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", control_index_name_schema);
    defer fixture.deinit();
    try fixture.writeFile("q.sql", "SELECT b FROM t WHERE a = ?1;");
    try fixture.writeFile("c.sql", "CREATE INDEX idx_a ON t(a);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q.sql","binds":["1:int:1"]}],"candidates":[{"index_sql":"c.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expect(contains(result.stdout, "q.sql -> c.sql: bind_dependent_partial_index: "));
    try testing.expect(!contains(result.stdout, "\x1b"));
    try testing.expect(contains(result.stdout, "part\\x1bindex"));
    try fixture.expectNoLeftovers();
}

test "a migration that adds a partial index warns for the variant-only query" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", bind_partial_schema);
    defer fixture.deinit();
    try fixture.writeFile("qc.sql", "SELECT b FROM t WHERE c = ?1;");
    try fixture.writeFile("queries.json",
        \\{"queries":[{"select":"qc.sql","binds":["1:int:1"]}]}
    );
    try fixture.writeFile("add.sql", "ALTER TABLE t ADD COLUMN c INTEGER;\nCREATE INDEX idx_part_c ON t(b) WHERE c = 1;\n");

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "add.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqual(@as(usize, 1), results.len);
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("not-judged", try jsonText(comparison, "verdict"));
    const warnings = try jsonItems(comparison, "warnings");
    try testing.expectEqual(@as(usize, 1), warnings.len);
    try testing.expectEqualStrings("bind_dependent_partial_index", try jsonText(warnings[0], "code"));
    try testing.expect(contains(try jsonText(warnings[0], "message"), "idx_part_c"));

    var human_buffer: [131072]u8 = undefined;
    var human_stderr: [2048]u8 = undefined;
    const human = try runMigration(&fixture, "queries.json", "add.sql", &.{}, &human_buffer, &human_stderr);
    try testing.expectEqual(ExitCode.ok, human.code);
    const at = std.mem.indexOf(u8, human.stdout, ": bind_dependent_partial_index: ") orelse return error.MissingWarning;
    const line_start = (std.mem.lastIndexOfScalar(u8, human.stdout[0..at], '\n') orelse return error.MissingWarning) + 1;
    const line = human.stdout[line_start..];
    try testing.expect(contains(line, "  qc.sql -> "));
    try testing.expect(contains(line, "idx_part_c"));
    try fixture.expectNoLeftovers();
}

const control_index_name_schema: [:0]const u8 = "CREATE TABLE t(a INTEGER, b TEXT);\n" ++
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000) INSERT INTO t SELECT x, 'v' || x FROM c;\n" ++
    "CREATE INDEX \"part\x1bindex\" ON t(b) WHERE a = 1;\n" ++
    "ANALYZE;";

test "the partial index warning escapes control characters in human and kv output" {
    var fixture = try CliFixture.initWithSchema("SELECT b FROM t WHERE a = ?1", "CREATE INDEX idx_a ON t(a)", control_index_name_schema);
    defer fixture.deinit();
    var output: [65536]u8 = undefined;
    var errors: [2048]u8 = undefined;

    for ([_][:0]const u8{ "human", "kv" }) |format| {
        const result = fixture.runFormat(format, &.{ "--bind", "1:int:1", "--runs", "0" }, &output, &errors);
        try testing.expectEqual(ExitCode.ok, result.code);
        const at = std.mem.indexOf(u8, result.stdout, "warning: bind_dependent_partial_index") orelse return error.MissingWarning;
        const warning = result.stdout[at..];
        try testing.expect(!contains(warning, "\x1b"));
        try testing.expect(contains(warning, "part\\x1bindex"));
    }

    const json_result = fixture.runFormat("json", &.{ "--bind", "1:int:1", "--runs", "0" }, &output, &errors);
    try testing.expectEqual(ExitCode.ok, json_result.code);
    try testing.expect(!contains(json_result.stdout, "\x1b"));
    var parsed = try parseJson(json_result.stdout);
    defer parsed.deinit();
    const warnings = try jsonItems(parsed.value, "warnings");
    try testing.expectEqual(@as(usize, 1), warnings.len);
    try testing.expect(contains(try jsonText(warnings[0], "message"), "part"));
    try fixture.expectNoLeftovers();
}
