const std = @import("std");
const sqlite = @import("sqlite.zig");
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const Mode = engine.Mode;
const StepControl = engine.StepControl;
const IndexOrigin = engine.IndexOrigin;
const IndexInfo = engine.IndexInfo;
const IndexCatalog = engine.IndexCatalog;
const Db = engine.Db;
const BindArg = engine.BindArg;
const PlanKind = engine.PlanKind;
const PlanLabel = engine.PlanLabel;
const PlanRow = engine.PlanRow;
const Plan = engine.Plan;
const classifyDetail = engine.classifyDetail;
const usedIndexName = engine.usedIndexName;
const planUsesIndex = engine.planUsesIndex;
const Fixture = support.Fixture;
const queryInt = support.queryInt;
const prepareBoundSelect = support.prepareBoundSelect;
const plan_schema = support.plan_schema;
const findRow = support.findRow;
const runCounters = support.runCounters;

test "source db bytes are unchanged and no journal files appear" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    const before = try fixture.tmp.dir.readFileAlloc(testing.io, "fixture.db", testing.allocator, .unlimited);
    defer testing.allocator.free(before);

    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    const statement = try prepareBoundSelect(&db, "SELECT count(*) FROM t WHERE a = ?1", &.{
        .{ .number = 1, .value = .{ .int = 1 } },
    });

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expectEqual(@as(u64, 1), try db.stepAll(statement, &control, null));
    _ = sqlite.sqlite3_finalize(statement);
    const plan = try db.explainPlan(testing.allocator, "SELECT count(*) FROM t WHERE a = ?1", &.{
        .{ .number = 1, .value = .{ .int = 1 } },
    });
    plan.deinit(testing.allocator);
    try db.checkCreateIndex("CREATE INDEX idx_after ON t(a)");
    try db.close();

    const after = try fixture.tmp.dir.readFileAlloc(testing.io, "fixture.db", testing.allocator, .unlimited);
    defer testing.allocator.free(after);
    try testing.expectEqualSlices(u8, before, after);
    try testing.expectError(error.FileNotFound, fixture.tmp.dir.openFile(testing.io, "fixture.db-journal", .{}));
    try testing.expectError(error.FileNotFound, fixture.tmp.dir.openFile(testing.io, "fixture.db-wal", .{}));
    try testing.expectError(error.FileNotFound, fixture.tmp.dir.openFile(testing.io, "fixture.db-shm", .{}));
}

test "classify detail splits main kind and attributes" {
    const cases = [_]struct { detail: []const u8, label: PlanLabel }{
        .{ .detail = "SCAN t", .label = .{ .kind = .scan } },
        .{ .detail = "SCAN t USING INDEX idx_a", .label = .{ .kind = .scan } },
        .{ .detail = "SCAN t USING COVERING INDEX idx_b", .label = .{ .kind = .scan, .covering = true } },
        .{ .detail = "SEARCH t USING INDEX idx_b (b=?)", .label = .{ .kind = .search } },
        .{ .detail = "SEARCH t USING INTEGER PRIMARY KEY (rowid=?)", .label = .{ .kind = .search } },
        .{ .detail = "SEARCH t USING COVERING INDEX idx_b (b>? AND b<?)", .label = .{ .kind = .search, .covering = true } },
        .{ .detail = "SEARCH u USING AUTOMATIC COVERING INDEX (x=?)", .label = .{ .kind = .search, .covering = true, .automatic = true } },
        .{ .detail = "SEARCH u USING AUTOMATIC PARTIAL COVERING INDEX (x=?)", .label = .{ .kind = .search, .covering = true, .automatic = true } },
        .{ .detail = "USE TEMP B-TREE FOR ORDER BY", .label = .{ .kind = .temp_btree } },
        .{ .detail = "SCAN CONSTANT ROW", .label = .{ .kind = .scan } },
        .{ .detail = "BLOOM FILTER ON u (x=?)", .label = .{ .kind = .other } },
        .{ .detail = "MULTI-INDEX OR", .label = .{ .kind = .other } },
        .{ .detail = "CO-ROUTINE c", .label = .{ .kind = .other } },
        .{ .detail = "LIST SUBQUERY 1", .label = .{ .kind = .other } },
        .{ .detail = "CORRELATED SCALAR SUBQUERY 1 SEARCH", .label = .{ .kind = .other } },
        .{ .detail = "", .label = .{ .kind = .other } },
    };
    for (cases) |case| {
        const label = classifyDetail(case.detail);
        if (!std.meta.eql(label, case.label)) std.debug.print("unexpected label for '{s}'\n", .{case.detail});
        try testing.expectEqual(case.label, label);
    }
}

test "explain plan reports scan without an index and search with one" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const scan = try db.explainPlan(testing.allocator, "SELECT a, b FROM t WHERE a = ?1", &.{
        .{ .number = 1, .value = .{ .int = 7 } },
    });
    defer scan.deinit(testing.allocator);
    try testing.expectEqual(@as(usize, 1), scan.rows.len);
    try testing.expectEqual(PlanKind.scan, scan.rows[0].label.kind);
    try testing.expect(std.mem.indexOf(u8, scan.rows[0].detail, "t") != null);

    const search = try db.explainPlan(testing.allocator, "SELECT a, b FROM t WHERE b = ?1", &.{
        .{ .number = 1, .value = .{ .text = "v7" } },
    });
    defer search.deinit(testing.allocator);
    try testing.expectEqual(@as(usize, 1), search.rows.len);
    try testing.expectEqual(PlanKind.search, search.rows[0].label.kind);
    try testing.expect(std.mem.indexOf(u8, search.rows[0].detail, "idx_b") != null);
}

test "explain plan reflects bound values" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const sql = "SELECT b FROM t WHERE b GLOB ?1";
    const prefix = try db.explainPlan(testing.allocator, sql, &.{.{ .number = 1, .value = .{ .text = "v1*" } }});
    defer prefix.deinit(testing.allocator);
    try testing.expectEqual(PlanKind.search, prefix.rows[0].label.kind);

    const suffix = try db.explainPlan(testing.allocator, sql, &.{.{ .number = 1, .value = .{ .text = "*1" } }});
    defer suffix.deinit(testing.allocator);
    try testing.expectEqual(PlanKind.scan, suffix.rows[0].label.kind);
}

test "plan detail matches the catalog index name without guessing its boundary" {
    const names = [_][]const u8{ "idx", "idx (x)", "idx USING suffix", "(odd)", "idx_long" };
    const cases = [_]struct { detail: []const u8, name: ?[]const u8 }{
        .{ .detail = "SCAN t USING INDEX idx", .name = "idx" },
        .{ .detail = "SCAN t USING COVERING INDEX idx (x)", .name = "idx (x)" },
        .{ .detail = "SEARCH t USING COVERING INDEX idx (x) (a=?)", .name = "idx (x)" },
        .{ .detail = "SCAN t USING COVERING INDEX idx USING suffix", .name = "idx USING suffix" },
        .{ .detail = "SCAN t USING COVERING INDEX (odd)", .name = "(odd)" },
        .{ .detail = "SCAN t USING COVERING INDEX idx_long", .name = "idx_long" },
        .{ .detail = "SEARCH t USING INDEX idx (a=?)", .name = "idx" },
        .{ .detail = "SEARCH t USING INTEGER PRIMARY KEY (rowid=?)", .name = null },
        .{ .detail = "SEARCH t USING AUTOMATIC PARTIAL COVERING INDEX (x=?)", .name = null },
        .{ .detail = "SCAN t", .name = null },
        .{ .detail = "USE TEMP B-TREE FOR ORDER BY", .name = null },
    };
    for (cases) |case| {
        const name = usedIndexName(case.detail, &names);
        const rows = [_]PlanRow{.{ .id = 1, .parent = 0, .label = .{ .kind = .scan }, .detail = case.detail }};
        const plan: Plan = .{ .rows = @constCast(&rows) };
        if (case.name) |expected| {
            try testing.expect(name != null);
            try testing.expectEqualStrings(expected, name.?);
            try testing.expect(planUsesIndex(plan, &names, expected));
        } else {
            try testing.expect(name == null);
        }
    }
    const longer = [_]PlanRow{.{ .id = 1, .parent = 0, .label = .{ .kind = .scan }, .detail = "SCAN t USING COVERING INDEX idx_long" }};
    try testing.expect(!planUsesIndex(.{ .rows = @constCast(&longer) }, &names, "idx"));
    const parenthesized = [_]PlanRow{.{ .id = 1, .parent = 0, .label = .{ .kind = .scan }, .detail = "SCAN t USING COVERING INDEX idx (x)" }};
    try testing.expect(!planUsesIndex(.{ .rows = @constCast(&parenthesized) }, &names, "idx"));
}

const index_catalog_schema: [:0]const u8 =
    \\CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c TEXT UNIQUE);
    \\CREATE INDEX ix_a ON t(a);
    \\CREATE INDEX ix_ab ON t(a, b);
    \\CREATE INDEX ix_p ON t(a) WHERE b = 'x';
    \\CREATE INDEX ix_desc ON t(a DESC);
    \\CREATE INDEX ix_nocase ON t(c COLLATE NOCASE);
    \\CREATE INDEX ix_expr ON t(lower(c));
    \\CREATE TABLE wr(k TEXT, v INTEGER, PRIMARY KEY(k)) WITHOUT ROWID;
    \\CREATE INDEX ix_wr_v ON wr(v);
    \\CREATE TABLE d(x INTEGER PRIMARY KEY DESC, v INTEGER);
;

fn catalogIndex(catalog: IndexCatalog, name: []const u8) ?IndexInfo {
    for (catalog.indexes) |info| {
        if (std.mem.eql(u8, info.name, name)) return info;
    }
    return null;
}

test "the index catalog reports the key columns, origin, and rowid primary key" {
    var fixture = try Fixture.initWithSchema(testing.allocator, index_catalog_schema);
    defer fixture.deinit();
    var database: Db = .{};
    try database.openReadOnly(fixture.path);
    defer database.close() catch unreachable;

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    const catalog = try database.readIndexCatalog(testing.allocator, &control);
    defer catalog.deinit(testing.allocator);

    const ab = catalogIndex(catalog, "ix_ab") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(IndexOrigin.created, ab.origin);
    try testing.expect(!ab.unique);
    try testing.expect(!ab.partial);
    try testing.expect(!ab.unreadable);
    try testing.expectEqualStrings("t", ab.table);
    try testing.expectEqual(@as(usize, 2), ab.columns.len);
    try testing.expectEqualStrings("a", ab.columns[0].name);
    try testing.expectEqualStrings("BINARY", ab.columns[0].collation);
    try testing.expect(!ab.columns[0].descending);
    try testing.expectEqualStrings("b", ab.columns[1].name);

    const nocase = catalogIndex(catalog, "ix_nocase") orelse return error.TestUnexpectedResult;
    try testing.expectEqualStrings("NOCASE", nocase.columns[0].collation);

    const desc = catalogIndex(catalog, "ix_desc") orelse return error.TestUnexpectedResult;
    try testing.expect(desc.columns[0].descending);

    const partial = catalogIndex(catalog, "ix_p") orelse return error.TestUnexpectedResult;
    try testing.expect(partial.partial);
    try testing.expectEqual(@as(usize, 1), partial.columns.len);

    const expression = catalogIndex(catalog, "ix_expr") orelse return error.TestUnexpectedResult;
    try testing.expect(expression.unreadable);
    try testing.expectEqual(@as(usize, 1), expression.columns.len);
    try testing.expectEqualStrings("<expression>", expression.columns[0].name);

    const unique = catalogIndex(catalog, "sqlite_autoindex_t_1") orelse return error.TestUnexpectedResult;
    try testing.expect(unique.unique);
    try testing.expectEqual(IndexOrigin.unique_constraint, unique.origin);

    const primary = catalogIndex(catalog, "sqlite_autoindex_wr_1") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(IndexOrigin.primary_key, primary.origin);
    try testing.expect(primary.unique);
    try testing.expectEqualStrings("k", primary.columns[0].name);

    try testing.expectEqual(@as(usize, 1), catalog.rowid_primary_keys.len);
    try testing.expectEqualStrings("t", catalog.rowid_primary_keys[0].table);
    try testing.expectEqualStrings("id", catalog.rowid_primary_keys[0].column);

    const desc_primary = catalogIndex(catalog, "sqlite_autoindex_d_1") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(IndexOrigin.primary_key, desc_primary.origin);
}

fn catalogWithAllocator(allocator: std.mem.Allocator, path: [:0]const u8) !void {
    var database: Db = .{};
    try database.openReadOnly(path);
    defer database.close() catch unreachable;
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    const catalog = try database.readIndexCatalog(allocator, &control);
    catalog.deinit(allocator);
}

test "the index catalog frees every allocation when memory runs out" {
    var fixture = try Fixture.initWithSchema(testing.allocator, index_catalog_schema);
    defer fixture.deinit();
    try testing.checkAllAllocationFailures(testing.allocator, catalogWithAllocator, .{fixture.path});
}

const partial_index_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
    \\INSERT INTO t SELECT x, 'v' || x FROM c;
    \\CREATE INDEX idx_part ON t(b) WHERE a = 1;
    \\CREATE INDEX idx_b ON t(b);
    \\CREATE TABLE u(x INTEGER, y TEXT);
    \\INSERT INTO u VALUES (1, 'p'), (2, 'q');
    \\CREATE INDEX idx_u_notnull ON u(y) WHERE x IS NOT NULL;
    \\CREATE TABLE "odd""table"(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
    \\INSERT INTO "odd""table" SELECT x, 'v' || x FROM c;
    \\CREATE INDEX "idx part" ON "odd""table"(b) WHERE a = 1;
    \\CREATE TABLE v(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
    \\INSERT INTO v SELECT x, 'v' || x FROM c;
    \\CREATE INDEX "idx USING suffix" ON v(b) WHERE a = 1;
    \\CREATE TABLE w(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000)
    \\INSERT INTO w SELECT x, 'v' || x FROM c;
    \\CREATE INDEX "(odd)" ON w(b) WHERE a = 1;
;

fn findBindDependent(db: *Db, sql: [:0]const u8, binds: []const BindArg) !?[]const u8 {
    const plan = try db.explainPlan(testing.allocator, sql, binds);
    defer plan.deinit(testing.allocator);
    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    return db.findBindDependentPartialIndex(testing.allocator, plan, sql, binds, &control);
}

test "a partial index counts as bind-dependent only when the unknown values drop it" {
    var fixture = try Fixture.initWithSchema(testing.allocator, partial_index_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const matched = try findBindDependent(&db, "SELECT b FROM t WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 1 } }});
    defer if (matched) |name| testing.allocator.free(name);
    try testing.expect(matched != null);
    try testing.expectEqualStrings("idx_part", matched.?);

    try testing.expect(try findBindDependent(&db, "SELECT b FROM t WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 2 } }}) == null);
    try testing.expect(try findBindDependent(&db, "SELECT b FROM t WHERE a = ?1", &.{.{ .number = 1, .value = .null }}) == null);
    try testing.expect(try findBindDependent(&db, "SELECT b FROM t WHERE a = 1", &.{}) == null);

    try testing.expect(try findBindDependent(&db, "SELECT b FROM t WHERE a = 1 AND b LIKE ?1", &.{.{ .number = 1, .value = .{ .text = "v1%" } }}) == null);
    try testing.expect(try findBindDependent(&db, "SELECT y FROM u WHERE x = ?1", &.{.{ .number = 1, .value = .{ .int = 1 } }}) == null);
    try testing.expect(try findBindDependent(&db, "SELECT a FROM t WHERE b LIKE ?1", &.{.{ .number = 1, .value = .{ .text = "v1%" } }}) == null);

    const quoted = try findBindDependent(&db, "SELECT b FROM \"odd\"\"table\" WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 1 } }});
    defer if (quoted) |name| testing.allocator.free(name);
    try testing.expect(quoted != null);
    try testing.expectEqualStrings("idx part", quoted.?);

    const spaced = try findBindDependent(&db, "SELECT b FROM v WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 1 } }});
    defer if (spaced) |name| testing.allocator.free(name);
    try testing.expect(spaced != null);
    try testing.expectEqualStrings("idx USING suffix", spaced.?);

    const parenthesized = try findBindDependent(&db, "SELECT b FROM w WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 1 } }});
    defer if (parenthesized) |name| testing.allocator.free(name);
    try testing.expect(parenthesized != null);
    try testing.expectEqualStrings("(odd)", parenthesized.?);
}

test "a cancelled control drops the bind-dependent partial index warning" {
    var fixture = try Fixture.initWithSchema(testing.allocator, partial_index_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const sql = "SELECT b FROM t WHERE a = ?1";
    const binds: []const BindArg = &.{.{ .number = 1, .value = .{ .int = 1 } }};
    const plan = try db.explainPlan(testing.allocator, sql, binds);
    defer plan.deinit(testing.allocator);
    var cancel = std.atomic.Value(bool).init(true);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expect(try db.findBindDependentPartialIndex(testing.allocator, plan, sql, binds, &control) == null);

    var live = std.atomic.Value(bool).init(false);
    var live_control = StepControl.init(testing.io, 0, &live);
    const recovered = try db.findBindDependentPartialIndex(testing.allocator, plan, sql, binds, &live_control);
    defer if (recovered) |name| testing.allocator.free(name);
    try testing.expect(recovered != null);
    try testing.expectEqualStrings("idx_part", recovered.?);
}

test "explain plan keeps raw detail and parent links" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const sorted = try db.explainPlan(testing.allocator, "SELECT a FROM t ORDER BY a", &.{});
    defer sorted.deinit(testing.allocator);
    const temp = findRow(sorted, "USE TEMP B-TREE") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(PlanKind.temp_btree, temp.label.kind);

    const multi = try db.explainPlan(testing.allocator, "SELECT a FROM t WHERE b = 'v1' OR rowid = 3", &.{});
    defer multi.deinit(testing.allocator);
    const root = findRow(multi, "MULTI-INDEX OR") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(PlanKind.other, root.label.kind);
    const branch = findRow(multi, "INDEX 1") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(root.id, branch.parent);
    const search = findRow(multi, "SEARCH t USING INDEX idx_b") orelse return error.TestUnexpectedResult;
    try testing.expectEqual(branch.id, search.parent);
}

test "explain plan reports only allowlisted actions" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const plan = try db.explainPlan(testing.allocator, "SELECT count(abs(a)) FROM t WHERE b = ?1", &.{
        .{ .number = 1, .value = .{ .text = "v1" } },
    });
    defer plan.deinit(testing.allocator);

    const actions = db.observedActions();
    try testing.expect(actions.len > 0);
    for (actions) |action_code| {
        const allowed = switch (action_code) {
            sqlite.SQLITE_SELECT, sqlite.SQLITE_READ, sqlite.SQLITE_FUNCTION, sqlite.SQLITE_RECURSIVE => true,
            else => false,
        };
        if (!allowed) std.debug.print("explain action {d} is not allowlisted\n", .{action_code});
        try testing.expect(allowed);
    }
    try testing.expectEqual(Mode.internal, db.mode);

    try testing.expectError(error.StatementRejected, db.explainPlan(testing.allocator, "DELETE FROM t", &.{}));
    try testing.expectError(error.MissingBindNumber, db.explainPlan(testing.allocator, "SELECT ?1", &.{}));
    try testing.expectEqual(Mode.internal, db.mode);
}

test "explain plan labels an automatic index without creating it" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const count_indexes = "SELECT count(*) FROM sqlite_master WHERE type = 'index'";
    const before = try queryInt(&db, count_indexes);
    const plan = try db.explainPlan(testing.allocator, "SELECT a FROM t JOIN u ON u.x = t.a", &.{});
    defer plan.deinit(testing.allocator);
    const automatic = findRow(plan, "SEARCH u USING AUTOMATIC") orelse return error.TestUnexpectedResult;
    try testing.expect(automatic.label.automatic);
    try testing.expectEqual(before, try queryInt(&db, count_indexes));
}

test "counters show full scan steps only without an index" {
    var fixture = try Fixture.initWithSchema(testing.allocator, plan_schema);
    defer fixture.deinit();
    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;

    const scan = try runCounters(&db, "SELECT a, b FROM t WHERE a = ?1", &.{.{ .number = 1, .value = .{ .int = 7 } }});
    const search = try runCounters(&db, "SELECT a, b FROM t WHERE b = ?1", &.{.{ .number = 1, .value = .{ .text = "v7" } }});

    try testing.expectEqual(@as(u32, 999), scan.fullscan_steps);
    try testing.expectEqual(@as(u32, 0), search.fullscan_steps);
    try testing.expect(search.vm_steps < scan.vm_steps);
    try testing.expectEqual(@as(u32, 0), scan.sort_ops);
    try testing.expectEqual(@as(u32, 0), scan.autoindex_rows);

    const joined = try runCounters(&db, "SELECT a FROM t JOIN u ON u.x = t.a", &.{});
    try testing.expect(joined.autoindex_rows > 0);
    const sorted = try runCounters(&db, "SELECT a FROM t ORDER BY a", &.{});
    try testing.expect(sorted.sort_ops > 0);
}
