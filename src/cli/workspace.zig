const std = @import("std");
const Io = std.Io;
const builtin = @import("builtin");
const db = @import("../db.zig");
const result_rows = @import("../result.zig");
const cli_comparison = @import("comparison.zig");
const cli_control = @import("control.zig");
const cli_query = @import("query.zig");
const cli_seed = @import("seed.zig");
const openErrorMessage = cli_query.openErrorMessage;
const signalPending = cli_control.signalPending;
const reportInterrupted = cli_control.reportInterrupted;
const Side = cli_comparison.Side;
const ExitCode = cli_control.ExitCode;

pub fn tempParentPath(temp_parent: ?[]const u8) []const u8 {
    const value = temp_parent orelse return "/tmp";
    return if (value.len == 0) "/tmp" else value;
}

pub fn tempParent(environ: *const std.process.Environ.Map) ?[]const u8 {
    if (builtin.os.tag != .windows) return environ.get("TMPDIR");
    return windowsTempParent(environ.get("TMP"), environ.get("TEMP"), environ.get("USERPROFILE"));
}

pub fn home(environ: *const std.process.Environ.Map) ?[]const u8 {
    if (builtin.os.tag != .windows) return environ.get("HOME");
    return environ.get("USERPROFILE") orelse environ.get("HOME");
}

pub fn windowsTempParent(tmp: ?[]const u8, temp: ?[]const u8, userprofile: ?[]const u8) ?[]const u8 {
    const candidates = [_]?[]const u8{ tmp, temp, userprofile };
    for (candidates) |candidate| {
        const value = candidate orelse continue;
        if (value.len != 0) return value;
    }
    return null;
}

pub const work_dir_prefix = "qenome-";

extern "c" fn clonefile(source: [*:0]const u8, destination: [*:0]const u8, flags: c_int) c_int;

const filesystem_clones = builtin.os.tag == .macos;

pub fn copyBaselineToVariant(io: Io, baseline: [:0]const u8, variant: [:0]const u8) Io.Dir.CopyFileError!void {
    if (cloneVariant(io, baseline, variant)) return;
    return Io.Dir.cwd().copyFile(baseline, Io.Dir.cwd(), variant, io, .{});
}

fn cloneVariant(io: Io, baseline: [:0]const u8, variant: [:0]const u8) bool {
    if (!filesystem_clones) return false;
    if (clonefile(baseline, variant, 0) == 0) return true;
    Io.Dir.cwd().deleteFile(io, variant) catch {};
    return false;
}

const work_dir_permissions: Io.File.Permissions = if (builtin.os.tag == .windows) .default_dir else .fromMode(0o700);

const work_dir_random_bytes = 12;

const work_dir_attempts = 4;

pub const WorkDir = struct {
    parent: Io.Dir,
    name: [work_dir_prefix.len + 2 * work_dir_random_bytes]u8,
    path: [:0]const u8,
    baseline_path: [:0]const u8,
    variant_path: [:0]const u8,

    pub fn create(io: Io, arena: std.mem.Allocator, parent_path: []const u8) !WorkDir {
        var parent = try Io.Dir.cwd().openDir(io, parent_path, .{});
        errdefer parent.close(io);

        var work: WorkDir = .{
            .parent = parent,
            .name = undefined,
            .path = undefined,
            .baseline_path = undefined,
            .variant_path = undefined,
        };
        var attempt: usize = 0;
        while (true) : (attempt += 1) {
            if (attempt == work_dir_attempts) return error.PathAlreadyExists;
            var random_bytes: [work_dir_random_bytes]u8 = undefined;
            io.random(&random_bytes);
            _ = std.fmt.bufPrint(&work.name, work_dir_prefix ++ "{x}", .{&random_bytes}) catch unreachable;
            parent.createDir(io, &work.name, work_dir_permissions) catch |err| switch (err) {
                error.PathAlreadyExists => continue,
                else => |e| return e,
            };
            break;
        }
        errdefer parent.deleteTree(io, &work.name) catch {};

        work.path = try parent.realPathFileAlloc(io, &work.name, arena);
        work.baseline_path = try std.fmt.allocPrintSentinel(arena, "{s}/baseline.db", .{work.path}, 0);
        work.variant_path = try std.fmt.allocPrintSentinel(arena, "{s}/variant.db", .{work.path}, 0);
        return work;
    }

    pub fn applyCandidate(
        self: *const WorkDir,
        index_sql: [:0]const u8,
        control: *db.StepControl,
        detail: *db.SnapshotDetail,
    ) db.ApplyError!void {
        return db.applyCreateIndex(self.variant_path, index_sql, control, detail);
    }

    pub fn applyMigration(
        self: *const WorkDir,
        statements: []const db.MigrationStatement,
        control: *db.StepControl,
        detail: *db.SnapshotDetail,
    ) db.MigrationApplyError!void {
        return db.applyMigration(self.variant_path, statements, control, detail);
    }

    pub fn remove(self: *WorkDir, io: Io, stderr: *Io.Writer, cleanup_failed: *bool) void {
        defer self.parent.close(io);
        self.parent.deleteTree(io, &self.name) catch |err| {
            cleanup_failed.* = true;
            stderr.print("error: the temporary directory '{s}' could not be removed: {s}\n", .{ self.path, @errorName(err) }) catch {};
        };
    }
};

pub fn prepareCopies(
    io: Io,
    arena: std.mem.Allocator,
    database_path: [:0]const u8,
    work: *const WorkDir,
    seed: ?cli_seed.Spec,
    needs_variant: bool,
    stderr: *Io.Writer,
    cleanup_failed: *bool,
) ?ExitCode {
    {
        var source: db.Db = .{};
        source.openReadOnly(database_path) catch |err| {
            stderr.print("error: cannot open '{s}' read-only: {s}\n", .{ database_path, openErrorMessage(err) }) catch {};
            return .rejected;
        };
        defer source.close() catch {
            cleanup_failed.* = true;
            stderr.print("error: the database connection could not be closed: {s}\n", .{source.message()}) catch {};
        };

        var detail: db.SnapshotDetail = .{};
        source.copySnapshotTo(work.baseline_path, &detail) catch |err| {
            switch (err) {
                error.SourceBusy => {
                    stderr.print("error: cannot copy '{s}': the database is locked by another connection: ", .{database_path}) catch {};
                    result_rows.writeEscapedText(stderr, detail.text()) catch {};
                    stderr.writeByte('\n') catch {};
                },
                error.SnapshotFailed => {
                    stderr.print("error: cannot copy '{s}' into the temporary directory: ", .{database_path}) catch {};
                    result_rows.writeEscapedText(stderr, detail.text()) catch {};
                    stderr.writeByte('\n') catch {};
                },
            }
            return .rejected;
        };
    }

    if (seed) |spec| {
        if (cli_seed.apply(arena, work.baseline_path, spec, stderr)) |failure| return failure;
    }

    if (signalPending()) return reportInterrupted(stderr);

    if (needs_variant) {
        copyBaselineToVariant(io, work.baseline_path, work.variant_path) catch |err| {
            stderr.print("error: cannot copy the baseline to the variant: {s}\n", .{@errorName(err)}) catch {};
            return .rejected;
        };
    }
    return null;
}

pub fn fileSize(io: Io, path: [:0]const u8, side: Side, stderr: *Io.Writer) ?u64 {
    const stat = Io.Dir.cwd().statFile(io, path, .{}) catch |err| {
        stderr.print("error: cannot read the size of the {t} '{s}': {s}\n", .{ side, path, @errorName(err) }) catch {};
        return null;
    };
    return stat.size;
}

const testing = std.testing;

const fixture_schema: [:0]const u8 =
    \\CREATE TABLE t(a INTEGER, b TEXT);
    \\INSERT INTO t VALUES (1, 'x'), (2, 'y');
    \\CREATE INDEX idx_b ON t(b);
;

const Fixture = struct {
    tmp: testing.TmpDir,
    db_path: [:0]u8,

    fn init() !Fixture {
        var fixture: Fixture = .{ .tmp = testing.tmpDir(.{}), .db_path = undefined };
        errdefer fixture.tmp.cleanup();
        try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "fixture.db", .data = "" });
        fixture.db_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, "fixture.db", testing.allocator);
        errdefer testing.allocator.free(fixture.db_path);
        try db.createTestDatabase(fixture.db_path, fixture_schema);
        return fixture;
    }

    fn deinit(self: *Fixture) void {
        testing.allocator.free(self.db_path);
        self.tmp.cleanup();
    }

    fn workParent(self: *Fixture) ![:0]u8 {
        try self.tmp.dir.createDir(testing.io, "work", .default_dir);
        return self.tmp.dir.realPathFileAlloc(testing.io, "work", testing.allocator);
    }
};

test "an unset or empty TMPDIR means /tmp" {
    try testing.expectEqualStrings("/tmp", tempParentPath(null));
    try testing.expectEqualStrings("/tmp", tempParentPath(""));
    try testing.expectEqualStrings("rel/dir", tempParentPath("rel/dir"));
}

test "the Windows temp parent skips empty and unset values in order" {
    try testing.expectEqualStrings("C:\\tmp", windowsTempParent("C:\\tmp", "C:\\temp", "C:\\profile").?);
    try testing.expectEqualStrings("C:\\temp", windowsTempParent("", "C:\\temp", "C:\\profile").?);
    try testing.expectEqualStrings("C:\\temp", windowsTempParent(null, "C:\\temp", "C:\\profile").?);
    try testing.expectEqualStrings("C:\\profile", windowsTempParent("", "", "C:\\profile").?);
    try testing.expect(windowsTempParent("", "", "") == null);
    try testing.expect(windowsTempParent(null, null, null) == null);
}

test "the temp parent reads TMPDIR on POSIX and the Windows variables on Windows" {
    var environ: std.process.Environ.Map = .init(testing.allocator);
    defer environ.deinit();
    try environ.put("TMPDIR", "posix-dir");
    try environ.put("TMP", "");
    try environ.put("TEMP", "windows-dir");

    if (builtin.os.tag == .windows) {
        try testing.expectEqualStrings("windows-dir", tempParent(&environ).?);
    } else {
        try testing.expectEqualStrings("posix-dir", tempParent(&environ).?);
    }
}

test "the work directory is private and the variant is a byte copy of the baseline" {
    var fixture = try Fixture.init();
    defer fixture.deinit();
    const work_parent = try fixture.workParent();
    defer testing.allocator.free(work_parent);

    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    var work = try WorkDir.create(testing.io, arena_state.allocator(), work_parent);
    var stderr_buffer: [512]u8 = undefined;
    var stderr = Io.Writer.fixed(&stderr_buffer);
    var cleanup_failed = false;
    {
        defer work.remove(testing.io, &stderr, &cleanup_failed);

        try testing.expect(std.mem.startsWith(u8, &work.name, work_dir_prefix));
        const stat = try work.parent.statFile(testing.io, &work.name, .{});
        try testing.expectEqual(@as(std.posix.mode_t, 0o700), stat.permissions.toMode() & 0o777);

        try testing.expectEqual(@as(?ExitCode, null), prepareCopies(testing.io, arena_state.allocator(), fixture.db_path, &work, null, true, &stderr, &cleanup_failed));
        const baseline = try Io.Dir.cwd().readFileAlloc(testing.io, work.baseline_path, testing.allocator, .unlimited);
        defer testing.allocator.free(baseline);
        const variant = try Io.Dir.cwd().readFileAlloc(testing.io, work.variant_path, testing.allocator, .unlimited);
        defer testing.allocator.free(variant);
        try testing.expect(baseline.len > 0);
        try testing.expectEqualSlices(u8, baseline, variant);
    }
    var parent = try fixture.tmp.dir.openDir(testing.io, "work", .{ .iterate = true });
    defer parent.close(testing.io);
    var entries = parent.iterate();
    try testing.expect((try entries.next(testing.io)) == null);
    try testing.expect(!cleanup_failed);
    try testing.expectEqualStrings("", stderr.buffered());
}

test "applyCandidate writes the index into the variant copy only" {
    var fixture = try Fixture.init();
    defer fixture.deinit();
    const work_parent = try fixture.workParent();
    defer testing.allocator.free(work_parent);

    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    var work = try WorkDir.create(testing.io, arena_state.allocator(), work_parent);
    var stderr_buffer: [512]u8 = undefined;
    var stderr = Io.Writer.fixed(&stderr_buffer);
    var cleanup_failed = false;
    {
        defer work.remove(testing.io, &stderr, &cleanup_failed);

        try testing.expectEqual(@as(?ExitCode, null), prepareCopies(testing.io, arena_state.allocator(), fixture.db_path, &work, null, true, &stderr, &cleanup_failed));
        const baseline_before = try Io.Dir.cwd().readFileAlloc(testing.io, work.baseline_path, testing.allocator, .unlimited);
        defer testing.allocator.free(baseline_before);
        const variant_before = try Io.Dir.cwd().readFileAlloc(testing.io, work.variant_path, testing.allocator, .unlimited);
        defer testing.allocator.free(variant_before);
        try testing.expectEqualSlices(u8, baseline_before, variant_before);

        var control = db.StepControl.init(testing.io, 0, cli_control.cancelFlag());
        var detail: db.SnapshotDetail = .{};
        try work.applyCandidate("CREATE INDEX idx_new ON t(a)", &control, &detail);

        var failure: ExitCode = .ok;
        const find_index = "SELECT count(*) FROM sqlite_master WHERE name = 'idx_new'";
        var variant_session: cli_query.QuerySession = .{};
        defer variant_session.close(.variant, &stderr, &cleanup_failed);
        defer variant_session.finalize();
        if (!variant_session.open(work.variant_path, find_index, &.{}, .variant, "", &stderr, &failure)) return error.OpenFailed;
        try testing.expectEqual(@as(i64, 1), (try variant_session.firstRowInt64()).?);

        var baseline_session: cli_query.QuerySession = .{};
        defer baseline_session.close(.baseline, &stderr, &cleanup_failed);
        defer baseline_session.finalize();
        if (!baseline_session.open(work.baseline_path, find_index, &.{}, .baseline, "", &stderr, &failure)) return error.OpenFailed;
        try testing.expectEqual(@as(i64, 0), (try baseline_session.firstRowInt64()).?);

        const baseline_after = try Io.Dir.cwd().readFileAlloc(testing.io, work.baseline_path, testing.allocator, .unlimited);
        defer testing.allocator.free(baseline_after);
        const variant_after = try Io.Dir.cwd().readFileAlloc(testing.io, work.variant_path, testing.allocator, .unlimited);
        defer testing.allocator.free(variant_after);
        try testing.expectEqualSlices(u8, baseline_before, baseline_after);
        try testing.expect(!std.mem.eql(u8, variant_before, variant_after));
    }
    var parent = try fixture.tmp.dir.openDir(testing.io, "work", .{ .iterate = true });
    defer parent.close(testing.io);
    var entries = parent.iterate();
    try testing.expect((try entries.next(testing.io)) == null);
    try testing.expect(!cleanup_failed);
    try testing.expectEqualStrings("", stderr.buffered());
}

const VariantFixture = struct {
    tmp: testing.TmpDir,
    dir_path: []const u8,
    baseline_path: [:0]const u8,
    variant_path: [:0]const u8,
    baseline_bytes: []u8,

    fn init(arena: std.mem.Allocator, size: usize) !VariantFixture {
        var fixture: VariantFixture = .{
            .tmp = testing.tmpDir(.{}),
            .dir_path = undefined,
            .baseline_path = undefined,
            .variant_path = undefined,
            .baseline_bytes = undefined,
        };
        errdefer fixture.tmp.cleanup();
        const dir_path = try fixture.tmp.dir.realPathFileAlloc(testing.io, ".", arena);
        fixture.dir_path = dir_path;
        fixture.baseline_path = try std.fmt.allocPrintSentinel(arena, "{s}/baseline.db", .{dir_path}, 0);
        fixture.variant_path = try std.fmt.allocPrintSentinel(arena, "{s}/variant.db", .{dir_path}, 0);
        fixture.baseline_bytes = try arena.alloc(u8, size);
        for (fixture.baseline_bytes, 0..) |*byte, index| byte.* = @truncate(index);
        try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "baseline.db", .data = fixture.baseline_bytes });
        return fixture;
    }

    fn deinit(self: *VariantFixture) void {
        self.tmp.cleanup();
    }
};

test "a variant written after the copy leaves the baseline unchanged" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var fixture = try VariantFixture.init(arena, 1 << 20);
    defer fixture.deinit();

    try copyBaselineToVariant(testing.io, fixture.baseline_path, fixture.variant_path);

    const variant_before = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.variant_path, arena, .unlimited);
    try testing.expectEqualSlices(u8, fixture.baseline_bytes, variant_before);

    var variant_file = try Io.Dir.cwd().openFile(testing.io, fixture.variant_path, .{ .mode = .write_only });
    defer variant_file.close(testing.io);
    try variant_file.writePositionalAll(testing.io, "changed", 4096);

    const baseline_after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.baseline_path, arena, .unlimited);
    try testing.expectEqualSlices(u8, fixture.baseline_bytes, baseline_after);
    const variant_after = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.variant_path, arena, .unlimited);
    try testing.expectEqualStrings("changed", variant_after[4096..4103]);
    try testing.expect(!std.mem.eql(u8, fixture.baseline_bytes, variant_after));
}

test "the variant is cloned where the filesystem supports a clone and copied where it does not" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var fixture = try VariantFixture.init(arena, 1 << 20);
    defer fixture.deinit();
    const probe_path = try std.fmt.allocPrintSentinel(arena, "{s}/probe.db", .{fixture.dir_path}, 0);
    const probe_copy_path = try std.fmt.allocPrintSentinel(arena, "{s}/probe-copy.db", .{fixture.dir_path}, 0);

    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "probe.db", .data = "probe" });
    const filesystem_cloned = if (filesystem_clones) clonefile(probe_path, probe_copy_path, 0) == 0 else false;
    const cloned = cloneVariant(testing.io, fixture.baseline_path, fixture.variant_path);
    try testing.expectEqual(filesystem_cloned, cloned);
    if (cloned) {
        const variant = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.variant_path, arena, .unlimited);
        try testing.expectEqualSlices(u8, fixture.baseline_bytes, variant);
    } else {
        try testing.expectError(error.FileNotFound, Io.Dir.cwd().statFile(testing.io, fixture.variant_path, .{}));
        try copyBaselineToVariant(testing.io, fixture.baseline_path, fixture.variant_path);
        const variant = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.variant_path, arena, .unlimited);
        try testing.expectEqualSlices(u8, fixture.baseline_bytes, variant);
    }
}

test "a clone that fails falls back to a byte copy" {
    if (builtin.os.tag != .macos) return error.SkipZigTest;
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var fixture = try VariantFixture.init(arena, 1 << 20);
    defer fixture.deinit();
    try fixture.tmp.dir.writeFile(testing.io, .{ .sub_path = "variant.db", .data = "stale" });

    try copyBaselineToVariant(testing.io, fixture.baseline_path, fixture.variant_path);

    const variant = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.variant_path, arena, .unlimited);
    try testing.expectEqualSlices(u8, fixture.baseline_bytes, variant);
    const baseline = try Io.Dir.cwd().readFileAlloc(testing.io, fixture.baseline_path, arena, .unlimited);
    try testing.expectEqualSlices(u8, fixture.baseline_bytes, baseline);
}

test "a baseline-only copy leaves the variant absent" {
    var fixture = try Fixture.init();
    defer fixture.deinit();
    const work_parent = try fixture.workParent();
    defer testing.allocator.free(work_parent);

    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    var work = try WorkDir.create(testing.io, arena_state.allocator(), work_parent);
    var stderr_buffer: [512]u8 = undefined;
    var stderr = Io.Writer.fixed(&stderr_buffer);
    var cleanup_failed = false;
    {
        defer work.remove(testing.io, &stderr, &cleanup_failed);

        try testing.expectEqual(@as(?ExitCode, null), prepareCopies(testing.io, arena_state.allocator(), fixture.db_path, &work, null, false, &stderr, &cleanup_failed));
        const baseline = try Io.Dir.cwd().readFileAlloc(testing.io, work.baseline_path, testing.allocator, .unlimited);
        defer testing.allocator.free(baseline);
        try testing.expect(baseline.len > 0);
        try testing.expectError(error.FileNotFound, Io.Dir.cwd().statFile(testing.io, work.variant_path, .{}));
    }
    try testing.expect(!cleanup_failed);
    try testing.expectEqualStrings("", stderr.buffered());
}
