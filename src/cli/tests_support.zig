const std = @import("std");
const Io = std.Io;
const db = @import("../db.zig");
const sqlite = @import("../sqlite.zig");
const cli = @import("../cli.zig");
const cli_comparison = @import("comparison.zig");

const testing = std.testing;
const run = cli.run;
const ExitCode = cli.ExitCode;
const Side = cli_comparison.Side;

pub fn relativePath(allocator: std.mem.Allocator, tmp: *const testing.TmpDir, sub_path: []const u8) ![:0]u8 {
    return std.fmt.allocPrintSentinel(allocator, "{s}/{s}/{s}", .{ testing.TmpDir.parent_dir_path, &tmp.sub_path, sub_path }, 0);
}

pub const Fixture = struct {
    tmp: testing.TmpDir,

    pub fn init() !Fixture {
        return .{ .tmp = testing.tmpDir(.{}) };
    }

    pub fn deinit(self: *Fixture) void {
        self.tmp.cleanup();
    }

    pub fn file(self: *Fixture, sub_path: []const u8, data: []const u8) ![:0]u8 {
        try self.tmp.dir.writeFile(testing.io, .{ .sub_path = sub_path, .data = data });
        return relativePath(testing.allocator, &self.tmp, sub_path);
    }
};

pub const CliFixture = struct {
    dir: Fixture,
    db_path: [:0]u8,
    select_path: [:0]u8,
    index_path: [:0]u8,
    work_parent: [:0]u8,

    pub fn init(select_sql: []const u8, index_sql: []const u8) !CliFixture {
        return initWithSchema(select_sql, index_sql, fixture_schema);
    }

    pub fn initWithSchema(select_sql: []const u8, index_sql: []const u8, schema: [:0]const u8) !CliFixture {
        var dir = try Fixture.init();
        errdefer dir.deinit();
        const db_path = try dir.file("fixture.db", "");
        errdefer testing.allocator.free(db_path);
        try db.createTestDatabase(db_path, schema);
        const select_path = try dir.file("select.sql", select_sql);
        errdefer testing.allocator.free(select_path);
        const index_path = try dir.file("index.sql", index_sql);
        errdefer testing.allocator.free(index_path);
        try dir.tmp.dir.createDir(testing.io, "work", .default_dir);
        const work_parent = try relativePath(testing.allocator, &dir.tmp, "work");
        return .{
            .dir = dir,
            .db_path = db_path,
            .select_path = select_path,
            .index_path = index_path,
            .work_parent = work_parent,
        };
    }

    pub fn deinit(self: *CliFixture) void {
        testing.allocator.free(self.db_path);
        testing.allocator.free(self.select_path);
        testing.allocator.free(self.index_path);
        testing.allocator.free(self.work_parent);
        self.dir.deinit();
    }

    pub fn run(self: *CliFixture, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
        return self.runFormat("kv", extra, stdout_buffer, stderr_buffer);
    }

    pub fn runFormat(self: *CliFixture, format: [:0]const u8, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
        var argv: [26][:0]const u8 = undefined;
        const required = [_][:0]const u8{ "Qenome", "--db", self.db_path, "--select", self.select_path, "--index-sql", self.index_path, "--format", format };
        @memcpy(argv[0..required.len], &required);
        @memcpy(argv[required.len..][0..extra.len], extra);
        return callRun(testing.allocator, argv[0 .. required.len + extra.len], self.work_parent, stdout_buffer, stderr_buffer);
    }

    pub fn runWrite(self: *CliFixture, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
        return self.runWriteFormat("human", extra, stdout_buffer, stderr_buffer);
    }

    pub fn runWriteFormat(self: *CliFixture, format: [:0]const u8, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
        var argv: [26][:0]const u8 = undefined;
        const required = [_][:0]const u8{ "Qenome", "--db", self.db_path, "--write", self.select_path, "--index-sql", self.index_path, "--format", format };
        @memcpy(argv[0..required.len], &required);
        @memcpy(argv[required.len..][0..extra.len], extra);
        return callRun(testing.allocator, argv[0 .. required.len + extra.len], self.work_parent, stdout_buffer, stderr_buffer);
    }

    pub fn writeFile(self: *CliFixture, sub_path: []const u8, data: []const u8) !void {
        try self.dir.tmp.dir.writeFile(testing.io, .{ .sub_path = sub_path, .data = data });
    }

    pub fn runBatch(self: *CliFixture, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) !RunResult {
        const manifest = try relativePath(testing.allocator, &self.dir.tmp, "batch.json");
        defer testing.allocator.free(manifest);
        return self.runBatchPath(manifest, extra, stdout_buffer, stderr_buffer);
    }

    pub fn runBatchPath(self: *CliFixture, manifest: [:0]const u8, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
        var argv: [26][:0]const u8 = undefined;
        const required = [_][:0]const u8{ "Qenome", "--db", self.db_path, "--batch", manifest };
        @memcpy(argv[0..required.len], &required);
        @memcpy(argv[required.len..][0..extra.len], extra);
        return callRun(testing.allocator, argv[0 .. required.len + extra.len], self.work_parent, stdout_buffer, stderr_buffer);
    }

    pub fn expectNoLeftovers(self: *CliFixture) !void {
        var parent = try self.dir.tmp.dir.openDir(testing.io, "work", .{ .iterate = true });
        defer parent.close(testing.io);
        var it = parent.iterate();
        if (try it.next(testing.io)) |entry| {
            std.debug.print("left behind: {s}\n", .{entry.name});
            return error.TemporaryDirectoryLeft;
        }
    }
};

pub const fixture_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y');
    \\CREATE INDEX idx_b ON t(b);
;

pub const RunResult = struct {
    code: ExitCode,
    stdout: []const u8,
    stderr: []const u8,
};

pub fn summaryBlock(stdout: []const u8, side: Side) []const u8 {
    const variant_at = std.mem.indexOf(u8, stdout, "measured-on: variant") orelse stdout.len;
    if (side == .baseline) {
        const start = std.mem.indexOf(u8, stdout, "measured-on: baseline") orelse return "";
        return stdout[start..variant_at];
    }
    const end = std.mem.indexOf(u8, stdout, "result: ") orelse stdout.len;
    return stdout[variant_at..end];
}

pub fn contains(haystack: []const u8, needle: []const u8) bool {
    return std.mem.indexOf(u8, haystack, needle) != null;
}

pub fn section(text: []const u8, head: []const u8, tail: []const u8) ![]const u8 {
    const start = std.mem.indexOf(u8, text, head) orelse return error.MissingSection;
    const from = start + head.len;
    const end = std.mem.indexOf(u8, text[from..], tail) orelse return error.MissingSection;
    return text[from .. from + end];
}

pub fn lineWith(text: []const u8, needle: []const u8) ![]const u8 {
    const at = std.mem.indexOf(u8, text, needle) orelse return error.MissingLine;
    const start = (std.mem.lastIndexOfScalar(u8, text[0..at], '\n') orelse return error.MissingLine) + 1;
    const end = std.mem.indexOfScalarPos(u8, text, at, '\n') orelse text.len;
    return text[start..end];
}

pub fn callRun(
    allocator: std.mem.Allocator,
    argv: []const [:0]const u8,
    temp_parent: ?[]const u8,
    stdout_buffer: []u8,
    stderr_buffer: []u8,
) RunResult {
    var stdout = Io.Writer.fixed(stdout_buffer);
    var stderr = Io.Writer.fixed(stderr_buffer);
    const code = run(testing.io, allocator, argv, .{ .temp_parent = temp_parent }, &stdout, &stderr);
    return .{ .code = code, .stdout = stdout.buffered(), .stderr = stderr.buffered() };
}

pub const reordered_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT, r REAL);
    \\INSERT INTO t VALUES (3, 'z', 0.1), (1, 'x', 0.2), (2, 'y', 0.3), (3, 'v', 1e16), (1, 'w', -1e16), (2, 'u', 0.7);
;

pub fn reportValue(stdout: []const u8, line_key: []const u8, key: []const u8) !u64 {
    const line_start = std.mem.indexOf(u8, stdout, line_key) orelse return error.MissingLine;
    const line_end = std.mem.indexOfScalarPos(u8, stdout, line_start, '\n') orelse stdout.len;
    const line = stdout[line_start..line_end];
    const at = std.mem.indexOf(u8, line, key) orelse return error.MissingKey;
    const rest = line[at + key.len ..];
    const end = std.mem.indexOfAny(u8, rest, " /\n") orelse rest.len;
    return std.fmt.parseUnsigned(u64, rest[0..end], 10);
}

pub fn jsonGet(value: std.json.Value, key: []const u8) !std.json.Value {
    return switch (value) {
        .object => |object| object.get(key) orelse error.TestUnexpectedResult,
        else => error.TestUnexpectedResult,
    };
}

pub fn jsonText(value: std.json.Value, key: []const u8) ![]const u8 {
    return switch (try jsonGet(value, key)) {
        .string => |text| text,
        else => error.TestUnexpectedResult,
    };
}

pub fn jsonInt(value: std.json.Value, key: []const u8) !i64 {
    return switch (try jsonGet(value, key)) {
        .integer => |number| number,
        else => error.TestUnexpectedResult,
    };
}

pub fn expectJsonFailure(stderr: []const u8, code: []const u8, exit_code: i64) !void {
    var parsed = try parseJson(stderr);
    defer parsed.deinit();
    try testing.expectEqual(@as(i64, 2), try jsonInt(parsed.value, "schema_version"));
    try testing.expectEqual(exit_code, try jsonInt(parsed.value, "exit_code"));
    const failure = try jsonGet(parsed.value, "error");
    try testing.expectEqualStrings(code, try jsonText(failure, "code"));
    try testing.expect((try jsonText(failure, "message")).len != 0);
    try testing.expect((try jsonText(failure, "hint")).len != 0);
}

pub fn jsonBool(value: std.json.Value, key: []const u8) !bool {
    return switch (try jsonGet(value, key)) {
        .bool => |flag| flag,
        else => error.TestUnexpectedResult,
    };
}

pub fn jsonItems(value: std.json.Value, key: []const u8) ![]std.json.Value {
    return switch (try jsonGet(value, key)) {
        .array => |array| array.items,
        else => error.TestUnexpectedResult,
    };
}

pub fn parseJson(text: []const u8) !std.json.Parsed(std.json.Value) {
    try testing.expect(text.len != 0);
    try testing.expectEqual(@as(u8, '\n'), text[text.len - 1]);
    try testing.expect(std.unicode.utf8ValidateSlice(text));
    return std.json.parseFromSlice(std.json.Value, testing.allocator, text, .{});
}

pub fn readFixtureFile(fixture: *CliFixture, name: []const u8) ![]u8 {
    return fixture.dir.tmp.dir.readFileAlloc(testing.io, name, testing.allocator, .unlimited);
}

pub fn expectNarrow(text: []const u8) !void {
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |line| if (line.len > 80) return error.TestUnexpectedResult;
}

pub const migration_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 2000)
    \\INSERT INTO t SELECT x, 'v' || x FROM c;
    \\CREATE INDEX idx_a ON t(a);
    \\ANALYZE;
;

pub fn initMigrationFixture() !CliFixture {
    var fixture = try CliFixture.initWithSchema("SELECT b FROM t WHERE a = ?1", "CREATE INDEX unused ON t(a)", migration_schema);
    errdefer fixture.deinit();
    try fixture.writeFile("q.sql", "SELECT b FROM t WHERE a = ?1;");
    try fixture.writeFile("qb.sql", "SELECT a FROM t WHERE b = ?1;");
    try fixture.writeFile("queries.json", "{\"queries\":[{\"select\":\"q.sql\",\"binds\":[\"1:int:1234\"]}]}");
    try fixture.writeFile("queries_b.json", "{\"queries\":[{\"select\":\"qb.sql\",\"binds\":[\"1:text:v1234\"]}]}");
    try fixture.writeFile("replace.sql", "DROP INDEX idx_a;\nCREATE INDEX idx_ab ON t(a, b);\n");
    try fixture.writeFile("replace_same.sql", "DROP INDEX idx_a;\nCREATE UNIQUE INDEX idx_a ON t(a, b);\n");
    try fixture.writeFile("create.sql", "CREATE INDEX idx_b ON t(b);\n");
    try fixture.writeFile("drop.sql", "DROP INDEX idx_a;\n");
    try fixture.writeFile("data.sql", "DELETE FROM t;\n");
    try fixture.writeFile("w_update.sql", "UPDATE t SET b = 'u' WHERE a = ?1;");
    try fixture.writeFile("w_insert.sql", "INSERT INTO t(a, b) VALUES (?1, 'new');");
    try fixture.writeFile("w_column.sql", "UPDATE t SET c = ?1 WHERE a = ?2;");
    try fixture.writeFile("queries_writes.json",
        \\{"queries":[{"select":"qb.sql","binds":["1:text:v1234"]}],
        \\ "writes":[{"write":"w_update.sql","binds":["1:int:1234"]}]}
    );
    try fixture.writeFile("queries_writes_insert.json",
        \\{"queries":[{"select":"qb.sql","binds":["1:text:v1234"]}],
        \\ "writes":[{"write":"w_insert.sql","binds":["1:int:1234"]}]}
    );
    try fixture.writeFile("queries_writes_column.json",
        \\{"queries":[{"select":"qb.sql","binds":["1:text:v1234"]}],
        \\ "writes":[{"write":"w_column.sql","binds":["1:int:5","2:int:1234"]}]}
    );
    try fixture.writeFile("writes_only.json",
        \\{"queries":[{"select":"qb.sql","binds":["1:text:v1234"]}],
        \\ "writes":[{"write":"w_update.sql","binds":["1:int:1234"]}]}
    );
    try fixture.writeFile("missing.sql", "DROP INDEX missing_idx;\n");
    try fixture.writeFile("empty.sql", "-- nothing\n");
    try fixture.writeFile("qc.sql", "SELECT a FROM t WHERE c = 0;");
    try fixture.writeFile("qn.sql", "SELECT id FROM n WHERE id = 1;");
    try fixture.writeFile("qmissing.sql", "SELECT missing FROM t;");
    try fixture.writeFile("qoldcol.sql", "SELECT b FROM t WHERE a = 1;");
    try fixture.writeFile("qstar.sql", "SELECT * FROM t WHERE a = 1;");
    try fixture.writeFile("qtimeout.sql", "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000000) SELECT count(*) FROM c WHERE x IN (SELECT c FROM t);");
    try fixture.writeFile("qrandom.sql", "SELECT a FROM t WHERE b = 'v1' ORDER BY random();");
    try fixture.writeFile("queries_schema.json",
        \\{"queries":[{"select":"q.sql","binds":["1:int:1234"]},{"select":"qc.sql"}]}
    );
    try fixture.writeFile("queries_b_schema.json",
        \\{"queries":[{"select":"qb.sql","binds":["1:text:v1234"]},{"select":"qc.sql"}]}
    );
    try fixture.writeFile("queries_new_table.json",
        \\{"queries":[{"select":"qn.sql"}]}
    );
    try fixture.writeFile("queries_missing.json",
        \\{"queries":[{"select":"qmissing.sql"}]}
    );
    try fixture.writeFile("queries_old_column.json",
        \\{"queries":[{"select":"qoldcol.sql"}]}
    );
    try fixture.writeFile("queries_star.json",
        \\{"queries":[{"select":"qstar.sql"}]}
    );
    try fixture.writeFile("queries_timeout.json",
        \\{"queries":[{"select":"qtimeout.sql"}]}
    );
    try fixture.writeFile("queries_mixed.json",
        \\{"queries":[{"select":"qc.sql"},{"select":"qrandom.sql"}]}
    );
    try fixture.writeFile("queries_rename.json",
        \\{"queries":[{"select":"qrename.sql"}]}
    );
    try fixture.writeFile("qrename.sql", "SELECT a FROM t2 WHERE label = 'v1';");
    try fixture.writeFile("schema.sql", "ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 0;\nCREATE INDEX idx_c ON t(c);\n");
    try fixture.writeFile("schema_column_only.sql", "ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 0;\n");
    try fixture.writeFile("schema_improve.sql", "ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 0;\nCREATE INDEX idx_b ON t(b);\n");
    try fixture.writeFile("schema_drop.sql", "DROP INDEX idx_a;\nALTER TABLE t ADD COLUMN c INTEGER DEFAULT 0;\n");
    try fixture.writeFile("schema_new_table.sql", "CREATE TABLE n(id INTEGER PRIMARY KEY);\nCREATE INDEX idx_n ON n(id);\n");
    try fixture.writeFile("schema_drop_column.sql", "ALTER TABLE t ADD COLUMN tmp INTEGER;\nALTER TABLE t DROP COLUMN tmp;\nCREATE INDEX idx_b ON t(b);\n");
    try fixture.writeFile("schema_drop_b.sql", "ALTER TABLE t DROP COLUMN b;\n");
    try fixture.writeFile("schema_rename.sql", "ALTER TABLE t RENAME COLUMN b TO label;\nALTER TABLE t RENAME TO t2;\nCREATE INDEX idx_label ON t2(label);\n");
    try fixture.writeFile("schema_bad.sql", "ALTER TABLE t ADD COLUMN c INTEGER;\nDROP TABLE t;\n");
    try fixture.writeFile("schema_as_select.sql", "CREATE TABLE x AS SELECT * FROM t;\n");
    return fixture;
}

pub fn runMigration(
    fixture: *CliFixture,
    manifest_name: []const u8,
    migration_name: []const u8,
    extra: []const [:0]const u8,
    stdout_buffer: []u8,
    stderr_buffer: []u8,
) !RunResult {
    const manifest = try relativePath(testing.allocator, &fixture.dir.tmp, manifest_name);
    defer testing.allocator.free(manifest);
    const migration = try relativePath(testing.allocator, &fixture.dir.tmp, migration_name);
    defer testing.allocator.free(migration);
    var argv: [32][:0]const u8 = undefined;
    const required = [_][:0]const u8{ "Qenome", "--db", fixture.db_path, "--batch", manifest, "--migration", migration };
    @memcpy(argv[0..required.len], &required);
    @memcpy(argv[required.len..][0..extra.len], extra);
    return callRun(testing.allocator, argv[0 .. required.len + extra.len], fixture.work_parent, stdout_buffer, stderr_buffer);
}

pub fn queryInt64(database: *db.Db, sql: [:0]const u8) !i64 {
    const statement = try database.prepareSelect(sql);
    defer _ = sqlite.sqlite3_finalize(statement);
    if (sqlite.sqlite3_step(statement) != sqlite.SQLITE_ROW) return error.TestUnexpectedResult;
    return sqlite.sqlite3_column_int64(statement, 0);
}

pub const batch_happy_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');
;

pub fn initBatchHappy() !CliFixture {
    var fixture = try CliFixture.initWithSchema("SELECT 1", "CREATE INDEX unused ON t(a)", batch_happy_schema);
    errdefer fixture.deinit();
    try fixture.writeFile("q1.sql", "SELECT a FROM t WHERE b = ?1;");
    try fixture.writeFile("q2.sql", "SELECT count(*) FROM t WHERE b = 'x';");
    try fixture.writeFile("c1.sql", "CREATE INDEX ix_b ON t(b);");
    try fixture.writeFile("c2.sql", "CREATE INDEX ix_a ON t(a);");
    try fixture.writeFile("batch.json",
        \\{"queries":[{"select":"q1.sql","binds":["1:text:x"]},{"select":"q2.sql"}],
        \\ "candidates":[{"index_sql":"c1.sql"},{"index_sql":"c2.sql"}]}
    );
    return fixture;
}

pub fn runBatchNamed(fixture: *CliFixture, name: []const u8, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) !RunResult {
    const manifest = try relativePath(testing.allocator, &fixture.dir.tmp, name);
    defer testing.allocator.free(manifest);
    return fixture.runBatchPath(manifest, extra, stdout_buffer, stderr_buffer);
}

pub fn runSuggest(fixture: *CliFixture, format: [:0]const u8, extra: []const [:0]const u8, stdout_buffer: []u8, stderr_buffer: []u8) RunResult {
    var argv: [16][:0]const u8 = undefined;
    const required = [_][:0]const u8{ "Qenome", "--db", fixture.db_path, "--select", fixture.select_path, "--suggest", "--format", format };
    @memcpy(argv[0..required.len], &required);
    @memcpy(argv[required.len..][0..extra.len], extra);
    return callRun(testing.allocator, argv[0 .. required.len + extra.len], fixture.work_parent, stdout_buffer, stderr_buffer);
}

pub fn scalarOn(path: [:0]const u8, sql: [:0]const u8) !i64 {
    var database: db.Db = .{};
    try database.openReadOnly(path);
    defer database.close() catch {};
    const statement = try database.prepareSelect(sql);
    defer _ = sqlite.sqlite3_finalize(statement);
    return switch (sqlite.sqlite3_step(statement)) {
        sqlite.SQLITE_ROW => sqlite.sqlite3_column_int64(statement, 0),
        else => error.TestUnexpectedResult,
    };
}
