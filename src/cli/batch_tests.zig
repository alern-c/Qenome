const std = @import("std");
const Io = std.Io;
const cli = @import("../cli.zig");
const cli_batch = @import("batch.zig");
const support = @import("tests_support.zig");

const testing = std.testing;

const ExitCode = cli.ExitCode;
const relativePath = support.relativePath;
const batch_happy_schema = support.batch_happy_schema;
const initBatchHappy = support.initBatchHappy;
const runBatchNamed = support.runBatchNamed;
const CliFixture = support.CliFixture;
const contains = support.contains;
const section = support.section;
const jsonGet = support.jsonGet;
const jsonText = support.jsonText;
const jsonInt = support.jsonInt;
const expectJsonFailure = support.expectJsonFailure;
const jsonItems = support.jsonItems;
const parseJson = support.parseJson;

test "a batch compares every query with every candidate and recommends one" {
    var fixture = try initBatchHappy();
    defer fixture.deinit();

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "batch: 2 queries, 2 candidates\n"));
    try testing.expect(contains(result.stdout, "Recommendation: c1.sql\n"));
    try testing.expect(contains(result.stdout, "c1.sql: data_too_small: "));
    try testing.expect(contains(result.stdout, "\nResults\n"));
    try testing.expect(contains(result.stdout, "q1.sql"));
    try testing.expect(contains(result.stdout, "q2.sql"));
    try testing.expect(contains(result.stdout, "c1.sql"));
    try testing.expect(contains(result.stdout, "c2.sql"));
    try fixture.expectNoLeftovers();
}

test "a batch human report shortens absolute paths without merging names" {
    var fixture = try initBatchHappy();
    defer fixture.deinit();
    try fixture.dir.tmp.dir.createDir(testing.io, "a", .default_dir);
    try fixture.dir.tmp.dir.createDir(testing.io, "b", .default_dir);
    try fixture.writeFile("a/x.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("b/x.sql", "CREATE INDEX ix_a ON t(a);");
    const root = try fixture.dir.tmp.dir.realPathFileAlloc(testing.io, ".", testing.allocator);
    defer testing.allocator.free(root);
    const manifest = try std.fmt.allocPrint(testing.allocator,
        \\{{"queries":[{{"select":"{s}/q1.sql","binds":["1:text:x"]}}],
        \\ "candidates":[{{"index_sql":"{s}/a/x.sql"}},{{"index_sql":"{s}/b/x.sql"}}]}}
    , .{ root, root, root });
    defer testing.allocator.free(manifest);
    try fixture.writeFile("absolute.json", manifest);
    const manifest_path = try relativePath(testing.allocator, &fixture.dir.tmp, "absolute.json");
    defer testing.allocator.free(manifest_path);

    var stdout_buffer: [65536]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const human = fixture.runBatchPath(manifest_path, &.{}, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, human.code);
    try testing.expectEqualStrings("", human.stderr);
    const summary = try section(human.stdout, "\nSummary\n", "\nRecommendation: ");
    try testing.expect(contains(summary, "a/x.sql"));
    try testing.expect(contains(summary, "b/x.sql"));
    try testing.expect(!contains(summary, root));
    try testing.expect(contains(human.stdout, "\nRecommendation: a/x.sql\n"));
    const results_at = std.mem.indexOf(u8, human.stdout, "\nResults\n") orelse return error.MissingSection;
    const results = human.stdout[results_at..];
    try testing.expect(contains(results, "q1.sql"));
    try testing.expect(contains(results, "a/x.sql"));
    try testing.expect(contains(results, "b/x.sql"));
    try testing.expect(!contains(results, root));

    var json_buffer: [65536]u8 = undefined;
    const json = fixture.runBatchPath(manifest_path, &.{ "--format", "json" }, &json_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, json.code);
    var parsed = try parseJson(json.stdout);
    defer parsed.deinit();
    const absolute_candidate = try std.fmt.allocPrint(testing.allocator, "{s}/a/x.sql", .{root});
    defer testing.allocator.free(absolute_candidate);
    try testing.expectEqualStrings(absolute_candidate, try jsonText(parsed.value, "recommended"));
    const summaries = try jsonItems(parsed.value, "summary");
    try testing.expectEqualStrings(absolute_candidate, try jsonText(summaries[0], "candidate"));
    const absolute_query = try std.fmt.allocPrint(testing.allocator, "{s}/q1.sql", .{root});
    defer testing.allocator.free(absolute_query);
    const results_json = try jsonItems(parsed.value, "results");
    try testing.expectEqualStrings(absolute_query, try jsonText(results_json[0], "query"));
    try fixture.expectNoLeftovers();
}

test "a batch json report carries the batch contract and embeds the comparisons" {
    var fixture = try initBatchHappy();
    defer fixture.deinit();

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 1), try jsonInt(root, "batch_schema_version"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(root, "exit_code"));
    try testing.expectEqualStrings("c1.sql", try jsonText(root, "recommended"));

    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 2), summary.len);
    try testing.expectEqualStrings("c1.sql", try jsonText(summary[0], "candidate"));
    try testing.expectEqualStrings("compared", try jsonText(summary[0], "status"));
    try testing.expectEqual(@as(i64, 2), try jsonInt(summary[0], "improved"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "no_effect"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "timeout"));
    try testing.expect((try jsonGet(summary[0], "failure")) == .null);
    try testing.expect(try jsonInt(summary[0], "size_increase") >= 0);
    try testing.expectEqualStrings("c2.sql", try jsonText(summary[1], "candidate"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[1], "improved"));
    try testing.expectEqual(@as(i64, 2), try jsonInt(summary[1], "no_effect"));

    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 4), results.len);
    try testing.expectEqualStrings("q1.sql", try jsonText(results[0], "query"));
    try testing.expectEqualStrings("c1.sql", try jsonText(results[0], "candidate"));
    try testing.expectEqualStrings("q2.sql", try jsonText(results[1], "query"));
    try testing.expectEqualStrings("c1.sql", try jsonText(results[1], "candidate"));
    try testing.expectEqualStrings("q1.sql", try jsonText(results[2], "query"));
    try testing.expectEqualStrings("c2.sql", try jsonText(results[2], "candidate"));
    try testing.expectEqualStrings("q2.sql", try jsonText(results[3], "query"));
    try testing.expectEqualStrings("c2.sql", try jsonText(results[3], "candidate"));

    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqual(@as(i64, 2), try jsonInt(comparison, "schema_version"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(comparison, "exit_code"));
    try testing.expectEqualStrings("improved", try jsonText(comparison, "verdict"));
    const inputs = try jsonGet(comparison, "inputs");
    try testing.expectEqualStrings("q1.sql", try jsonText(inputs, "select"));
    try testing.expectEqualStrings("c1.sql", try jsonText(inputs, "index_sql"));
    const measurement = try jsonGet(comparison, "measurement");
    try testing.expectEqual(@as(i64, 0), try jsonInt(measurement, "runs_per_copy"));
    try fixture.expectNoLeftovers();
}

test "a rejected candidate is recorded and the batch continues" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y'), (2, 'z');
    );
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT a FROM t WHERE b = 'x';");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("cu.sql", "CREATE UNIQUE INDEX u_a ON t(a);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"},{"index_sql":"cu.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 1), try jsonInt(root, "exit_code"));
    try testing.expectEqualStrings("c1.sql", try jsonText(root, "recommended"));

    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 2), summary.len);
    try testing.expectEqualStrings("c1.sql", try jsonText(summary[0], "candidate"));
    try testing.expectEqualStrings("index_rejected", try jsonText(summary[1], "status"));
    const failure = try jsonGet(summary[1], "failure");
    try testing.expectEqualStrings("index_rejected", try jsonText(failure, "code"));
    try testing.expect(contains(try jsonText(failure, "message"), "UNIQUE constraint failed"));
    try testing.expect((try jsonGet(summary[1], "improved")) == .null);
    try testing.expect((try jsonGet(summary[1], "size_increase")) == .null);

    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 1), results.len);
    try testing.expectEqualStrings("c1.sql", try jsonText(results[0], "candidate"));
    try fixture.expectNoLeftovers();
}

test "a mismatch outranks a rejected candidate in the batch exit code" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y');
    );
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT a, b FROM t GROUP BY a;");
    try fixture.writeFile("c1.sql", "CREATE INDEX idx_ab ON t(a, b DESC);");
    try fixture.writeFile("cu.sql", "CREATE UNIQUE INDEX u_a ON t(a);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"},{"index_sql":"cu.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.mismatch, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 3), try jsonInt(root, "exit_code"));
    try testing.expect((try jsonGet(root, "recommended")) == .null);
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "mismatch"));
    try testing.expectEqualStrings("index_rejected", try jsonText(summary[1], "status"));
    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 1), results.len);
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("mismatch", try jsonText(comparison, "result"));
    try fixture.expectNoLeftovers();
}

test "a batch whose only compared result is incomparable exits 4" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", batch_happy_schema);
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT a FROM t ORDER BY random() LIMIT 1;");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 4), try jsonInt(root, "exit_code"));
    try testing.expect((try jsonGet(root, "recommended")) == .null);
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "incomparable"));
    const results = try jsonItems(root, "results");
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("incomparable", try jsonText(comparison, "result"));
    try fixture.expectNoLeftovers();
}

fn expectBatchManifestError(fixture: *CliFixture, manifest: []const u8, expected: []const u8) !void {
    try fixture.writeFile("batch.json", manifest);
    var stdout_buffer: [2048]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "batch_manifest_invalid", 1);
    var parsed = try parseJson(result.stderr);
    defer parsed.deinit();
    const failure = try jsonGet(parsed.value, "error");
    try testing.expect(contains(try jsonText(failure, "message"), expected));
}

test "a batch manifest with the wrong shape is rejected" {
    var fixture = try CliFixture.init("SELECT 1", "CREATE INDEX i ON t(a)");
    defer fixture.deinit();

    try expectBatchManifestError(&fixture, "{\"queries\":[],\"candidates\":[]}", "queries must hold 1 to 100 entries");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\"}],\"candidates\":[]}", "candidates must hold 1 to 100 entries");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\"}],\"candidates\":[{\"index_sql\":\"c1.sql\"}],\"extra\":1}", "exactly the keys queries and candidates");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\",\"extra\":1}],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}", "must have select and optional binds");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\"},{\"select\":\"q1.sql\"}],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}", "appears more than once");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\"}],\"candidates\":[{\"index_sql\":\"c1.sql\"},{\"index_sql\":\"c1.sql\"}]}", "appears more than once");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\",\"binds\":[\"1\"]}],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}", "--bind expects");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\",\"binds\":[\"1:text:a\\u0000b\"]}],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}", "contains a NUL byte");
    try expectBatchManifestError(&fixture, "{", "not valid JSON");
    try expectBatchManifestError(&fixture, "{\"queries\":[{\"select\":\"q1.sql\x00\"}],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}", "contains a NUL byte");
}

test "a batch manifest over 100 entries is rejected" {
    var fixture = try CliFixture.init("SELECT 1", "CREATE INDEX i ON t(a)");
    defer fixture.deinit();

    var text: Io.Writer.Allocating = .init(testing.allocator);
    defer text.deinit();
    try text.writer.writeAll("{\"queries\":[");
    for (0..101) |index| {
        if (index != 0) try text.writer.writeByte(',');
        try text.writer.print("{{\"select\":\"q{d}.sql\"}}", .{index});
    }
    try text.writer.writeAll("],\"candidates\":[{\"index_sql\":\"c1.sql\"}]}");
    try expectBatchManifestError(&fixture, text.written(), "queries must hold 1 to 100 entries");
}

test "a missing batch SQL file stops with an empty stdout" {
    var fixture = try CliFixture.init("SELECT 1", "CREATE INDEX i ON t(a)");
    defer fixture.deinit();
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [2048]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "batch_sql_unreadable", 1);
    try fixture.expectNoLeftovers();
}

test "a batch preflight rejects a swapped SELECT and candidate before running" {
    var fixture = try CliFixture.init("SELECT 1", "CREATE INDEX i ON t(a)");
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [2048]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "batch_baseline_failed", 1);
    try testing.expect(contains(result.stderr, "the batch query 'q1.sql'"));

    try fixture.writeFile("q1.sql", "SELECT a FROM t;");
    try fixture.writeFile("c1.sql", "SELECT a FROM t;");
    const second = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, second.code);
    try testing.expectEqualStrings("", second.stdout);
    try expectJsonFailure(second.stderr, "batch_index_failed", 1);
    try testing.expect(contains(second.stderr, "the batch candidate 'c1.sql'"));
    try fixture.expectNoLeftovers();
}

test "a batch baseline timeout stops before the candidate loop" {
    var fixture = try CliFixture.init("SELECT 1", "CREATE INDEX i ON t(a)");
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000000) SELECT count(*) FROM c");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [2048]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json", "--timeout-ms", "1" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.timeout, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try expectJsonFailure(result.stderr, "batch_baseline_timeout", 124);
    try testing.expect(contains(result.stderr, "exceeded the time limit of 1 ms; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT"));
    try fixture.expectNoLeftovers();
}

test "a batch index timeout is recorded without results and keeps stderr empty" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 300000)
        \\INSERT INTO t SELECT x, 'v' || x FROM c;
    );
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT 1;");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json", "--timeout-ms", "1" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.timeout, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 1), try jsonInt(root, "batch_schema_version"));
    try testing.expectEqual(@as(i64, 124), try jsonInt(root, "exit_code"));
    try testing.expect((try jsonGet(root, "recommended")) == .null);
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 1), summary.len);
    try testing.expectEqualStrings("c1.sql", try jsonText(summary[0], "candidate"));
    try testing.expectEqualStrings("index_timeout", try jsonText(summary[0], "status"));
    const failure = try jsonGet(summary[0], "failure");
    try testing.expectEqualStrings("index_timeout", try jsonText(failure, "code"));
    const message = try jsonText(failure, "message");
    try testing.expect(contains(message, "did not finish within 1 ms; raise --timeout-ms, or use --timeout-ms 0 to wait for the index build"));
    try testing.expect((try jsonGet(summary[0], "improved")) == .null);
    try testing.expect((try jsonGet(summary[0], "size_increase")) == .null);
    try testing.expectEqual(@as(usize, 0), (try jsonItems(root, "results")).len);
    try fixture.expectNoLeftovers();
}

test "a batch variant timeout keeps the other queries of the candidate" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER PRIMARY KEY, b INTEGER, c TEXT);
        \\WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM n WHERE x < 5000)
        \\INSERT INTO t SELECT x, x % 2, 'v' || x FROM n;
    );
    defer fixture.deinit();
    try fixture.writeFile("heavy.sql", "SELECT a FROM t WHERE b >= 1 AND length(hex(zeroblob(1000000 + (a > 0)))) > 0 ORDER BY a LIMIT 1;");
    try fixture.writeFile("light.sql", "SELECT count(*) FROM t WHERE a = 1;");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"heavy.sql"},{"select":"light.sql"}],"candidates":[{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json", "--timeout-ms", "500" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.timeout, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 124), try jsonInt(root, "exit_code"));
    try testing.expect((try jsonGet(root, "recommended")) == .null);
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 1), summary.len);
    try testing.expectEqualStrings("compared", try jsonText(summary[0], "status"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "improved"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "no_effect"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "needs_check"));
    try testing.expectEqual(@as(i64, 0), try jsonInt(summary[0], "mismatch"));
    try testing.expectEqual(@as(i64, 1), try jsonInt(summary[0], "timeout"));

    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 2), results.len);
    try testing.expectEqualStrings("heavy.sql", try jsonText(results[0], "query"));
    try testing.expectEqualStrings("variant_timeout", try jsonText(results[0], "status"));
    try testing.expect((try jsonGet(results[0], "comparison")) == .null);
    try testing.expectEqualStrings("light.sql", try jsonText(results[1], "query"));
    try testing.expectEqualStrings("compared", try jsonText(results[1], "status"));
    const comparison = try jsonGet(results[1], "comparison");
    try testing.expectEqualStrings("match", try jsonText(comparison, "result"));
    try fixture.expectNoLeftovers();
}

test "a rejected first candidate leaves a clean variant for the next candidate" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y'), (2, 'z');
    );
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT a FROM t WHERE b = 'x';");
    try fixture.writeFile("cu.sql", "CREATE UNIQUE INDEX u_a ON t(a);");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"cu.sql"},{"index_sql":"c1.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try fixture.runBatch(&.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 1), try jsonInt(root, "exit_code"));
    try testing.expectEqualStrings("c1.sql", try jsonText(root, "recommended"));
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 2), summary.len);
    try testing.expectEqualStrings("c1.sql", try jsonText(summary[0], "candidate"));
    try testing.expectEqualStrings("compared", try jsonText(summary[0], "status"));
    try testing.expectEqualStrings("cu.sql", try jsonText(summary[1], "candidate"));
    try testing.expectEqualStrings("index_rejected", try jsonText(summary[1], "status"));

    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 1), results.len);
    try testing.expectEqualStrings("q1.sql", try jsonText(results[0], "query"));
    try testing.expectEqualStrings("c1.sql", try jsonText(results[0], "candidate"));
    const comparison = try jsonGet(results[0], "comparison");
    try testing.expectEqualStrings("match", try jsonText(comparison, "result"));
    try testing.expectEqualStrings("improved", try jsonText(comparison, "verdict"));
    try fixture.expectNoLeftovers();
}

const baseline_order_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b INTEGER, c INTEGER);
    \\INSERT INTO t VALUES (1, 3, 0), (2, 2, 0), (3, 1, 0);
;

test "a cached baseline keeps the original row order for later candidates" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", baseline_order_schema);
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT b, a FROM t WHERE b > 0;");
    try fixture.writeFile("cb1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("cb2.sql", "CREATE INDEX ix_b2 ON t(b);");
    try fixture.writeFile("cu.sql", "CREATE INDEX ix_c ON t(c);");
    try fixture.writeFile("batch-order.json",
        \\{"queries":[{"select":"q1.sql"}],
        \\ "candidates":[{"index_sql":"cb1.sql"},{"index_sql":"cb2.sql"},{"index_sql":"cu.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runBatchNamed(&fixture, "batch-order.json", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const results = try jsonItems(parsed.value, "results");
    try testing.expectEqual(@as(usize, 3), results.len);
    const expected = [_][]const u8{ "differs", "differs", "same" };
    for (results, expected) |entry, order| {
        const comparison = try jsonGet(entry, "comparison");
        try testing.expectEqualStrings("match", try jsonText(comparison, "result"));
        try testing.expectEqualStrings(order, try jsonText(comparison, "row_order"));
    }
    try fixture.expectNoLeftovers();
}

test "a batch measures each baseline once whatever the number of candidates" {
    var fixture = try initBatchHappy();
    defer fixture.deinit();
    try fixture.writeFile("c3.sql", "CREATE INDEX ix_ab ON t(a, b);");
    try fixture.writeFile("c4.sql", "CREATE INDEX ix_ba ON t(b, a);");
    try fixture.writeFile("c5.sql", "CREATE INDEX ix_ab2 ON t(a, b);");
    try fixture.writeFile("batch-one.json",
        \\{"queries":[{"select":"q1.sql","binds":["1:text:x"]},{"select":"q2.sql"}],
        \\ "candidates":[{"index_sql":"c1.sql"}]}
    );
    try fixture.writeFile("batch-five.json",
        \\{"queries":[{"select":"q1.sql","binds":["1:text:x"]},{"select":"q2.sql"}],
        \\ "candidates":[{"index_sql":"c1.sql"},{"index_sql":"c2.sql"},{"index_sql":"c3.sql"},
        \\   {"index_sql":"c4.sql"},{"index_sql":"c5.sql"}]}
    );

    var one_stdout: [131072]u8 = undefined;
    var one_stderr: [2048]u8 = undefined;
    _ = cli_batch.takeTestBaselineSelects();
    const one = try runBatchNamed(&fixture, "batch-one.json", &.{ "--format", "json" }, &one_stdout, &one_stderr);
    try testing.expectEqual(ExitCode.ok, one.code);
    try testing.expectEqualStrings("", one.stderr);
    try testing.expectEqual(@as(usize, 2), cli_batch.takeTestBaselineSelects());

    var five_stdout: [262144]u8 = undefined;
    var five_stderr: [2048]u8 = undefined;
    const five = try runBatchNamed(&fixture, "batch-five.json", &.{ "--format", "json" }, &five_stdout, &five_stderr);
    try testing.expectEqual(ExitCode.ok, five.code);
    try testing.expectEqualStrings("", five.stderr);
    try testing.expectEqual(@as(usize, 2), cli_batch.takeTestBaselineSelects());
    try fixture.expectNoLeftovers();
}

test "a batch without the baseline cache gives the same report" {
    var fixture = try initBatchHappy();
    defer fixture.deinit();

    var cached_stdout: [131072]u8 = undefined;
    var cached_stderr: [2048]u8 = undefined;
    _ = cli_batch.takeTestBaselineSelects();
    const cached = try fixture.runBatch(&.{ "--format", "json" }, &cached_stdout, &cached_stderr);
    try testing.expectEqual(@as(usize, 2), cli_batch.takeTestBaselineSelects());

    cli_batch.setTestCacheLimit(0);
    defer cli_batch.setTestCacheLimit(null);
    var uncached_stdout: [131072]u8 = undefined;
    var uncached_stderr: [2048]u8 = undefined;
    const uncached = try fixture.runBatch(&.{ "--format", "json" }, &uncached_stdout, &uncached_stderr);
    try testing.expectEqual(@as(usize, 6), cli_batch.takeTestBaselineSelects());

    try testing.expectEqual(cached.code, uncached.code);
    try testing.expectEqualStrings(cached.stdout, uncached.stdout);
    try testing.expectEqualStrings(cached.stderr, uncached.stderr);
    try fixture.expectNoLeftovers();
}

test "a batch runs every baseline before the candidate loop even when the cache is full" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)",
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y');
    );
    defer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT 1;");
    try fixture.writeFile("q2.sql", "SELECT abs(-9223372036854775808);");
    try fixture.writeFile("cu.sql", "CREATE UNIQUE INDEX u_a ON t(a);");
    try fixture.writeFile("batch-fail.json",
        \\{"queries":[{"select":"q1.sql"},{"select":"q2.sql"}],"candidates":[{"index_sql":"cu.sql"}]}
    );

    cli_batch.setTestCacheLimit(0);
    defer cli_batch.setTestCacheLimit(null);
    var stdout_buffer: [4096]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const result = try runBatchNamed(&fixture, "batch-fail.json", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, result.code);
    try testing.expectEqualStrings("", result.stdout);
    try testing.expect(contains(result.stderr, "the batch baseline SELECT for query 'q2.sql' failed"));
    try fixture.expectNoLeftovers();
}

test "a cached baseline keeps the shared row budget boundary" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", batch_happy_schema);
    defer fixture.deinit();
    try fixture.writeFile("q1.sql",
        \\WITH RECURSIVE n(x) AS (VALUES (1) UNION ALL SELECT x + 1 FROM n WHERE x < 30)
        \\SELECT zeroblob(2000000) FROM n;
    );
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_a ON t(a);");
    try fixture.writeFile("c2.sql", "CREATE INDEX ix_a2 ON t(a);");
    try fixture.writeFile("batch-budget.json",
        \\{"queries":[{"select":"q1.sql"}],"candidates":[{"index_sql":"c1.sql"},{"index_sql":"c2.sql"}]}
    );

    var stdout_buffer: [131072]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = try runBatchNamed(&fixture, "batch-budget.json", &.{ "--format", "json" }, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.incomparable, result.code);
    try testing.expectEqualStrings("", result.stderr);

    var parsed = try parseJson(result.stdout);
    defer parsed.deinit();
    const root = parsed.value;
    try testing.expectEqual(@as(i64, 4), try jsonInt(root, "exit_code"));
    const summary = try jsonItems(root, "summary");
    try testing.expectEqual(@as(usize, 2), summary.len);
    for (summary) |entry| {
        try testing.expectEqual(@as(i64, 1), try jsonInt(entry, "incomparable"));
    }
    const results = try jsonItems(root, "results");
    try testing.expectEqual(@as(usize, 2), results.len);
    for (results) |entry| {
        const comparison = try jsonGet(entry, "comparison");
        try testing.expectEqualStrings("incomparable", try jsonText(comparison, "result"));
        const reasons = try jsonItems(comparison, "result_reasons");
        try testing.expectEqual(@as(usize, 1), reasons.len);
        try testing.expect(contains(try jsonText(reasons[0], "text"), "the result rows exceed the 64 MiB"));
    }
    try fixture.expectNoLeftovers();
}
