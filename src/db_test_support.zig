const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");

const testing = std.testing;

const StepControl = engine.StepControl;
const Db = engine.Db;
const BindArg = engine.BindArg;
const bindAll = engine.bindAll;
const PlanRow = engine.PlanRow;
const Plan = engine.Plan;
const Counters = engine.Counters;
const statementCounters = engine.statementCounters;
const createTestDatabase = engine.createTestDatabase;

pub const fixture_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');
    \\CREATE INDEX existing_idx ON t(a);
;

pub const Fixture = struct {
    tmp: testing.TmpDir,
    path: [:0]u8,
    allocator: std.mem.Allocator,

    pub fn init(allocator: std.mem.Allocator) !Fixture {
        return initWithSchema(allocator, fixture_schema);
    }

    pub fn initWithSchema(allocator: std.mem.Allocator, schema: [:0]const u8) !Fixture {
        var tmp = testing.tmpDir(.{});
        errdefer tmp.cleanup();
        try tmp.dir.writeFile(testing.io, .{ .sub_path = "fixture.db", .data = "" });
        const path = try tmp.dir.realPathFileAlloc(testing.io, "fixture.db", allocator);
        errdefer allocator.free(path);
        try createTestDatabase(path, schema);
        return .{ .tmp = tmp, .path = path, .allocator = allocator };
    }

    pub fn deinit(self: *Fixture) void {
        self.allocator.free(self.path);
        self.tmp.cleanup();
    }
};

pub fn queryInt(db: *Db, sql: [:0]const u8) !i64 {
    const previous = db.enterMode(.user_select);
    defer db.mode = previous;

    const statement = (try db.prepareSingle(sql)) orelse return error.TestFixtureFailed;
    defer _ = sqlite.sqlite3_finalize(statement);
    return switch (sqlite.sqlite3_step(statement)) {
        sqlite.SQLITE_ROW => sqlite.sqlite3_column_int64(statement, 0),
        else => error.TestFixtureFailed,
    };
}

pub fn prepareBoundSelect(db: *Db, sql: [:0]const u8, binds: []const BindArg) !*sqlite.sqlite3_stmt {
    const statement = try db.prepareSelect(sql);
    errdefer _ = sqlite.sqlite3_finalize(statement);
    try bindAll(statement, binds);
    return statement;
}

pub const plan_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
    \\INSERT INTO t SELECT x, 'v' || x FROM c;
    \\CREATE INDEX idx_b ON t(b);
    \\CREATE TABLE u(x INTEGER, y TEXT);
    \\INSERT INTO u SELECT a, b FROM t;
;

pub fn findRow(plan: Plan, prefix: []const u8) ?PlanRow {
    for (plan.rows) |row| {
        if (std.mem.startsWith(u8, row.detail, prefix)) return row;
    }
    return null;
}

pub fn runCounters(db: *Db, sql: [:0]const u8, binds: []const BindArg) !Counters {
    const statement = try prepareBoundSelect(db, sql, binds);
    defer _ = sqlite.sqlite3_finalize(statement);
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    _ = try db.stepAll(statement, &control, null);
    return statementCounters(statement);
}
