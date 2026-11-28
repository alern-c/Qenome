const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const SnapshotDetail = engine.SnapshotDetail;
const StepControl = engine.StepControl;
const Db = engine.Db;
const BindArg = engine.BindArg;
const statementCounters = engine.statementCounters;
const createTestDatabase = engine.createTestDatabase;
const openTestWriter = engine.openTestWriter;
const Fixture = support.Fixture;
const fixture_schema = support.fixture_schema;
const queryInt = support.queryInt;
const prepareBoundSelect = support.prepareBoundSelect;
const plan_schema = support.plan_schema;
const runCounters = support.runCounters;

test "explaining does not change the execution counters" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const sql = "SELECT a FROM t WHERE a IN (SELECT x FROM u WHERE x < ?1)";
    const binds: []const BindArg = &.{.{ .number = 1, .value = .{ .int = 100 } }};
    const plain = try runCounters(&db, sql, binds);

    {
        const reused = try prepareBoundSelect(&db, sql, binds);
        defer _ = sqlite.sqlite3_finalize(reused);
        {
            const previous = db.enterMode(.user_select);
            defer db.mode = previous;
            try testing.expectEqual(@as(c_int, sqlite.SQLITE_OK), sqlite.sqlite3_stmt_explain(reused, 2));
            while (sqlite.sqlite3_step(reused) == sqlite.SQLITE_ROW) {}
            _ = sqlite.sqlite3_reset(reused);
            try testing.expectEqual(@as(c_int, sqlite.SQLITE_OK), sqlite.sqlite3_stmt_explain(reused, 0));
        }
        var cancel = std.atomic.Value(bool).init(false);
        var control = StepControl.init(testing.io, 0, &cancel);
        _ = try db.stepAll(reused, &control, null);
        const counters = statementCounters(reused);
        try testing.expectEqual(plain.fullscan_steps, counters.fullscan_steps);
        try testing.expect(counters.vm_steps > plain.vm_steps);
    }

    const statement = try prepareBoundSelect(&db, sql, binds);
    defer _ = sqlite.sqlite3_finalize(statement);
    const plan = try db.explainPlan(testing.allocator, sql, binds);
    defer plan.deinit(testing.allocator);
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    _ = try db.stepAll(statement, &control, null);

    try testing.expect(plan.rows.len > 0);
    try testing.expectEqual(plain, statementCounters(statement));
}

const SnapshotFixture = struct {
    tmp: testing.TmpDir,
    source: [:0]u8,
    dest: [:0]u8,

    fn init() !SnapshotFixture {
        var tmp = testing.tmpDir(.{});
        errdefer tmp.cleanup();
        try tmp.dir.writeFile(testing.io, .{ .sub_path = "source.db", .data = "" });
        const source = try tmp.dir.realPathFileAlloc(testing.io, "source.db", testing.allocator);
        errdefer testing.allocator.free(source);
        const dir_path = try tmp.dir.realPathFileAlloc(testing.io, ".", testing.allocator);
        defer testing.allocator.free(dir_path);
        const dest = try std.fmt.allocPrintSentinel(testing.allocator, "{s}/baseline.db", .{dir_path}, 0);
        return .{ .tmp = tmp, .source = source, .dest = dest };
    }

    fn deinit(self: *SnapshotFixture) void {
        testing.allocator.free(self.source);
        testing.allocator.free(self.dest);
        self.tmp.cleanup();
    }

    fn read(self: *SnapshotFixture, sub_path: []const u8) ![]u8 {
        return self.tmp.dir.readFileAlloc(testing.io, sub_path, testing.allocator, .unlimited);
    }

    fn exists(self: *SnapshotFixture, sub_path: []const u8) bool {
        self.tmp.dir.access(testing.io, sub_path, .{}) catch return false;
        return true;
    }

    fn snapshot(self: *SnapshotFixture) !void {
        var source: Db = .{};
        try source.openReadOnly(self.source);
        defer source.close() catch unreachable;
        var detail: SnapshotDetail = .{};
        try source.copySnapshotTo(self.dest, &detail);
    }

    fn countRows(path: [:0]const u8) !i64 {
        var copy: Db = .{};
        try copy.openReadOnly(path);
        defer copy.close() catch unreachable;
        return queryInt(&copy, "SELECT count(*) FROM t");
    }
};

const wal_writer_sql: [:0]const u8 =
    \\PRAGMA journal_mode=WAL;
    \\PRAGMA wal_autocheckpoint=0;
    \\CREATE TABLE t(a INTEGER);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000) INSERT INTO t SELECT x FROM c;
;

test "snapshot of a wal database includes frames not yet checkpointed" {
    var fixture = try SnapshotFixture.init();
    defer fixture.deinit();
    const writer = try openTestWriter(fixture.source, wal_writer_sql);
    defer _ = sqlite.sqlite3_close(writer);

    try fixture.snapshot();
    try testing.expectEqual(@as(i64, 1000), try SnapshotFixture.countRows(fixture.dest));

    const main_only = try fixture.read("source.db");
    defer testing.allocator.free(main_only);
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "main-only.db", .data = main_only });
    const main_only_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "main-only.db", testing.allocator);
    defer testing.allocator.free(main_only_path);
    try testing.expectError(error.StatementInvalid, SnapshotFixture.countRows(main_only_path));
}

test "baseline uses the rollback journal" {
    var fixture = try SnapshotFixture.init();
    defer fixture.deinit();
    const writer = try openTestWriter(fixture.source, wal_writer_sql);
    defer _ = sqlite.sqlite3_close(writer);

    try fixture.snapshot();

    const bytes = try fixture.read("baseline.db");
    defer testing.allocator.free(bytes);
    try testing.expectEqual(@as(u8, 1), bytes[18]);
    try testing.expectEqual(@as(u8, 1), bytes[19]);
    try testing.expect(!fixture.exists("baseline.db-wal"));
    try testing.expect(!fixture.exists("baseline.db-shm"));
}

test "source db and wal bytes are unchanged by the snapshot" {
    var fixture = try SnapshotFixture.init();
    defer fixture.deinit();
    const writer = try openTestWriter(fixture.source, wal_writer_sql);
    defer _ = sqlite.sqlite3_close(writer);

    const main_before = try fixture.read("source.db");
    defer testing.allocator.free(main_before);
    const wal_before = try fixture.read("source.db-wal");
    defer testing.allocator.free(wal_before);
    try testing.expect(wal_before.len > 0);

    try fixture.snapshot();

    const main_after = try fixture.read("source.db");
    defer testing.allocator.free(main_after);
    const wal_after = try fixture.read("source.db-wal");
    defer testing.allocator.free(wal_after);
    try testing.expectEqualSlices(u8, main_before, main_after);
    try testing.expectEqualSlices(u8, wal_before, wal_after);
}

test "snapshot of a quiescent wal database" {
    var fixture = try SnapshotFixture.init();
    defer fixture.deinit();
    const writer = try openTestWriter(fixture.source, wal_writer_sql);
    try testing.expectEqual(sqlite.SQLITE_OK, sqlite.sqlite3_close(writer));
    try testing.expect(!fixture.exists("source.db-wal"));
    const main_before = try fixture.read("source.db");
    defer testing.allocator.free(main_before);
    try testing.expectEqual(@as(u8, 2), main_before[18]);

    try fixture.snapshot();

    try testing.expectEqual(@as(i64, 1000), try SnapshotFixture.countRows(fixture.dest));
    const main_after = try fixture.read("source.db");
    defer testing.allocator.free(main_after);
    try testing.expectEqualSlices(u8, main_before, main_after);
}

test "busy source is reported" {
    var fixture = try SnapshotFixture.init();
    defer fixture.deinit();
    try createTestDatabase(fixture.source, fixture_schema);

    var source: Db = .{};
    try source.openReadOnly(fixture.source);
    defer source.close() catch unreachable;

    const writer = try openTestWriter(fixture.source, "BEGIN EXCLUSIVE; INSERT INTO t VALUES (9, 'w');");
    defer _ = sqlite.sqlite3_close(writer);

    var detail: SnapshotDetail = .{};
    try testing.expectError(error.SourceBusy, source.copySnapshotTo(fixture.dest, &detail));
    try testing.expect(detail.text().len > 0);
    try fixture.tmp.dir.deleteFile(testing.io, "baseline.db");
}
