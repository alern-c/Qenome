const std = @import("std");
const Io = std.Io;
const db = @import("../db.zig");
const cli = @import("../cli.zig");
const support = @import("tests_support.zig");

const testing = std.testing;

const usage = cli.usage;
const ExitCode = cli.ExitCode;
const run = cli.run;
const relativePath = support.relativePath;
const initMigrationFixture = support.initMigrationFixture;
const runMigration = support.runMigration;
const queryInt64 = support.queryInt64;
const contains = support.contains;
const section = support.section;
const lineWith = support.lineWith;
const callRun = support.callRun;
const jsonGet = support.jsonGet;
const jsonText = support.jsonText;
const jsonInt = support.jsonInt;
const expectJsonFailure = support.expectJsonFailure;
const jsonItems = support.jsonItems;
const parseJson = support.parseJson;

test "a migration replaces an index and reports every statement" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(before);

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "replace.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "batch: 1 query, 1 migration (2 statements)\n"));
    try testing.expect(contains(result.stdout, "migration: "));
    try testing.expect(contains(result.stdout, "  1: DROP INDEX idx_a\n"));
    try testing.expect(contains(result.stdout, "  2: CREATE INDEX idx_ab ON t(a, b)\n"));
    try testing.expect(contains(result.stdout, "replace.sql  compared"));
    try testing.expect(contains(result.stdout, "match         no-effect"));
    try fixture.expectNoLeftovers();

    const after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(after);
    try testing.expectEqualSlices(u8, before, after);

    var source: db.Db = .{};
    try source.openReadOnly(fixture.db_path);
    defer source.close() catch unreachable;
    try testing.expectEqual(@as(i64, 1), try queryInt64(&source, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_a'"));
    try testing.expectEqual(@as(i64, 0), try queryInt64(&source, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_ab'"));
}

test "a migration may drop and recreate the same index name" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "replace_same.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "  1: DROP INDEX idx_a\n"));
    try testing.expect(contains(result.stdout, "  2: CREATE UNIQUE INDEX idx_a ON t(a, b)\n"));
    try testing.expect(contains(result.stdout, "replace_same.sql  compared"));
    try fixture.expectNoLeftovers();
}

test "a migration that creates an index can be recommended" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries_b.json", "create.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(i64, 0), try jsonInt(parsed.value, "exit_code"));
    try testing.expect(contains(try jsonText(parsed.value, "recommended"), "create.sql"));
    const migration = try jsonGet(parsed.value, "migration");
    try testing.expect(contains(try jsonText(migration, "path"), "create.sql"));
    const statements = try jsonItems(migration, "statements");
    try testing.expectEqual(@as(usize, 1), statements.len);
    try testing.expectEqualStrings("create_index", try jsonText(statements[0], "kind"));
    try testing.expectEqualStrings("CREATE INDEX idx_b ON t(b)", try jsonText(statements[0], "sql"));
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqualStrings("migration", try jsonText(summary[0], "source"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "improved"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("improved", try jsonText(comparison, "verdict"));
    try fixture.expectNoLeftovers();
}

test "a migration that drops a useful index exits 6" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "drop.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.regression, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(i64, 6), try jsonInt(parsed.value, "exit_code"));
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqualStrings("migration", try jsonText(summary[0], "source"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "needs_check"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "improved"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("regressed", try jsonText(comparison, "verdict"));
    try fixture.expectNoLeftovers();
}

test "a migration that drops an index reports the freed bytes as a negative size" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const human = try runMigration(&fixture, "queries.json", "drop.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.regression, human.code);
    try testing.expectEqualStrings("", human.stderr);
    try testing.expect(contains(human.stdout, "match         regressed"));
    try testing.expect(!contains(human.stdout, "needs-check"));

    var summary_line: ?[]const u8 = null;
    var lines = std.mem.splitScalar(u8, human.stdout, '\n');
    while (lines.next()) |line| {
        if (std.mem.indexOf(u8, line, "drop.sql") == null) continue;
        if (std.mem.indexOf(u8, line, "compared") == null) continue;
        summary_line = line;
    }
    try testing.expect(summary_line != null);
    const size_at = std.mem.indexOf(u8, summary_line.?, " -") orelse return error.TestUnexpectedResult;
    try testing.expect(size_at + 2 < summary_line.?.len);
    try testing.expect(std.ascii.isDigit(summary_line.?[size_at + 2]));

    var stdout_json: [65536]u8 = undefined;
    var stderr_json: [2048]u8 = undefined;
    const json = try runMigration(&fixture, "queries.json", "drop.sql", &.{ "--format", "json" }, &stdout_json, &stderr_json);
    try testing.expectEqual(ExitCode.regression, json.code);
    try testing.expectEqualStrings("", json.stderr);

    var parsed = try parseJson(json.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    const increase = try jsonInt(summary[0], "size_increase");
    try testing.expect(increase < 0);
    const results = try jsonItems(parsed.value, "results");
    const sizes = try jsonGet(try jsonGet(results[0], "comparison"), "size_bytes");
    try testing.expectEqual(increase, try jsonInt(sizes, "increase"));
    try testing.expect(try jsonInt(sizes, "baseline") > try jsonInt(sizes, "variant"));
    try fixture.expectNoLeftovers();
}

test "a migration rejects a data change before touching the variant" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [32768]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "data.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "migration_statement_rejected", 1);
    try fixture.expectNoLeftovers();
}

test "a migration that fails to apply is kept in the report" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "missing.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "\nMigration failure\n"));
    try testing.expect(contains(result.stdout, "statement 1: no such index: missing_idx"));
    try fixture.expectNoLeftovers();
}

test "an empty migration is rejected with a stable error code" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [32768]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries.json", "empty.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "migration_empty", 1);
    try fixture.expectNoLeftovers();
}

test "a migration manifest must not name candidates" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    try fixture.writeFile("with_candidates.json",
        \\{"queries":[{"select":"q.sql","binds":["1:int:1234"]}],"candidates":[{"index_sql":"create.sql"}]}
    );

    var stdout_buffer: [32768]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "with_candidates.json", "create.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try testing.expect(contains(result.stderr, "candidates must be omitted or empty with --migration"));
    try fixture.expectNoLeftovers();
}

test "a schema migration measures a new-column query on the variant only" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(before);

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_schema.json", "schema.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(i64, 1), try jsonInt(parsed.value, "batch_schema_version"));
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "incomparable"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "needs_check"));

    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqual(@as(usize, 2), results.len);
    const comparison = try jsonGet(results[1], "comparison");
    try testing.expectEqualStrings("not-judged", try jsonText(comparison, "verdict"));
    try testing.expectEqualStrings("incomparable", try jsonText(comparison, "result"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(comparison, "exit_code"));
    try testing.expect((try jsonGet(comparison, "baseline")) == .null);
    try testing.expect((try jsonGet(comparison, "plan_changed")).bool);
    const plan = try jsonItems(try jsonGet(comparison, "variant"), "plan");
    try testing.expect(plan.len > 0);
    const reasons = try jsonItems(comparison, "verdict_reasons");
    try testing.expectEqual(@as(usize, 2), reasons.len);
    try testing.expect(contains(reasons[0].string, "no such column: c"));
    try testing.expect(contains(reasons[1].string, "only the variant was measured"));

    const after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(after);
    try testing.expectEqualSlices(u8, before, after);
    try fixture.expectNoLeftovers();
}

test "a schema migration shows the variant-only query in human output" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_schema.json", "schema.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "not-judged"));
    try testing.expect(contains(result.stdout, "\nNot judged\n"));
    try testing.expect(contains(result.stdout, "qc.sql: the baseline cannot run this SELECT before the migration: no such column: c"));
    try testing.expect(contains(result.stdout, "- -> "));
    try fixture.expectNoLeftovers();
}

test "a variant-only result is not reported as incomparable in the human results" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_mixed.json", "schema.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expectEqualStrings("", result.stderr);
    const rows = try section(result.stdout, "\nResults\n", "\nNot judged\n");
    const variant_only = try lineWith(rows, "qc.sql");
    try testing.expect(contains(variant_only, "variant-only"));
    try testing.expect(contains(variant_only, "not-judged"));
    try testing.expect(!contains(variant_only, "incomparable"));
    try testing.expect(contains(try lineWith(rows, "qrandom.sql"), "incomparable"));
    try testing.expectEqual(@as(usize, 1), std.mem.count(u8, rows, "incomparable"));
    try fixture.expectNoLeftovers();
}

test "a schema migration can create a table for a variant-only query" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_new_table.json", "schema_new_table.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expect((try jsonGet(comparison, "baseline")) == .null);
    try testing.expectEqualStrings("not-judged", try jsonText(comparison, "verdict"));
    const variant = try jsonGet(comparison, "variant");
    try testing.expectEqual(@as(i64, 0), try jsonInt(variant, "rows"));
    try testing.expect(contains((try jsonItems(comparison, "verdict_reasons"))[0].string, "no such table: n"));
    try fixture.expectNoLeftovers();
}

test "a migration with a variant-only query can still be recommended" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_b_schema.json", "schema_improve.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expect(contains(try jsonText(parsed.value, "recommended"), "schema_improve.sql"));
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "improved"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    try fixture.expectNoLeftovers();
}

test "a variant-only query does not hide a regression" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_schema.json", "schema_drop.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.regression, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "needs_check"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("regressed", try jsonText(comparison, "verdict"));
    try fixture.expectNoLeftovers();
}

test "a variant-only query keeps the incomparable exit 4" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_mixed.json", "schema.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "incomparable"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqualStrings("not-judged", try jsonText(try jsonGet(results[0], "comparison"), "verdict"));
    try testing.expectEqualStrings("incomparable", try jsonText(try jsonGet(results[1], "comparison"), "result"));
    try fixture.expectNoLeftovers();
}

test "a variant-only query that reaches the time limit is a timeout" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_timeout.json", "schema_column_only.sql", &.{ "--format", "json", "--timeout-ms", "1" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.timeout, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "timeout"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqualStrings("variant_timeout", try jsonText(results[0], "status"));
    try testing.expect((try jsonGet(results[0], "comparison")) == .null);
    try fixture.expectNoLeftovers();
}

test "a migration that breaks a query reports the variant error" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_missing.json", "schema.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try testing.expect(contains(result.stderr, "the batch variant for query 'qmissing.sql'"));
    try testing.expect(contains(result.stderr, "no such column: missing"));
    try fixture.expectNoLeftovers();
}

test "a migration that drops a column breaks a manifest query before the report" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_old_column.json", "schema_drop_b.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "batch_variant_failed", 1);
    try testing.expect(contains(result.stderr, "the batch variant for query 'qoldcol.sql'"));
    try testing.expect(contains(result.stderr, "schema_drop_b.sql"));
    try testing.expect(contains(result.stderr, "no such column: b"));
    try fixture.expectNoLeftovers();
}

test "a SELECT * query cannot be compared after a migration adds a column" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_star.json", "schema_column_only.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "incomparable"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("not-judged", try jsonText(comparison, "verdict"));
    try testing.expectEqualStrings("incomparable", try jsonText(comparison, "result"));
    try testing.expectEqual(@as(i64, 4), try jsonInt(comparison, "exit_code"));
    try testing.expect((try jsonGet(comparison, "baseline")) == .object);
    const reasons = try jsonItems(comparison, "result_reasons");
    try testing.expect(contains(try jsonText(reasons[0], "text"), "the column count differs between the copies"));
    try fixture.expectNoLeftovers();
}

test "a schema migration rejects a statement it cannot apply" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(before);

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_schema.json", "schema_bad.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "migration_statement_rejected", 1);
    try testing.expect(contains(result.stderr, "statement 2"));

    const after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(after);
    try testing.expectEqualSlices(u8, before, after);
    try fixture.expectNoLeftovers();
}

test "a CREATE TABLE AS SELECT is not accepted" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_schema.json", "schema_as_select.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "migration_statement_rejected", 1);
    try testing.expect(contains(result.stderr, "statement 1"));
    try fixture.expectNoLeftovers();
}

test "a migration can rename a column and the table" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_rename.json", "schema_rename.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "not_judged"));
    const results = try jsonItems(parsed.value, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expect((try jsonGet(comparison, "baseline")) == .null);
    try testing.expect(contains((try jsonItems(comparison, "verdict_reasons"))[0].string, "no such table: t2"));
    try fixture.expectNoLeftovers();
}

test "a migration can drop a column and create a useful index" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [262144]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runMigration(&fixture, "queries_b.json", "schema_drop_column.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "improved"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "not_judged"));
    try fixture.expectNoLeftovers();
}

test "a migration compares a write on both copies and regresses the batch" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(before);

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries_writes.json", "drop.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.regression, result.code);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    try testing.expectEqual(@as(i64, 6), try jsonInt(parsed.value, "exit_code"));
    try testing.expect((try jsonGet(parsed.value, "recommended")) == .null);
    const summary = try jsonItems(parsed.value, "summary");
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "needs_check"));
    const writes = try jsonItems(parsed.value, "writes");
    try testing.expectEqualStrings("w_update.sql", try jsonText(writes[0], "write"));
    const comparison = try jsonGet(writes[0], "comparison");
    try testing.expectEqualStrings("regressed", try jsonText(comparison, "verdict"));
    const variant_rows = try jsonGet(try jsonGet(comparison, "variant"), "counters");
    const baseline_rows = try jsonGet(try jsonGet(comparison, "baseline"), "counters");
    try testing.expect(try jsonInt(variant_rows, "rows_read") > try jsonInt(baseline_rows, "rows_read"));
    try fixture.expectNoLeftovers();

    const after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.db_path, testing.allocator, .unlimited);
    defer testing.allocator.free(after);
    try testing.expectEqualSlices(u8, before, after);
}

test "a migration write that only writes more rows keeps exit 0 and says no-effect" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries_writes_insert.json", "create.sql", &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "batch: 1 query, 1 write, 1 migration (1 statement)\n"));
    try testing.expect(contains(result.stdout, "\nWrites: 1 write (1 no-effect)\n"));
    try fixture.expectNoLeftovers();
}

test "a write the migration's column makes possible is measured on the variant only" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runMigration(&fixture, "queries_writes_column.json", "schema_column_only.sql", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const writes = try jsonItems(parsed.value, "writes");
    const comparison = try jsonGet(writes[0], "comparison");
    try testing.expectEqualStrings("not-judged", try jsonText(comparison, "verdict"));
    try testing.expect((try jsonGet(comparison, "baseline")) == .null);
    try fixture.expectNoLeftovers();
}

test "a writes entry without --migration is rejected with the manifest error" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const manifest = try relativePath(testing.allocator, &fixture.dir.tmp, "writes_only.json");
    defer testing.allocator.free(manifest);

    var stdout_buffer: [2048]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = fixture.runBatchPath(manifest, &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try expectJsonFailure(result.stderr, "batch_manifest_invalid", 1);
    try testing.expect(contains(result.stderr, "the writes key needs --migration"));
    try fixture.expectNoLeftovers();
}

test "--migration without --batch is a usage error" {
    var fixture = try initMigrationFixture();
    defer fixture.deinit();
    const migration = try relativePath(testing.allocator, &fixture.dir.tmp, "replace.sql");
    defer testing.allocator.free(migration);

    var stdout_buffer: [1024]u8 = undefined;
    var stderr_buffer: [1024]u8 = undefined;
    const result = callRun(testing.allocator, &.{ "Qenome", "--db", fixture.db_path, "--select", fixture.select_path, "--migration", migration }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try testing.expect(contains(result.stderr, "--migration needs --batch"));
    try fixture.expectNoLeftovers();
}
