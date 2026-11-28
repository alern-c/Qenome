const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const StepControl = engine.StepControl;
const Clues = engine.Clues;
const Db = engine.Db;
const nondeterministic_functions = engine.nondeterministic_functions;
const time_functions = engine.time_functions;
const order_dependent_functions = engine.order_dependent_functions;
const findName = engine.findName;
const Fixture = support.Fixture;
const prepareBoundSelect = support.prepareBoundSelect;

test "the candidate index name is kept for the INDEXED BY message" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    try db.checkCreateIndex("CREATE INDEX \"Idx New\" ON t(b)");
    try testing.expectEqualStrings("Idx New", db.candidateIndexName().?);
    try testing.expectError(error.StatementInvalid, db.checkCreateIndex("CREATE INDEX existing_idx ON t(b)"));
}

const clue_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y');
    \\CREATE VIEW v AS SELECT random() AS r, a FROM t;
    \\CREATE VIEW v2 AS SELECT a FROM v;
    \\CREATE VIEW vs AS SELECT name FROM sqlite_master;
    \\CREATE VIEW k AS SELECT 1 AS one;
    \\CREATE VIEW vl AS SELECT a FROM t LIMIT 1;
    \\CREATE INDEX idx_a ON t(a);
    \\ANALYZE;
;

fn cluesOf(db: *Db, sql: [:0]const u8) !Clues {
    const statement = try db.prepareSelect(sql);
    _ = sqlite.sqlite3_finalize(statement);
    return db.clues;
}

test "authorizer records nondeterministic functions without denying" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const cases = [_]struct { sql: [:0]const u8, name: []const u8 }{
        .{ .sql = "SELECT RANDOM()", .name = "random" },
        .{ .sql = "SELECT a FROM t WHERE a > abs(random())", .name = "random" },
        .{ .sql = "SELECT a FROM t ORDER BY randomblob(1)", .name = "randomblob" },
        .{ .sql = "SELECT (SELECT changes()) FROM t", .name = "changes" },
        .{ .sql = "WITH c AS (SELECT total_changes() AS n) SELECT n FROM c", .name = "total_changes" },
        .{ .sql = "SELECT a FROM v2", .name = "random" },
        .{ .sql = "SELECT count(*) FROM v", .name = "random" },
    };
    for (cases) |case| {
        const clues = try cluesOf(&db, case.sql);
        try testing.expectEqualStrings(case.name, clues.nondeterministic_function.?);
        try testing.expect(clues.alwaysIncomparable());
    }
}

test "date and time functions are recorded as mismatch-only" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const cases = [_]struct { sql: [:0]const u8, name: []const u8 }{
        .{ .sql = "SELECT current_timestamp", .name = "current_timestamp" },
        .{ .sql = "SELECT DATE()", .name = "date" },
        .{ .sql = "WITH c AS (SELECT datetime('now') AS d) SELECT d FROM c", .name = "datetime" },
        .{ .sql = "SELECT a FROM t WHERE date(b) IS NULL", .name = "date" },
        .{ .sql = "SELECT strftime('%Y', b) FROM t GROUP BY 1", .name = "strftime" },
    };
    for (cases) |case| {
        const clues = try cluesOf(&db, case.sql);
        try testing.expectEqualStrings(case.name, clues.time_function.?);
        try testing.expect(!clues.alwaysIncomparable());
    }
}

test "order-dependent aggregates and window functions are recorded as mismatch-only" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const cases = [_]struct { sql: [:0]const u8, name: []const u8 }{
        .{ .sql = "SELECT SUM(a) FROM t", .name = "sum" },
        .{ .sql = "SELECT sum(a) OVER () FROM t", .name = "sum" },
        .{ .sql = "SELECT group_concat(b ORDER BY b) FROM t", .name = "group_concat" },
        .{ .sql = "SELECT string_agg(b, ',') FROM t", .name = "string_agg" },
        .{ .sql = "SELECT row_number() OVER (ORDER BY a) FROM t", .name = "row_number" },
        .{ .sql = "SELECT json_group_array(a) FROM t", .name = "json_group_array" },
    };
    for (cases) |case| {
        const clues = try cluesOf(&db, case.sql);
        try testing.expectEqualStrings(case.name, clues.order_dependent_function.?);
        try testing.expect(!clues.alwaysIncomparable());
    }
}

test "count, rank, min, max, and count filter are not recorded" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const plain = [_][:0]const u8{
        "SELECT count(*) FROM t",
        "SELECT count(*) FILTER (WHERE a > 1) FROM t",
        "SELECT min(a), max(b) FROM t",
        "SELECT rank() OVER (ORDER BY a) FROM t",
        "SELECT lower(b), abs(a), length(b) FROM t WHERE b LIKE 'x%'",
        "SELECT a FROM t",
    };
    for (plain) |sql| {
        const clues = try cluesOf(&db, sql);
        try testing.expectEqual(Clues{}, clues);
    }
}

test "reading schema tables is recorded" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const cases = [_]struct { sql: [:0]const u8, name: []const u8 }{
        .{ .sql = "SELECT count(*) FROM sqlite_master", .name = "sqlite_master" },
        .{ .sql = "SELECT 1 FROM SQLITE_Schema", .name = "sqlite_schema" },
        .{ .sql = "SELECT name FROM main.sqlite_schema", .name = "sqlite_master" },
        .{ .sql = "SELECT name FROM temp.sqlite_schema", .name = "sqlite_temp_master" },
        .{ .sql = "SELECT name FROM vs", .name = "sqlite_master" },
        .{ .sql = "SELECT * FROM SQLITE_STAT1", .name = "sqlite_stat*" },
    };
    for (cases) |case| {
        const clues = try cluesOf(&db, case.sql);
        try testing.expectEqualStrings(case.name, clues.schema_table.?);
        try testing.expect(clues.alwaysIncomparable());
    }
}

test "view and cte reads are recorded" {
    var fixture = try Fixture.initWithSchema(testing.allocator, clue_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const through = [_][:0]const u8{
        "SELECT * FROM vl",
        "SELECT count(*) FROM vl",
        "SELECT * FROM k",
        "SELECT a FROM v2",
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM vl)",
        "WITH c AS (SELECT a FROM t) SELECT a FROM c",
    };
    for (through) |sql| {
        try testing.expect((try cluesOf(&db, sql)).view_or_cte);
    }
    try testing.expect(!(try cluesOf(&db, "SELECT a FROM t WHERE a IN (SELECT a FROM t)")).view_or_cte);
}

test "the clues survive a re-prepare during step" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (2, 'y');
        \\CREATE INDEX idx_b ON t(b);
    );
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const statement = try prepareBoundSelect(&db, "SELECT sum(a) FROM t WHERE b LIKE ?1", &.{
        .{ .number = 1, .value = .{ .text = "x%" } },
    });
    defer _ = sqlite.sqlite3_finalize(statement);
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    _ = try db.stepAll(statement, &control, null);
    try testing.expectEqualStrings("sum", db.clues.order_dependent_function.?);
}

test "function lists match the vendored function list" {
    const deterministic_flag = 0x800;
    const known_safe_scalars = [_][]const u8{ "sqlite_version", "sqlite_source_id", "sqlite_compileoption_used", "sqlite_compileoption_get", "sqlite_log" };
    const known_safe_aggregates = [_][]const u8{
        "count", "min", "max", "rank", "dense_rank", "percent_rank", "cume_dist",
    };

    var handle: ?*sqlite.sqlite3 = null;
    defer _ = sqlite.sqlite3_close(handle);
    try testing.expectEqual(sqlite.SQLITE_OK, sqlite.sqlite3_open_v2(":memory:", &handle, sqlite.SQLITE_OPEN_READWRITE, null));
    var statement: ?*sqlite.sqlite3_stmt = null;
    try testing.expectEqual(sqlite.SQLITE_OK, sqlite.sqlite3_prepare_v2(handle, "SELECT DISTINCT name, type, flags FROM pragma_function_list WHERE builtin = 1", -1, &statement, null));
    defer _ = sqlite.sqlite3_finalize(statement);

    var unclassified: usize = 0;
    var seen_listed: usize = 0;
    while (sqlite.sqlite3_step(statement) == sqlite.SQLITE_ROW) {
        const name = std.mem.span(sqlite.sqlite3_column_text(statement, 0).?);
        const kind = std.mem.span(sqlite.sqlite3_column_text(statement, 1).?);
        const flags = sqlite.sqlite3_column_int64(statement, 2);
        const lists = [_][]const []const u8{ &nondeterministic_functions, &order_dependent_functions, &time_functions };
        var hits: usize = 0;
        for (lists) |list| {
            if (findName(list, name) != null) hits += 1;
        }
        try testing.expect(hits <= 1);
        const listed = hits == 1;
        if (listed) seen_listed += 1;
        const known = listed or (if (std.mem.eql(u8, kind, "s"))
            flags & deterministic_flag != 0 or findName(&known_safe_scalars, name) != null
        else
            findName(&known_safe_aggregates, name) != null);
        if (!known) {
            std.debug.print("unclassified built-in function: {s} (type {s}, flags 0x{x})\n", .{ name, kind, flags });
            unclassified += 1;
        }
    }
    try testing.expectEqual(@as(usize, 0), unclassified);
    try testing.expectEqual(nondeterministic_functions.len + order_dependent_functions.len + time_functions.len, seen_listed);
}
