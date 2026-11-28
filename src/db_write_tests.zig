const std = @import("std");
const sqlite = @import("sqlite.zig");
const Io = std.Io;
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const StepControl = engine.StepControl;
const Db = engine.Db;
const Counters = engine.Counters;
const takeCounters = engine.takeCounters;
const Fixture = support.Fixture;
const queryInt = support.queryInt;

const WriteCounts = struct {
    rows: u64,
    counters: Counters,
    changes: u64,
    total_changes: u64,
};

fn runWrite(database: *Db, sql: [:0]const u8, control: *StepControl) !WriteCounts {
    const statement = try database.prepareWrite(sql);
    defer _ = sqlite.sqlite3_finalize(statement);
    try database.beginWrite(control);
    const total_before = database.totalChanges();
    const rows = try database.stepDml(statement, control, null);
    const counters = takeCounters(statement);
    const changes = database.changes();
    const total_after = database.totalChanges();
    try database.rollbackWrite();
    return .{ .rows = rows, .counters = counters, .changes = changes, .total_changes = total_after - total_before };
}

test "a writable connection opens the sandbox database for writing" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;

    try testing.expectEqual(@as(c_int, 0), sqlite.sqlite3_db_readonly(database.handle, "main"));
}

test "one insert counts the table, its secondary index, and its trigger, then rolls back" {
    const schema =
        \\CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
        \\CREATE INDEX ix_b ON t(b);
        \\CREATE TABLE log(x INTEGER);
        \\CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO log VALUES(new.a); END;
        \\INSERT INTO t VALUES (1, 'x');
    ;
    var fixture = try Fixture.initWithSchema(testing.allocator, schema);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);

    const counts = try runWrite(&database, "INSERT INTO t VALUES (2, 'y')", &control);
    try testing.expectEqual(@as(u64, 0), counts.rows);
    try testing.expectEqual(@as(u32, 3), counts.counters.rows_written);
    try testing.expectEqual(@as(u64, 1), counts.changes);
    try testing.expectEqual(@as(u64, 2), counts.total_changes);
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM t"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM log"));
}

test "a foreign key cascade is counted and rolled back" {
    const schema =
        \\CREATE TABLE p(id INTEGER PRIMARY KEY);
        \\CREATE TABLE c(id INTEGER PRIMARY KEY, pid INTEGER REFERENCES p(id) ON DELETE CASCADE);
        \\CREATE INDEX ix_c_pid ON c(pid);
        \\INSERT INTO p VALUES (1);
        \\INSERT INTO c VALUES (10, 1), (11, 1);
    ;
    var fixture = try Fixture.initWithSchema(testing.allocator, schema);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);

    const counts = try runWrite(&database, "DELETE FROM p WHERE id = 1", &control);
    try testing.expectEqual(@as(u32, 3), counts.counters.rows_written);
    try testing.expectEqual(@as(u64, 1), counts.changes);
    try testing.expectEqual(@as(u64, 3), counts.total_changes);
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM p"));
    try testing.expectEqual(@as(i64, 2), try queryInt(&database, "SELECT count(*) FROM c"));
}

test "insert or replace is rolled back with its implicit delete" {
    const schema =
        \\CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
        \\CREATE INDEX ix_b ON t(b);
        \\INSERT INTO t VALUES (1, 'x');
    ;
    var fixture = try Fixture.initWithSchema(testing.allocator, schema);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);

    const counts = try runWrite(&database, "INSERT OR REPLACE INTO t(a, b) VALUES (1, 'y')", &control);
    try testing.expectEqual(@as(u32, 2), counts.counters.rows_written);
    try testing.expectEqual(@as(u64, 1), counts.changes);
    try testing.expectEqual(@as(u64, 1), counts.total_changes);
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM t"));
    try testing.expectEqual(@as(?i64, 1), try firstRowInt64(&database, "SELECT count(*) FROM t WHERE b = 'x'"));
}

fn firstRowInt64(database: *Db, sql: [:0]const u8) !?i64 {
    const statement = try database.prepareSelect(sql);
    defer _ = sqlite.sqlite3_finalize(statement);
    return switch (sqlite.sqlite3_step(statement)) {
        sqlite.SQLITE_ROW => sqlite.sqlite3_column_int64(statement, 0),
        else => error.TestFixtureFailed,
    };
}

test "autoincrement sqlite_sequence returns to its old value after rollback" {
    const schema =
        \\CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT);
        \\INSERT INTO t(b) VALUES ('x');
    ;
    var fixture = try Fixture.initWithSchema(testing.allocator, schema);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);

    const counts = try runWrite(&database, "INSERT INTO t(b) VALUES ('y')", &control);
    try testing.expectEqual(@as(u32, 2), counts.counters.rows_written);
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT seq FROM sqlite_sequence WHERE name = 't'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM t"));
}

test "a repeated write after rollback reports the same counters" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);

    const first = try runWrite(&database, "UPDATE t SET b = b || '!' WHERE a = 2", &control);
    const second = try runWrite(&database, "UPDATE t SET b = b || '!' WHERE a = 2", &control);
    try testing.expect(std.meta.eql(first.counters, second.counters));
    try testing.expectEqual(first.changes, second.changes);
    try testing.expectEqual(first.total_changes, second.total_changes);
    try testing.expectEqual(@as(i64, 1), try queryInt(&database, "SELECT count(*) FROM t WHERE b = 'y'"));
}

test "a write plan is read without changing rows" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();

    const plan = try database.explainDml(arena_state.allocator(), "UPDATE t SET b = 'q' WHERE a = 1", &.{}, &control);
    try testing.expect(plan.rows.len > 0);
    try testing.expectEqual(@as(i64, 3), try queryInt(&database, "SELECT count(*) FROM t"));
}

test "a non-write statement is rejected before it runs" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;

    try testing.expectError(error.StatementNotWrite, database.checkWrite("SELECT 1"));
    try testing.expectError(error.StatementNotWrite, database.checkWrite("VACUUM"));
    try testing.expectError(error.StatementNotWrite, database.checkWrite("CREATE TABLE u(x)"));
    try testing.expectError(error.StatementNotWrite, database.checkWrite("PRAGMA user_version = 1"));
    try testing.expectError(error.StatementNotWrite, database.checkWrite("WITH c AS (SELECT 1) SELECT * FROM c"));
    try testing.expectError(error.MultipleStatements, database.checkWrite("INSERT INTO t VALUES (4, 'w'); SELECT 1"));
    try testing.expectError(error.StatementNotWrite, database.checkWrite("EXPLAIN INSERT INTO t VALUES (4, 'w')"));
}

test "a write records the clues that make its effect incomparable" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;

    const random_statement = try database.prepareWrite("INSERT INTO t SELECT a, b FROM t WHERE random() > 0");
    defer _ = sqlite.sqlite3_finalize(random_statement);
    try testing.expectEqualStrings("random", database.clues.nondeterministic_function.?);

    const schema_statement = try database.prepareWrite("INSERT INTO t SELECT name, sql FROM sqlite_master");
    defer _ = sqlite.sqlite3_finalize(schema_statement);
    try testing.expect(database.clues.schema_table != null);
}

test "a new write run starts a fresh time limit" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 30000, &cancel);
    control.start();
    control.deadline_ns = Io.Clock.now(.awake, testing.io).nanoseconds - 1;

    const counts = try runWrite(&database, "INSERT INTO t VALUES (4, 'w')", &control);
    try testing.expectEqual(@as(u64, 1), counts.changes);
}

test "a cancelled write does not start a transaction" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var database: Db = .{};
    try database.openWritable(fixture.path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(true);
    var control = StepControl.init(testing.io, 30000, &cancel);

    try testing.expectError(error.Interrupted, database.beginWrite(&control));
    try testing.expectEqual(@as(c_int, 1), sqlite.sqlite3_get_autocommit(database.handle));
}
