const std = @import("std");
const sqlite = @import("sqlite.zig");
const Io = std.Io;
const engine = @import("db.zig");
const support = @import("db_test_support.zig");

const testing = std.testing;

const SnapshotDetail = engine.SnapshotDetail;
const MigrationKind = engine.MigrationKind;
const MigrationStatement = engine.MigrationStatement;
const InterruptReason = engine.InterruptReason;
const StepControl = engine.StepControl;
const Db = engine.Db;
const applyCreateIndex = engine.applyCreateIndex;
const parseMigration = engine.parseMigration;
const applyMigration = engine.applyMigration;
const createTestDatabase = engine.createTestDatabase;
const Fixture = support.Fixture;
const fixture_schema = support.fixture_schema;
const queryInt = support.queryInt;
const findRow = support.findRow;

test "applyCreateIndex creates the index and the variant opens read-only afterwards" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    var detail: SnapshotDetail = .{};
    try applyCreateIndex(fixture.path, "CREATE INDEX idx_new ON t(b)", &control, &detail);

    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;
    const plan = try db.explainPlan(testing.allocator, "SELECT a FROM t WHERE b = ?1", &.{
        .{ .number = 1, .value = .{ .text = "x" } },
    });
    defer plan.deinit(testing.allocator);
    try testing.expect(findRow(plan, "SEARCH t USING INDEX idx_new (b=?)") != null);
    try testing.expectError(error.FileNotFound, fixture.tmp.dir.openFile(testing.io, "fixture.db-journal", .{}));
}

test "applyCreateIndex keeps the ddl allowlist" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    var detail: SnapshotDetail = .{};
    try testing.expectError(error.StatementRejected, applyCreateIndex(fixture.path, "DROP TABLE t", &control, &detail));
    try testing.expectError(error.MultipleStatements, applyCreateIndex(fixture.path, "CREATE INDEX i1 ON t(b); DROP TABLE t", &control, &detail));
    try testing.expectError(error.StatementInvalid, applyCreateIndex(fixture.path, "CREATE INDEX temp.i2 ON t(b)", &control, &detail));
    try testing.expectError(error.StatementNotCreateIndex, applyCreateIndex(fixture.path, "CREATE INDEX IF NOT EXISTS existing_idx ON t(b)", &control, &detail));

    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;
    try testing.expectEqual(@as(i64, 3), try queryInt(&db, "SELECT count(*) FROM t"));
}

test "applyCreateIndex rejects a unique index on duplicate rows" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (1, 'y');
    );
    defer fixture.deinit();

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    var detail: SnapshotDetail = .{};
    try testing.expectError(error.ApplyFailed, applyCreateIndex(fixture.path, "CREATE UNIQUE INDEX u_a ON t(a)", &control, &detail));
    try testing.expect(std.mem.indexOf(u8, detail.text(), "UNIQUE constraint failed") != null);
    try testing.expectEqual(sqlite.SQLITE_CONSTRAINT, detail.error_code);

    var db: Db = .{};
    try db.openReadOnly(fixture.path);
    defer db.close() catch unreachable;
    try testing.expectEqual(@as(i64, 0), try queryInt(&db, "SELECT count(*) FROM sqlite_master WHERE name = 'u_a'"));
}

test "applyCreateIndex is interrupted by the cancel flag and by the time limit" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 300000)
        \\INSERT INTO t SELECT x, 'v' || x FROM c;
    );
    defer fixture.deinit();
    var detail: SnapshotDetail = .{};

    var cancel = std.atomic.Value(bool).init(true);
    var signalled = StepControl.init(testing.io, 0, &cancel);
    try testing.expectError(error.Interrupted, applyCreateIndex(fixture.path, "CREATE INDEX idx_b ON t(b)", &signalled, &detail));
    try testing.expectEqual(InterruptReason.signal, signalled.reason.?);

    cancel.store(false, .monotonic);
    var limited = StepControl.init(testing.io, 1, &cancel);
    try testing.expectError(error.Timeout, applyCreateIndex(fixture.path, "CREATE INDEX idx_b ON t(b)", &limited, &detail));
    try testing.expectEqual(InterruptReason.timeout, limited.reason.?);

    var unlimited = StepControl.init(testing.io, 0, &cancel);
    try applyCreateIndex(fixture.path, "CREATE INDEX idx_b ON t(b)", &unlimited, &detail);
    try testing.expectEqual(@as(c_int, 0), detail.error_code);
}

fn freeMigrationStatements(allocator: std.mem.Allocator, statements: []MigrationStatement) void {
    for (statements) |statement| allocator.free(statement.sql);
    allocator.free(statements);
}

test "parseMigration accepts create and drop index statements" {
    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\DROP INDEX existing_idx;
        \\CREATE INDEX idx_new ON t(b);
        \\CREATE UNIQUE INDEX idx_unique ON t(a) WHERE b IS NOT NULL;
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    try testing.expectEqual(@as(usize, 3), statements.len);
    try testing.expectEqual(MigrationKind.drop_index, statements[0].kind);
    try testing.expectEqualStrings("DROP INDEX existing_idx", statements[0].sql);
    try testing.expectEqual(MigrationKind.create_index, statements[1].kind);
    try testing.expectEqualStrings("CREATE INDEX idx_new ON t(b)", statements[1].sql);
    try testing.expectEqual(MigrationKind.create_index, statements[2].kind);
    try testing.expectEqualStrings("CREATE UNIQUE INDEX idx_unique ON t(a) WHERE b IS NOT NULL", statements[2].sql);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);
}

test "parseMigration allows IF EXISTS and IF NOT EXISTS and keeps a semicolon inside a literal" {
    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\DROP INDEX IF EXISTS nope;
        \\CREATE INDEX IF NOT EXISTS existing_idx ON t(a);
        \\CREATE INDEX idx_note ON t(b) WHERE b <> 'a;b';
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    try testing.expectEqual(@as(usize, 3), statements.len);
    try testing.expectEqual(MigrationKind.drop_index, statements[0].kind);
    try testing.expectEqual(MigrationKind.create_index, statements[1].kind);
    try testing.expectEqual(MigrationKind.create_index, statements[2].kind);
    try testing.expectEqualStrings("CREATE INDEX idx_note ON t(b) WHERE b <> 'a;b'", statements[2].sql);
}

test "parseMigration skips comments and separators between statements" {
    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\; ; -- a comment with ; inside
        \\DROP INDEX existing_idx;
        \\/* another ; comment */
        \\CREATE INDEX idx_new ON t(b)
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    try testing.expectEqual(@as(usize, 2), statements.len);
    try testing.expectEqual(MigrationKind.drop_index, statements[0].kind);
    try testing.expectEqual(MigrationKind.create_index, statements[1].kind);
}

test "parseMigration accepts table changes and index changes" {
    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\CREATE TABLE IF NOT EXISTS n(id INTEGER PRIMARY KEY, note TEXT);
        \\CREATE TABLE "as"("a" INTEGER) STRICT;
        \\CREATE TABLE x$as(id INTEGER);
        \\CREATE TABLE 商品(id INTEGER);
        \\ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 0;
        \\ALTER TABLE main.商品 ADD COLUMN price INTEGER;
        \\ALTER TABLE t RENAME COLUMN b TO label;
        \\ALTER TABLE t RENAME TO u;
        \\ALTER TABLE u DROP COLUMN c;
        \\ALTER TABLE 'quoted' ADD COLUMN c INTEGER;
        \\ALTER TABLE main.'quoted' RENAME TO 'other';
        \\CREATE INDEX idx_note ON u(label);
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    try testing.expectEqual(@as(usize, 12), statements.len);
    try testing.expectEqual(MigrationKind.create_table, statements[0].kind);
    try testing.expectEqual(MigrationKind.create_table, statements[1].kind);
    try testing.expectEqual(MigrationKind.create_table, statements[2].kind);
    try testing.expectEqual(MigrationKind.create_table, statements[3].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[4].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[5].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[6].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[7].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[8].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[9].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[10].kind);
    try testing.expectEqual(MigrationKind.create_index, statements[11].kind);
    try testing.expectEqualStrings("CREATE TABLE IF NOT EXISTS n(id INTEGER PRIMARY KEY, note TEXT)", statements[0].sql);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);
}

test "parseMigration classifies the keyword prefix the same as before the lexer" {
    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\CREATE INDEX2 ON t(a);
        \\CREATE TABLE2 t(a);
        \\DROP INDEX2 i;
        \\CREATE INDEX$x ON t(a);
        \\ALTER TABLE 1abc ADD COLUMN c;
        \\ALTER TABLE main.1t ADD COLUMN c;
        \\CREATE TABLE t 1as (a);
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    try testing.expectEqual(@as(usize, 7), statements.len);
    try testing.expectEqual(MigrationKind.create_index, statements[0].kind);
    try testing.expectEqual(MigrationKind.create_table, statements[1].kind);
    try testing.expectEqual(MigrationKind.drop_index, statements[2].kind);
    try testing.expectEqual(MigrationKind.create_index, statements[3].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[4].kind);
    try testing.expectEqual(MigrationKind.alter_table, statements[5].kind);
    try testing.expectEqual(MigrationKind.create_table, statements[6].kind);
}

test "parseMigration rejects a parameter where the statement needs a name" {
    const cases = [_][:0]const u8{
        "ALTER TABLE ? ADD COLUMN c",
        "ALTER TABLE :t ADD COLUMN c",
        "CREATE TABLE t :as (a)",
    };
    for (cases) |sql| {
        var detail: SnapshotDetail = .{};
        try testing.expectError(error.MigrationStatementNotAllowed, parseMigration(testing.allocator, sql, &detail));
        try testing.expectEqual(@as(usize, 1), detail.statement_index);
    }
}

test "parseMigration rejects other statements and reports the statement number" {
    const cases = [_]struct { sql: [:0]const u8, index: usize }{
        .{ .sql = "INSERT INTO t VALUES (4, 'w')", .index = 1 },
        .{ .sql = "UPDATE t SET a = 4", .index = 1 },
        .{ .sql = "DELETE FROM t", .index = 1 },
        .{ .sql = "VACUUM", .index = 1 },
        .{ .sql = "CREATE TABLE x AS SELECT a FROM t", .index = 1 },
        .{ .sql = "CREATE TABLE x AS SELECT (1)", .index = 1 },
        .{ .sql = "CREATE TEMP TABLE x(y)", .index = 1 },
        .{ .sql = "CREATE VIRTUAL TABLE x USING fts5(y)", .index = 1 },
        .{ .sql = "CREATE VIEW v AS SELECT a FROM t", .index = 1 },
        .{ .sql = "CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END", .index = 1 },
        .{ .sql = "ALTER TABLE t SET x", .index = 1 },
        .{ .sql = "UPDATE sqlite_stat1 SET stat = ''", .index = 1 },
        .{ .sql = "DROP TABLE t", .index = 1 },
        .{ .sql = "ATTACH DATABASE 'other.db' AS other", .index = 1 },
        .{ .sql = "DETACH other", .index = 1 },
        .{ .sql = "PRAGMA writable_schema = 1", .index = 1 },
        .{ .sql = "ANALYZE", .index = 1 },
        .{ .sql = "INSERT INTO sqlite_stat1 VALUES ('t', 'idx', '1')", .index = 1 },
        .{ .sql = "CREATE INDEX idx_new ON t(b); DROP TABLE t", .index = 2 },
    };
    for (cases) |case| {
        var detail: SnapshotDetail = .{};
        try testing.expectError(error.MigrationStatementNotAllowed, parseMigration(testing.allocator, case.sql, &detail));
        try testing.expectEqual(case.index, detail.statement_index);
    }

    var detail: SnapshotDetail = .{};
    try testing.expectError(error.MigrationEmpty, parseMigration(testing.allocator, "", &detail));
    try testing.expectError(error.MigrationEmpty, parseMigration(testing.allocator, "-- nothing\n/* still nothing */", &detail));
}

test "applyMigration changes only the variant copy and keeps the source bytes" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try createTestDatabase(variant_path, fixture_schema);

    const source_before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.path, testing.allocator, .unlimited);
    defer testing.allocator.free(source_before);

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\DROP INDEX existing_idx;
        \\CREATE INDEX idx_new ON t(b);
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try applyMigration(variant_path, statements, &control, &detail);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);
    try testing.expectEqual(@as(c_int, 0), detail.error_code);

    var source: Db = .{};
    try source.openReadOnly(fixture.path);
    defer source.close() catch unreachable;
    try testing.expectEqual(@as(i64, 1), try queryInt(&source, "SELECT count(*) FROM sqlite_master WHERE name = 'existing_idx'"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&source, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_new'"));

    var variant: Db = .{};
    try variant.openReadOnly(variant_path);
    defer variant.close() catch unreachable;
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'existing_idx'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_new'"));

    const source_after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.path, testing.allocator, .unlimited);
    defer testing.allocator.free(source_after);
    try testing.expectEqualSlices(u8, source_before, source_after);
}

test "applyMigration applies table changes and index changes to the variant" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try createTestDatabase(variant_path, fixture_schema);

    const source_before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.path, testing.allocator, .unlimited);
    defer testing.allocator.free(source_before);

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\CREATE TABLE n(id INTEGER PRIMARY KEY, note TEXT);
        \\ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 7;
        \\ALTER TABLE t RENAME COLUMN b TO label;
        \\ALTER TABLE t RENAME TO u;
        \\CREATE INDEX idx_label ON u(label);
        \\CREATE INDEX idx_n ON n(id);
        \\CREATE TABLE m(dropme INTEGER, keep TEXT);
        \\ALTER TABLE m ADD COLUMN added TEXT DEFAULT 'x';
        \\ALTER TABLE m DROP COLUMN dropme;
        \\CREATE TABLE 商品(id INTEGER);
        \\ALTER TABLE main.商品 ADD COLUMN price INTEGER;
        \\ALTER TABLE main.商品 RENAME TO products;
        \\CREATE INDEX idx_price ON products(price);
        \\CREATE TABLE x$as(id INTEGER);
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try applyMigration(variant_path, statements, &control, &detail);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);
    try testing.expectEqual(@as(c_int, 0), detail.error_code);

    var variant: Db = .{};
    try variant.openReadOnly(variant_path);
    defer variant.close() catch unreachable;
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_label'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_n'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'existing_idx'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'u'"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 't'"));
    try testing.expectEqual(@as(i64, 7), try queryInt(&variant, "SELECT c FROM u WHERE a = 1"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM n"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM m WHERE added IS NULL"));
    try testing.expectError(error.StatementInvalid, queryInt(&variant, "SELECT dropme FROM m"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'idx_price'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'products'"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = '商品'"));
    try testing.expectEqual(@as(i64, 1), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'x$as'"));

    const source_after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.path, testing.allocator, .unlimited);
    defer testing.allocator.free(source_after);
    try testing.expectEqualSlices(u8, source_before, source_after);
}

test "applyMigration denies forged data changes and other SQL" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try createTestDatabase(variant_path, fixture_schema);

    const forged = [_]MigrationStatement{
        .{ .kind = .drop_index, .sql = "DELETE FROM t" },
        .{ .kind = .create_index, .sql = "UPDATE t SET a = 4" },
        .{ .kind = .create_index, .sql = "DROP TABLE t" },
        .{ .kind = .create_index, .sql = "ATTACH DATABASE 'other.db' AS other" },
        .{ .kind = .drop_index, .sql = "PRAGMA writable_schema = 1" },
        .{ .kind = .create_index, .sql = "CREATE TEMP TABLE x(y)" },
    };
    for (forged) |statement| {
        var detail: SnapshotDetail = .{};
        var cancel = std.atomic.Value(bool).init(false);
        var control = StepControl.init(testing.io, 0, &cancel);
        try testing.expectError(error.MigrationApplyFailed, applyMigration(variant_path, &.{statement}, &control, &detail));
        try testing.expectEqual(sqlite.SQLITE_AUTH, detail.error_code);
        try testing.expectEqual(@as(usize, 1), detail.statement_index);
    }

    var variant: Db = .{};
    try variant.openReadOnly(variant_path);
    defer variant.close() catch unreachable;
    try testing.expectEqual(@as(i64, 3), try queryInt(&variant, "SELECT count(*) FROM t"));
}

test "applyMigration drops an index from an analyzed database" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');
        \\CREATE INDEX existing_idx ON t(a);
        \\ANALYZE;
    );
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try Io.Dir.cwd().copyFile(fixture.path, Io.Dir.cwd(), variant_path, testing.io, .{});

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator, "DROP INDEX existing_idx", &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try applyMigration(variant_path, statements, &control, &detail);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);

    var variant: Db = .{};
    try variant.openReadOnly(variant_path);
    defer variant.close() catch unreachable;
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM sqlite_master WHERE name = 'existing_idx'"));
    try testing.expectEqual(@as(i64, 0), try queryInt(&variant, "SELECT count(*) FROM sqlite_stat1 WHERE idx = 'existing_idx'"));
}

test "bytesInUse equals the file size while the database has no freelist" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    var database: Db = .{};
    try database.openReadOnly(fixture.path);
    defer database.close() catch unreachable;

    const stat = try Io.Dir.cwd().statFile(testing.io, fixture.path, .{});
    try testing.expectEqual(@as(i64, 0), try database.pragmaInt("PRAGMA freelist_count", &control));
    try testing.expectEqual(stat.size, try database.bytesInUse(&control));
}

test "bytesInUse drops by the pages that DROP INDEX frees" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 5000)
        \\INSERT INTO t SELECT x, 'v' || x FROM c;
        \\CREATE INDEX existing_idx ON t(a);
    );
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try Io.Dir.cwd().copyFile(fixture.path, Io.Dir.cwd(), variant_path, testing.io, .{});

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);

    var before: Db = .{};
    try before.openReadOnly(variant_path);
    const bytes_before = try before.bytesInUse(&control);
    const pages_before = try before.pragmaInt("PRAGMA page_count", &control);
    const free_before = try before.pragmaInt("PRAGMA freelist_count", &control);
    const page_size = try before.pragmaInt("PRAGMA page_size", &control);
    before.close() catch unreachable;
    try testing.expectEqual(@as(i64, 0), free_before);

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator, "DROP INDEX existing_idx", &detail);
    defer freeMigrationStatements(testing.allocator, statements);
    try applyMigration(variant_path, statements, &control, &detail);

    var after: Db = .{};
    try after.openReadOnly(variant_path);
    const bytes_after = try after.bytesInUse(&control);
    const pages_after = try after.pragmaInt("PRAGMA page_count", &control);
    const free_after = try after.pragmaInt("PRAGMA freelist_count", &control);
    after.close() catch unreachable;

    try testing.expect(free_after > free_before);
    try testing.expectEqual(pages_before, pages_after);
    const freed_bytes = (free_after - free_before) * page_size;
    try testing.expect(freed_bytes > 0);
    try testing.expectEqual(@as(u64, @intCast(freed_bytes)), bytes_before - bytes_after);
}

test "applyMigration reports the failing statement" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try createTestDatabase(variant_path, fixture_schema);

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\DROP INDEX missing_idx;
        \\CREATE INDEX idx_new ON t(b);
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expectError(error.MigrationApplyFailed, applyMigration(variant_path, statements, &control, &detail));
    try testing.expectEqual(@as(usize, 1), detail.statement_index);
    try testing.expect(std.mem.indexOf(u8, detail.text(), "no such index") != null);
    try testing.expectEqual(sqlite.SQLITE_ERROR, detail.error_code);
}

test "applyMigration reports a syntax error with its statement number" {
    var fixture = try Fixture.init(testing.allocator);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try createTestDatabase(variant_path, fixture_schema);

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator,
        \\CREATE INDEX idx_new ON t(b);
        \\CREATE INDEX idx_bad ON t(
    , &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(false);
    var control = StepControl.init(testing.io, 0, &cancel);
    try testing.expectError(error.MigrationApplyFailed, applyMigration(variant_path, statements, &control, &detail));
    try testing.expectEqual(@as(usize, 2), detail.statement_index);
    try testing.expect(detail.text().len != 0);
}

test "applyMigration is interrupted by the cancel flag and by the time limit" {
    var fixture = try Fixture.initWithSchema(testing.allocator,
        \\CREATE TABLE t(a INTEGER, b TEXT);
        \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 300000)
        \\INSERT INTO t SELECT x, 'v' || x FROM c;
    );
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "" });
    const variant_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "variant.db", testing.allocator);
    defer testing.allocator.free(variant_path);
    try Io.Dir.cwd().copyFile(fixture.path, Io.Dir.cwd(), variant_path, testing.io, .{});

    var detail: SnapshotDetail = .{};
    const statements = try parseMigration(testing.allocator, "CREATE INDEX idx_b ON t(b)", &detail);
    defer freeMigrationStatements(testing.allocator, statements);

    var cancel = std.atomic.Value(bool).init(true);
    var signalled = StepControl.init(testing.io, 0, &cancel);
    try testing.expectError(error.Interrupted, applyMigration(variant_path, statements, &signalled, &detail));
    try testing.expectEqual(InterruptReason.signal, signalled.reason.?);

    cancel.store(false, .monotonic);
    var limited = StepControl.init(testing.io, 1, &cancel);
    try testing.expectError(error.Timeout, applyMigration(variant_path, statements, &limited, &detail));
    try testing.expectEqual(InterruptReason.timeout, limited.reason.?);

    var unlimited = StepControl.init(testing.io, 0, &cancel);
    try applyMigration(variant_path, statements, &unlimited, &detail);
    try testing.expectEqual(@as(usize, 0), detail.statement_index);
}
