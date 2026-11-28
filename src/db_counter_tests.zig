const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const StepControl = engine.StepControl;
const Db = engine.Db;
const BindArg = engine.BindArg;
const Counters = engine.Counters;
const statementCounters = engine.statementCounters;
const mentionsLimitOrOffset = engine.mentionsLimitOrOffset;
const openTestWriter = engine.openTestWriter;
const Fixture = support.Fixture;
const runCounters = support.runCounters;

test "limit scan skips strings, comments, quoted identifiers, and bind names" {
    const without = [_][]const u8{
        "SELECT 'LIMIT 1' FROM t",
        "SELECT 'it''s LIMIT' FROM t",
        "SELECT a FROM t -- LIMIT 1",
        "SELECT a FROM t /* LIMIT 1 */",
        "SELECT \"limit\" FROM t",
        "SELECT [limit] FROM t",
        "SELECT `offset` FROM t",
        "SELECT a FROM t WHERE a = :limit OR a = @offset OR a = $limit",
        "SELECT * FROM t WHERE a = :1limit",
        "SELECT * FROM t WHERE a = @1limit",
        "SELECT * FROM t WHERE a = $1limit",
        "SELECT 1limit",
        "SELECT 0x1Flimit",
        "SELECT limited, offsets FROM t",
        "SELECT a FROM t /* unclosed LIMIT",
    };
    for (without) |sql| try testing.expect(!mentionsLimitOrOffset(sql));

    const with = [_][]const u8{
        "SELECT a FROM t LIMIT 1",
        "select a from t limit 1 offset 2",
        "SELECT a FROM t WHERE a IN (SELECT a FROM t LIMIT 2)",
        "SELECT offset FROM t",
        "SELECT a FROM t\nLIMIT\t1",
        "SELECT 'x' FROM t LIMIT(1)",
        "SELECT a FROM t LIMIT:n",
        "SELECT a FROM t LIMIT 1 OFFSET@o",
        "SELECT a FROM t WHERE a > ?1LIMIT 2",
    };
    for (with) |sql| try testing.expect(mentionsLimitOrOffset(sql));
}

fn runWriteCounters(path: [:0]const u8, sql: [:0]const u8) !Counters {
    var handle: ?*sqlite.sqlite3 = null;
    if (sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_CREATE, null) != sqlite.SQLITE_OK) return error.TestFixtureFailed;
    defer _ = sqlite.sqlite3_close(handle);
    var statement: ?*sqlite.sqlite3_stmt = null;
    if (sqlite.sqlite3_prepare_v2(handle, sql.ptr, -1, &statement, null) != sqlite.SQLITE_OK) return error.TestFixtureFailed;
    defer _ = sqlite.sqlite3_finalize(statement);
    while (true) switch (sqlite.sqlite3_step(statement)) {
        sqlite.SQLITE_DONE => return statementCounters(statement.?),
        else => return error.TestFixtureFailed,
    };
}

const wide_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000)
    \\INSERT INTO t SELECT x, 'v' || (x % 500) FROM c;
;

const wide_indexed_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000)
    \\INSERT INTO t SELECT x, 'v' || (x % 500) FROM c;
    \\CREATE INDEX idx_b ON t(b);
;

test "rows read falls from 100000 on a full scan to 201 with one seek and 200 index steps" {
    var plain = try Fixture.initWithSchema(testing.allocator, wide_schema);
    defer plain.deinit();
    var indexed = try Fixture.initWithSchema(testing.allocator, wide_indexed_schema);
    defer indexed.deinit();

    const binds = [_]BindArg{.{ .number = 1, .value = .{ .text = "v1" } }};
    var scan_db: Db = .{};
    try scan_db.openReadOnly(plain.path);
    defer scan_db.close() catch unreachable;
    var search_db: Db = .{};
    try search_db.openReadOnly(indexed.path);
    defer search_db.close() catch unreachable;

    const scan = try runCounters(&scan_db, "SELECT a FROM t WHERE b = ?1", &binds);
    const search = try runCounters(&search_db, "SELECT a FROM t WHERE b = ?1", &binds);
    try testing.expectEqual(@as(u32, 100_000), scan.rows_read);
    try testing.expectEqual(@as(u32, 201), search.rows_read);
    try testing.expectEqual(@as(u32, 99_999), scan.fullscan_steps);
    try testing.expectEqual(@as(u32, 0), search.fullscan_steps);
    try testing.expectEqual(@as(u32, 0), scan.rows_written);
    try testing.expectEqual(@as(u32, 0), search.rows_written);
}

test "rows written counts one per table row and one more per secondary index" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(testing.io, .{ .sub_path = "flat.db", .data = "" });
    try tmp.dir.writeFile(testing.io, .{ .sub_path = "indexed.db", .data = "" });
    const flat_path = try tmp.dir.realPathFileAlloc(testing.io, "flat.db", testing.allocator);
    defer testing.allocator.free(flat_path);
    const index_path = try tmp.dir.realPathFileAlloc(testing.io, "indexed.db", testing.allocator);
    defer testing.allocator.free(index_path);

    const flat_writer = try openTestWriter(flat_path, "CREATE TABLE t(a INTEGER);");
    try testing.expectEqual(sqlite.SQLITE_OK, sqlite.sqlite3_close(flat_writer));
    const index_writer = try openTestWriter(index_path, "CREATE TABLE t(a INTEGER); CREATE INDEX ix_a ON t(a);");
    try testing.expectEqual(sqlite.SQLITE_OK, sqlite.sqlite3_close(index_writer));

    const insert_thousand =
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
        \\INSERT INTO t SELECT x FROM c;
    ;
    try testing.expectEqual(@as(u32, 1000), (try runWriteCounters(flat_path, insert_thousand)).rows_written);
    try testing.expectEqual(@as(u32, 2000), (try runWriteCounters(index_path, insert_thousand)).rows_written);
}

test "table warning checks target stats and actual bounded cardinality" {
    const schema =
        \\CREATE TABLE t(a INTEGER);
        \\CREATE TABLE other(a INTEGER);
        \\INSERT INTO other VALUES(1);
        \\ANALYZE other;
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1000) INSERT INTO t SELECT x FROM c;
    ;
    var fixture = try Fixture.initWithSchema(testing.allocator, schema);
    defer fixture.deinit();
    var database: Db = .{};
    try database.openReadOnly(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);
    const warnings = try database.tableWarnings(testing.allocator, "t", &control);
    try testing.expect(warnings.no_analyze_stats and !warnings.data_too_small and warnings.rows == 1000);
    const other = try database.tableWarnings(testing.allocator, "other", &control);
    try testing.expect(!other.no_analyze_stats);
    try testing.expect(other.data_too_small);
}
