const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const Mode = engine.Mode;
const InterruptReason = engine.InterruptReason;
const StepControl = engine.StepControl;
const Db = engine.Db;
const bindAll = engine.bindAll;
const columnText = engine.columnText;
const Fixture = support.Fixture;
const queryInt = support.queryInt;
const prepareBoundSelect = support.prepareBoundSelect;

test "read-only connection reports db_readonly==1" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectEqual(@as(c_int, 1), sqlite.sqlite3_db_readonly(db.handle, "main"));
}

test "single statement select is accepted" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try db.checkSelect("SELECT 1");
    try db.checkSelect("SELECT count(abs(a)) FROM t WHERE b IS NOT NULL");
    try db.checkSelect("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3) SELECT count(*) FROM c");
    try db.checkSelect("SELECT 1; -- a trailing comment is not a second statement");
    try db.checkSelect("SELECT 1;;");
    try db.checkSelect("SELECT \"a\" FROM t");

    try testing.expectEqual(Mode.internal, db.mode);
}

test "multiple statements are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.MultipleStatements, db.checkSelect("SELECT 1; SELECT 2"));
    try testing.expectError(error.MultipleStatements, db.checkSelect("SELECT 1; INSERT INTO t VALUES (4, 'w')"));
    try testing.expectError(error.MultipleStatements, db.checkSelect("SELECT 1; nonsense"));
    try testing.expectError(error.MultipleStatements, db.checkCreateIndex("CREATE INDEX idx_multi ON t(a); DROP TABLE t"));
}

test "empty or comment-only input is rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.EmptyStatement, db.checkSelect(""));
    try testing.expectError(error.EmptyStatement, db.checkSelect("  \n\t "));
    try testing.expectError(error.EmptyStatement, db.checkSelect("-- nothing to run\n"));
    try testing.expectError(error.EmptyStatement, db.checkSelect("/* nothing to run */"));
    try testing.expectError(error.EmptyStatement, db.checkSelect(";"));
    try testing.expectError(error.EmptyStatement, db.checkCreateIndex(""));
}

test "write statements are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const writes = [_][:0]const u8{
        "INSERT INTO t VALUES (4, 'w')",
        "INSERT INTO t SELECT a, b FROM t",
        "UPDATE t SET a = 9",
        "DELETE FROM t",
        "CREATE TABLE u(x)",
        "DROP TABLE t",
        "DROP INDEX existing_idx",
        "ALTER TABLE t RENAME TO z",
        "REINDEX",
        "ANALYZE",
        "CREATE VIEW v AS SELECT a FROM t",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE INDEX idx_select_slot ON t(a)",
    };
    for (writes) |sql| try testing.expectError(error.StatementRejected, db.checkSelect(sql));
}

test "non-select read-only statements are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statements = [_][:0]const u8{
        "PRAGMA table_info(t)",
        "PRAGMA query_only",
        "ATTACH DATABASE 'other.db' AS other",
        "DETACH DATABASE other",
        "BEGIN",
        "COMMIT",
        "SAVEPOINT s1",
    };
    for (statements) |sql| try testing.expectError(error.StatementRejected, db.checkSelect(sql));
}

test "candidate create index is validated without being applied" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try db.checkCreateIndex("CREATE INDEX idx_new ON t(a)");
    try testing.expectEqual(
        @as(i64, 0),
        try queryInt(&db, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_new'"),
    );
    try db.checkCreateIndex("CREATE INDEX idx_new ON t(a)");
    try db.checkCreateIndex("CREATE UNIQUE INDEX idx_unique ON t(abs(a)) WHERE b IS NOT NULL");
    try testing.expectEqual(
        @as(i64, 0),
        try queryInt(&db, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_unique'"),
    );
    try testing.expectEqual(Mode.internal, db.mode);
}

test "candidate create index with an existing name is rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX existing_idx ON t(a)"));
    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE UNIQUE INDEX existing_idx ON t(b)"));
    try testing.expectError(
        error.StatementNotCreateIndex,
        db.checkCreateIndex("CREATE INDEX IF NOT EXISTS existing_idx ON t(b)"),
    );
}

test "double quoted unknown columns are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.StatementInvalid, db.checkSelect("SELECT \"nope\" FROM t"));
    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX idx_dqs ON t(\"nope\")"));
    try db.checkSelect("SELECT \"a\" FROM t");
    try db.checkSelect("SELECT 'nope' FROM t");
}

test "explain statements are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.StatementRejected, db.checkSelect("EXPLAIN SELECT 1"));
    try testing.expectError(error.StatementRejected, db.checkSelect("EXPLAIN QUERY PLAN SELECT * FROM t"));
    try testing.expectError(error.StatementRejected, db.checkCreateIndex("EXPLAIN CREATE INDEX idx_explain ON t(a)"));
    try testing.expectError(
        error.StatementRejected,
        db.checkCreateIndex("EXPLAIN QUERY PLAN CREATE INDEX idx_explain ON t(a)"),
    );
    try testing.expectEqual(
        @as(i64, 0),
        try queryInt(&db, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_explain'"),
    );
}

test "final authorizer checks reject statements without the expected evidence" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.StatementNotReadOnly, db.checkSelect("VACUUM"));
    try testing.expectError(error.StatementNotCreateIndex, db.checkCreateIndex("VACUUM"));
}

test "a failed open leaves the connection closed" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(testing.io, .{ .sub_path = "missing.db", .data = "" });
    const path = try tmp.dir.realPathFileAlloc(testing.io, "missing.db", testing.allocator);
    defer testing.allocator.free(path);
    try tmp.dir.deleteFile(testing.io, "missing.db");

    var db: Db = .{};
    try testing.expectError(error.OpenFailed, db.openReadOnly(path));
    try testing.expect(db.handle == null);
}

test "a failed close keeps the connection for the caller" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);

    const statement = (try db.prepareSingle("PRAGMA query_only")) orelse return error.TestFixtureFailed;
    try testing.expectError(error.CloseFailed, db.close());
    try testing.expect(db.handle != null);
    _ = sqlite.sqlite3_finalize(statement);
    try db.close();
    try testing.expect(db.handle == null);
}

test "candidate ddl that is not create index is rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statements = [_][:0]const u8{
        "SELECT 1",
        "VALUES(1)",
        "CREATE TABLE u(x)",
        "DROP INDEX existing_idx",
        "DROP TABLE t",
        "ALTER TABLE t RENAME TO z",
        "REINDEX",
        "REINDEX existing_idx",
        "ANALYZE",
        "CREATE VIEW v AS SELECT a FROM t",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END",
        "INSERT INTO t VALUES (4, 'w')",
        "PRAGMA table_info(t)",
        "ATTACH DATABASE 'other.db' AS other",
        "BEGIN",
    };
    for (statements) |sql| try testing.expectError(error.StatementRejected, db.checkCreateIndex(sql));

    try testing.expectError(
        error.StatementInvalid,
        db.checkCreateIndex("INSERT INTO sqlite_master VALUES (1, 2, 3, 4, 5)"),
    );
}

test "candidate create index on unknown table or column is rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX idx_missing ON nope(a)"));
    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX idx_badcol ON t(nope)"));
    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX idx_syntax ON t("));
}

test "authorizer logs only allowlisted actions for select and ddl" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try db.checkSelect("SELECT count(abs(a)) FROM t");
    const select_actions = db.observedActions();
    try testing.expect(select_actions.len > 0);
    for (select_actions, 0..) |action_code, index| {
        const allowed = switch (action_code) {
            sqlite.SQLITE_SELECT, sqlite.SQLITE_READ, sqlite.SQLITE_FUNCTION, sqlite.SQLITE_RECURSIVE => true,
            else => false,
        };
        if (!allowed) std.debug.print("select action {d} at index {d} is not allowlisted\n", .{ action_code, index });
        try testing.expect(allowed);
    }

    try db.checkCreateIndex("CREATE INDEX idx_log ON t(abs(a))");
    const ddl_actions = db.observedActions();
    try testing.expect(ddl_actions.len > 0);
    var saw_create_index = false;
    for (ddl_actions) |action_code| {
        if (action_code == sqlite.SQLITE_CREATE_INDEX) saw_create_index = true;
        const allowed = switch (action_code) {
            sqlite.SQLITE_CREATE_INDEX,
            sqlite.SQLITE_READ,
            sqlite.SQLITE_FUNCTION,
            sqlite.SQLITE_INSERT,
            sqlite.SQLITE_REINDEX,
            => true,
            else => false,
        };
        if (!allowed) std.debug.print("ddl action {d} is not allowlisted\n", .{action_code});
        try testing.expect(allowed);
    }
    try testing.expect(saw_create_index);

    try testing.expectError(error.StatementRejected, db.checkSelect("INSERT INTO t VALUES (4, 'w')"));
    try testing.expectEqualSlices(c_int, &.{sqlite.SQLITE_INSERT}, db.observedActions());
    try db.checkSelect("SELECT 1");
    try testing.expectEqualSlices(c_int, &.{sqlite.SQLITE_SELECT}, db.observedActions());
}

test "stepping a candidate create index fails with SQLITE_READONLY" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const previous = db.enterMode(.user_ddl);
    defer db.mode = previous;

    const statement = (try db.prepareSingle("CREATE INDEX idx_step ON t(a)")) orelse
        return error.TestFixtureFailed;
    try testing.expectEqual(@as(c_int, 0), sqlite.sqlite3_stmt_readonly(statement));
    try testing.expectEqual(sqlite.SQLITE_READONLY, sqlite.sqlite3_step(statement));
    _ = sqlite.sqlite3_finalize(statement);

    try testing.expectEqual(
        @as(i64, 0),
        try queryInt(&db, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_step'"),
    );
}

test "typed binds keep their declared type" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(
        &db,
        "SELECT typeof(?1), typeof(?2), typeof(?3), typeof(?4), ?1, ?2, ?3, ?4 IS NULL",
        &.{
            .{ .number = 1, .value = .{ .int = 1234 } },
            .{ .number = 2, .value = .{ .real = 2.5 } },
            .{ .number = 3, .value = .{ .text = "ok" } },
            .{ .number = 4, .value = .null },
        },
    );
    defer _ = sqlite.sqlite3_finalize(statement);

    try testing.expectEqual(@as(c_int, sqlite.SQLITE_ROW), sqlite.sqlite3_step(statement));
    try testing.expectEqualStrings("integer", columnText(statement, 0));
    try testing.expectEqualStrings("real", columnText(statement, 1));
    try testing.expectEqualStrings("text", columnText(statement, 2));
    try testing.expectEqualStrings("null", columnText(statement, 3));
    try testing.expectEqual(@as(i64, 1234), sqlite.sqlite3_column_int64(statement, 4));
    try testing.expectEqual(@as(f64, 2.5), sqlite.sqlite3_column_double(statement, 5));
    try testing.expectEqualStrings("ok", columnText(statement, 6));
    try testing.expectEqual(@as(i64, 1), sqlite.sqlite3_column_int64(statement, 7));
}

test "duplicate or out-of-range bind numbers are rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try db.prepareSelect("SELECT ?1, ?2");
    defer _ = sqlite.sqlite3_finalize(statement);

    try testing.expectError(
        error.DuplicateBindNumber,
        bindAll(statement, &.{ .{ .number = 1, .value = .null }, .{ .number = 1, .value = .null } }),
    );
    try testing.expectError(
        error.BindNumberOutOfRange,
        bindAll(statement, &.{.{ .number = 0, .value = .null }}),
    );
    try testing.expectError(
        error.BindNumberOutOfRange,
        bindAll(statement, &.{.{ .number = 3, .value = .null }}),
    );
}

test "bind numbers must cover 1..parameter_count" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try db.prepareSelect("SELECT ?3");
    defer _ = sqlite.sqlite3_finalize(statement);

    try testing.expectError(
        error.MissingBindNumber,
        bindAll(statement, &.{.{ .number = 3, .value = .null }}),
    );
    try testing.expectError(
        error.MissingBindNumber,
        bindAll(statement, &.{
            .{ .number = 1, .value = .null },
            .{ .number = 3, .value = .null },
        }),
    );

    try bindAll(statement, &.{
        .{ .number = 1, .value = .{ .int = 10 } },
        .{ .number = 2, .value = .{ .int = 20 } },
        .{ .number = 3, .value = .{ .int = 30 } },
    });
    try testing.expectEqual(@as(c_int, sqlite.SQLITE_ROW), sqlite.sqlite3_step(statement));
    try testing.expectEqual(@as(i64, 30), sqlite.sqlite3_column_int64(statement, 0));
}

test "parameter count mismatch is rejected" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const no_parameters = try db.prepareSelect("SELECT 1");
    defer _ = sqlite.sqlite3_finalize(no_parameters);
    try bindAll(no_parameters, &.{});
    try testing.expectError(
        error.ParameterCountMismatch,
        bindAll(no_parameters, &.{.{ .number = 1, .value = .null }}),
    );

    const one_parameter = try db.prepareSelect("SELECT ?1");
    defer _ = sqlite.sqlite3_finalize(one_parameter);
    try testing.expectError(
        error.ParameterCountMismatch,
        bindAll(one_parameter, &.{
            .{ .number = 1, .value = .null },
            .{ .number = 2, .value = .null },
        }),
    );
}

test "the vendored parameter limit matches the pinned bound" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try testing.expectEqual(
        @as(c_int, @intCast(sqlite.max_parameter_number)),
        sqlite.sqlite3_limit(db.handle, sqlite.SQLITE_LIMIT_VARIABLE_NUMBER, -1),
    );
}

test "stepping a select that SQLite re-prepares keeps working" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');
        \\CREATE INDEX idx_b ON t(b);
    );
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(&db, "SELECT b FROM t WHERE b LIKE ?1", &.{
        .{ .number = 1, .value = .{ .text = "x%" } },
    });
    defer _ = sqlite.sqlite3_finalize(statement);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expectEqual(@as(u64, 1), try db.stepAll(statement, &control, null));
    try testing.expectEqual(Mode.internal, db.mode);
}

const heavy_select: [:0]const u8 =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000000) SELECT count(*) FROM c";

const bounded_select: [:0]const u8 =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 200000) SELECT count(*) FROM c";

test "time limit interrupts a heavy select (timeout)" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(&db, heavy_select, &.{});
    defer _ = sqlite.sqlite3_finalize(statement);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 1, &cancel);
    try testing.expectError(error.Timeout, db.stepAll(statement, &control, null));
    try testing.expectEqual(InterruptReason.timeout, control.reason.?);

    cancel.store(true, .monotonic);
    const probe = try prepareBoundSelect(&db, bounded_select, &.{});
    defer _ = sqlite.sqlite3_finalize(probe);
    try testing.expectEqual(sqlite.SQLITE_ROW, sqlite.sqlite3_step(probe));
}

test "a heavy select inside the time limit finishes (positive control)" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(&db, bounded_select, &.{});
    defer _ = sqlite.sqlite3_finalize(statement);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 60_000, &cancel);
    try testing.expectEqual(@as(u64, 1), try db.stepAll(statement, &control, null));
    try testing.expect(control.reason == null);
}

test "cancel flag interrupts a heavy select (signal)" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(&db, heavy_select, &.{});
    defer _ = sqlite.sqlite3_finalize(statement);

    var cancel = std.atomic.Value(bool).init(true);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expectError(error.Interrupted, db.stepAll(statement, &control, null));
    try testing.expectEqual(InterruptReason.signal, control.reason.?);
    try testing.expectEqual(Mode.internal, db.mode);
}
