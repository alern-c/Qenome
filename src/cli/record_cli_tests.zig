const std = @import("std");
const Io = std.Io;
const builtin = @import("builtin");
const db = @import("../db.zig");
const cli = @import("../cli.zig");
const support = @import("tests_support.zig");

const testing = std.testing;

const usage = cli.usage;
const ExitCode = cli.ExitCode;
const run = cli.run;
const relativePath = support.relativePath;
const readFixtureFile = support.readFixtureFile;
const CliFixture = support.CliFixture;
const contains = support.contains;
const callRun = support.callRun;
const jsonText = support.jsonText;
const jsonItems = support.jsonItems;
const parseJson = support.parseJson;

const record_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 's3cr3t');
;

const record_happy_log =
    "QENOME_D1_RECORD {\"v\":1,\"op\":\"all\",\"sql\":\"SELECT a FROM t WHERE b = ?\",\"types\":[\"text\"],\"binds\":[\"s3cr3t\"]}\n" ++
    "QENOME_D1_RECORD {\"v\":1,\"op\":\"all\",\"sql\":\"SELECT  a FROM t WHERE b = ?\",\"types\":[\"text\"],\"binds\":[\"x\"]}\n" ++
    "QENOME_D1_RECORD {\"v\":1,\"op\":\"run\",\"sql\":\"INSERT INTO t (a, b) VALUES (?, ?)\",\"types\":[\"int\",\"text\"],\"binds\":[9,\"z\"]}\n" ++
    "QENOME_D1_RECORD {\"v\":1,\"op\":\"all\",\"sql\":\"WITH ok AS (SELECT 1 AS n) SELECT n FROM ok\",\"types\":[],\"binds\":[]}\n";

fn recordOutputPath(fixture: *CliFixture, name: []const u8) ![:0]u8 {
    return relativePath(testing.allocator, &fixture.dir.tmp, name);
}

fn writeRecordLog(fixture: *CliFixture, name: []const u8, data: []const u8, mode: std.posix.mode_t) ![:0]u8 {
    const permissions: Io.File.Permissions = if (builtin.os.tag == .windows) .default_file else .fromMode(mode);
    try fixture.dir.tmp.dir.writeFile(testing.io, .{
        .sub_path = name,
        .data = data,
        .flags = .{ .permissions = permissions },
    });
    return relativePath(testing.allocator, &fixture.dir.tmp, name);
}

test "record turns a log into a private manifest that a batch accepts" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", record_schema);
    defer fixture.deinit();
    const log_path = try writeRecordLog(&fixture, "record.log", record_happy_log, 0o600);
    defer testing.allocator.free(log_path);
    const out_path = try recordOutputPath(&fixture, "manifest-dir");
    defer testing.allocator.free(out_path);

    var stdout_buffer: [8192]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expectEqualStrings("", result.stderr);
    try testing.expect(contains(result.stdout, "record: 4 record lines\n"));
    try testing.expect(contains(result.stdout, "queries: 2 distinct read-only statements (3 executions)\n"));
    try testing.expect(contains(result.stdout, "  queries/q001.sql  2 executions\n"));
    try testing.expect(contains(result.stdout, "skipped: 1 writes\n"));
    try testing.expect(contains(result.stdout, "repeated shapes: none\n"));
    try testing.expect(contains(result.stdout, "warning: the manifest holds bind values"));
    try testing.expect(!contains(result.stdout, "s3cr3t"));
    try testing.expect(!contains(result.stderr, "s3cr3t"));

    const manifest_text = try readFixtureFile(&fixture, "manifest-dir/manifest.json");
    defer testing.allocator.free(manifest_text);
    try testing.expect(contains(manifest_text, "1:text:s3cr3t"));
    try testing.expect(!contains(manifest_text, "candidates"));

    var parsed = try parseJson(manifest_text);
    defer parsed.deinit();
    const queries = try jsonItems(parsed.value, "queries");
    try testing.expectEqual(@as(usize, 2), queries.len);
    try testing.expectEqualStrings("queries/q001.sql", try jsonText(queries[0], "select"));
    try testing.expectEqualStrings("queries/q002.sql", try jsonText(queries[1], "select"));

    const sql_text = try readFixtureFile(&fixture, "manifest-dir/queries/q001.sql");
    defer testing.allocator.free(sql_text);
    try testing.expectEqualStrings("SELECT a FROM t WHERE b = ?", sql_text);

    if (builtin.os.tag != .windows) {
        const dir_stat = try fixture.dir.tmp.dir.statFile(testing.io, "manifest-dir", .{});
        try testing.expectEqual(@as(std.posix.mode_t, 0o700), dir_stat.permissions.toMode() & 0o777);
        const manifest_stat = try fixture.dir.tmp.dir.statFile(testing.io, "manifest-dir/manifest.json", .{});
        try testing.expectEqual(@as(std.posix.mode_t, 0o600), manifest_stat.permissions.toMode() & 0o777);
        const sql_stat = try fixture.dir.tmp.dir.statFile(testing.io, "manifest-dir/queries/q001.sql", .{});
        try testing.expectEqual(@as(std.posix.mode_t, 0o600), sql_stat.permissions.toMode() & 0o777);
    }

    const manifest_path = try recordOutputPath(&fixture, "manifest-dir/manifest.json");
    defer testing.allocator.free(manifest_path);
    var batch_stdout: [65536]u8 = undefined;
    var batch_stderr: [2048]u8 = undefined;
    const batch = fixture.runBatchPath(manifest_path, &.{"--suggest"}, &batch_stdout, &batch_stderr);
    try testing.expectEqual(ExitCode.ok, batch.code);
    try testing.expectEqualStrings("", batch.stderr);
    try testing.expect(contains(batch.stdout, "queries/q001.sql"));
    try testing.expect(contains(batch.stdout, "queries/q002.sql"));
    try testing.expect(!contains(batch.stdout, "s3cr3t"));
    try fixture.expectNoLeftovers();
}

test "record refuses an existing output directory and a log without a read-only statement" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", record_schema);
    defer fixture.deinit();
    const log_path = try writeRecordLog(&fixture, "record.log", record_happy_log, 0o600);
    defer testing.allocator.free(log_path);
    const out_path = try recordOutputPath(&fixture, "manifest-dir");
    defer testing.allocator.free(out_path);
    try fixture.dir.tmp.dir.createDir(testing.io, "manifest-dir", .default_dir);
    try fixture.dir.tmp.dir.writeFile(testing.io, .{ .sub_path = "manifest-dir/keep.txt", .data = "keep" });

    var stdout_buffer: [4096]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const existing = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, existing.code);
    try testing.expect(contains(existing.stderr, "already exists"));
    const kept = try readFixtureFile(&fixture, "manifest-dir/keep.txt");
    defer testing.allocator.free(kept);
    try testing.expectEqualStrings("keep", kept);

    try fixture.dir.tmp.dir.writeFile(testing.io, .{ .sub_path = "manifest-file", .data = "keep-file" });
    const file_out = try recordOutputPath(&fixture, "manifest-file");
    defer testing.allocator.free(file_out);
    const existing_file = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", file_out }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, existing_file.code);
    try testing.expect(contains(existing_file.stderr, "already exists"));
    const kept_file = try readFixtureFile(&fixture, "manifest-file");
    defer testing.allocator.free(kept_file);
    try testing.expectEqualStrings("keep-file", kept_file);

    const writes_path = try writeRecordLog(&fixture, "writes.log", "QENOME_D1_RECORD {\"v\":1,\"op\":\"run\",\"sql\":\"INSERT INTO t VALUES (1)\",\"types\":[],\"binds\":[]}\n", 0o600);
    defer testing.allocator.free(writes_path);
    const no_read = try recordOutputPath(&fixture, "manifest-none");
    defer testing.allocator.free(no_read);
    const refused = callRun(testing.allocator, &.{ "Qenome", "--record", writes_path, "--out", no_read }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.rejected, refused.code);
    try testing.expect(contains(refused.stderr, "holds no read-only statement"));
    try testing.expect(contains(refused.stderr, "1 writes"));
    try testing.expectError(error.FileNotFound, fixture.dir.tmp.dir.statFile(testing.io, "manifest-none", .{}));
}

test "record warns when the log is readable by other users" {
    if (builtin.os.tag == .windows) return;
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", record_schema);
    defer fixture.deinit();
    const log_path = try writeRecordLog(&fixture, "loose.log", record_happy_log, 0o644);
    defer testing.allocator.free(log_path);
    const out_path = try recordOutputPath(&fixture, "manifest-loose");
    defer testing.allocator.free(out_path);

    var stdout_buffer: [4096]u8 = undefined;
    var stderr_buffer: [2048]u8 = undefined;
    const result = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.ok, result.code);
    try testing.expect(contains(result.stderr, "readable by other users"));
}

test "record rejects the options of the other modes" {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", record_schema);
    defer fixture.deinit();
    const log_path = try writeRecordLog(&fixture, "record.log", record_happy_log, 0o600);
    defer testing.allocator.free(log_path);
    const out_path = try recordOutputPath(&fixture, "manifest-dir");
    defer testing.allocator.free(out_path);

    var stdout_buffer: [4096]u8 = undefined;
    var stderr_buffer: [4096]u8 = undefined;
    const with_db = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path, "--db", fixture.db_path }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, with_db.code);
    try testing.expect(contains(with_db.stderr, "--record does not take --db"));

    const with_format = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path, "--format", "kv" }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, with_format.code);
    try testing.expect(contains(with_format.stderr, "--record supports --format human or json, not kv"));

    const threshold_only = callRun(testing.allocator, &.{ "Qenome", "--db", fixture.db_path, "--select", fixture.select_path, "--index-sql", fixture.index_path, "--n-plus-one-threshold", "3" }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, threshold_only.code);
    try testing.expect(contains(threshold_only.stderr, "--n-plus-one-threshold is only used with --record"));

    const bad_threshold = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path, "--n-plus-one-threshold", "1" }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, bad_threshold.code);
    try testing.expect(contains(bad_threshold.stderr, "--n-plus-one-threshold expects 0 (off) or an integer from 2 to 1000000"));
    try testing.expectError(error.FileNotFound, fixture.dir.tmp.dir.statFile(testing.io, "manifest-dir", .{}));

    const positional = callRun(testing.allocator, &.{ "Qenome", "--record", log_path, "--out", out_path, "select.sql" }, fixture.work_parent, &stdout_buffer, &stderr_buffer);
    try testing.expectEqual(ExitCode.usage, positional.code);
    try testing.expect(contains(positional.stderr, "--record takes no database or SQL path"));
}
