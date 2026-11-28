const std = @import("std");
const Io = std.Io;
const builtin = @import("builtin");
const sql_lexer = @import("sql/lexer.zig");
const sqlite = @import("sqlite.zig");
const result = @import("result.zig");

pub const Mode = enum { internal, user_select, user_dml, user_ddl, user_migration };

pub const OpenError = error{
    OpenFailed,
    NotReadOnlyConnection,
    NotWritableConnection,
    GuardSetupFailed,
};

pub const CloseError = error{CloseFailed};

pub const SnapshotError = error{
    SourceBusy,
    SnapshotFailed,
};

pub const SnapshotDetail = struct {
    buffer: [256]u8 = undefined,
    len: usize = 0,
    error_code: c_int = 0,
    statement_index: usize = 0,

    pub fn text(self: *const SnapshotDetail) []const u8 {
        return self.buffer[0..self.len];
    }

    fn capture(self: *SnapshotDetail, conn: *sqlite.sqlite3) void {
        self.error_code = sqlite.sqlite3_errcode(conn) & 0xff;
        const message_text = std.mem.span(sqlite.sqlite3_errmsg(conn));
        self.len = @min(message_text.len, self.buffer.len);
        @memcpy(self.buffer[0..self.len], message_text[0..self.len]);
    }
};

pub const StepError = error{
    StepFailed,
    Timeout,
    Interrupted,
};

pub const ApplyError = CheckError || error{
    OpenFailed,
    GuardSetupFailed,
    Timeout,
    Interrupted,
    ApplyFailed,
};

pub const MigrationKind = enum {
    create_index,
    drop_index,
    create_table,
    alter_table,

    pub fn text(self: MigrationKind) []const u8 {
        return switch (self) {
            .create_index => "create_index",
            .drop_index => "drop_index",
            .create_table => "create_table",
            .alter_table => "alter_table",
        };
    }
};

pub const MigrationStatement = struct {
    kind: MigrationKind,
    sql: [:0]const u8,
};

pub const MigrationError = error{
    MigrationEmpty,
    MigrationStatementNotAllowed,
};

pub const MigrationApplyError = error{
    OpenFailed,
    GuardSetupFailed,
    MigrationApplyFailed,
    Timeout,
    Interrupted,
};

pub const ExplainError = error{
    ExplainFailed,
};

pub const InterruptReason = enum { timeout, signal };

pub const StepControl = struct {
    io: Io,
    timeout_ms: u64,
    cancel: *const std.atomic.Value(bool),
    reason: ?InterruptReason = null,
    deadline_ns: ?i96 = null,

    pub fn init(io: Io, timeout_ms: u64, cancel: *const std.atomic.Value(bool)) StepControl {
        return .{ .io = io, .timeout_ms = timeout_ms, .cancel = cancel };
    }

    pub fn start(self: *StepControl) void {
        self.reason = null;
        const now = Io.Clock.now(.awake, self.io).nanoseconds;
        self.deadline_ns = if (self.timeout_ms == 0) null else now + @as(i96, @intCast(self.timeout_ms)) * std.time.ns_per_ms;
    }

    fn shouldStop(self: *StepControl) bool {
        if (self.cancel.load(.monotonic)) {
            self.reason = .signal;
            return true;
        }
        if (self.deadline_ns) |deadline| {
            if (Io.Clock.now(.awake, self.io).nanoseconds >= deadline) {
                self.reason = .timeout;
                return true;
            }
        }
        return false;
    }
};

const progress_opcodes: c_int = 1000;

pub const CheckError = error{
    EmptyStatement,
    MultipleStatements,
    StatementRejected,
    StatementInvalid,
    StatementNotReadOnly,
    StatementNotWrite,
    StatementNotCreateIndex,
};

pub const BytesInUseError = CheckError || StepError;

fn diagnosticStepError(rc: c_int, control: *StepControl) StepError {
    if (rc == sqlite.SQLITE_INTERRUPT) if (control.reason) |reason| return switch (reason) {
        .timeout => error.Timeout,
        .signal => error.Interrupted,
    };
    return error.StepFailed;
}

fn controlStopError(control: *StepControl) ?StepError {
    if (!control.shouldStop()) return null;
    return switch (control.reason.?) {
        .timeout => error.Timeout,
        .signal => error.Interrupted,
    };
}

pub const TableWarnings = struct {
    no_analyze_stats: bool = false,
    data_too_small: bool = false,
    rows: u64 = 0,
};

pub const Clues = struct {
    nondeterministic_function: ?[]const u8 = null,
    schema_table: ?[]const u8 = null,
    order_dependent_function: ?[]const u8 = null,
    time_function: ?[]const u8 = null,
    view_or_cte: bool = false,

    pub fn merge(a: Clues, b: Clues) Clues {
        return .{
            .nondeterministic_function = a.nondeterministic_function orelse b.nondeterministic_function,
            .schema_table = a.schema_table orelse b.schema_table,
            .order_dependent_function = a.order_dependent_function orelse b.order_dependent_function,
            .time_function = a.time_function orelse b.time_function,
            .view_or_cte = a.view_or_cte or b.view_or_cte,
        };
    }

    pub fn alwaysIncomparable(self: Clues) bool {
        return self.nondeterministic_function != null or self.schema_table != null;
    }
};

pub const nondeterministic_functions = [_][]const u8{
    "random", "randomblob", "changes", "last_insert_rowid", "total_changes",
};

pub const time_functions = [_][]const u8{
    "julianday", "unixepoch", "date",         "time",         "datetime",
    "strftime",  "timediff",  "current_time", "current_date", "current_timestamp",
};

pub const order_dependent_functions = [_][]const u8{
    "sum",              "avg",               "total",             "group_concat",       "string_agg",
    "json_group_array", "json_group_object", "jsonb_group_array", "jsonb_group_object", "row_number",
    "ntile",            "first_value",       "last_value",        "nth_value",          "lag",
    "lead",
};

const schema_tables = [_][]const u8{ "sqlite_schema", "sqlite_master", "sqlite_temp_schema", "sqlite_temp_master" };
const stat_table_prefix = "sqlite_stat";

pub fn findName(list: []const []const u8, name: []const u8) ?[]const u8 {
    for (list) |entry| {
        if (std.ascii.eqlIgnoreCase(entry, name)) return entry;
    }
    return null;
}

const max_observed_actions = 64;

const IndexTarget = struct {
    allocator: std.mem.Allocator,
    table: ?[]const u8 = null,
};

pub const IndexOrigin = enum { created, unique_constraint, primary_key };

pub const IndexColumn = struct {
    name: []const u8,
    collation: []const u8,
    descending: bool,
};

pub const IndexInfo = struct {
    name: []const u8,
    table: []const u8,
    origin: IndexOrigin = .created,
    unique: bool = false,
    partial: bool = false,
    unreadable: bool = false,
    columns: []IndexColumn = &.{},
};

pub const RowidPrimaryKey = struct {
    table: []const u8,
    column: []const u8,
};

pub const IndexCatalog = struct {
    indexes: []IndexInfo = &.{},
    rowid_primary_keys: []RowidPrimaryKey = &.{},

    pub fn deinit(self: IndexCatalog, allocator: std.mem.Allocator) void {
        for (self.indexes) |info| freeIndexInfo(allocator, info);
        allocator.free(self.indexes);
        for (self.rowid_primary_keys) |key| {
            allocator.free(key.table);
            allocator.free(key.column);
        }
        allocator.free(self.rowid_primary_keys);
    }
};

fn freeIndexInfo(allocator: std.mem.Allocator, info: IndexInfo) void {
    allocator.free(info.name);
    allocator.free(info.table);
    for (info.columns) |column| {
        allocator.free(column.name);
        allocator.free(column.collation);
    }
    allocator.free(info.columns);
}

pub const IndexCatalogError = CheckError || StepError || std.mem.Allocator.Error || error{IndexCatalogFailed};

const catalog_tables = "SELECT name FROM main.sqlite_schema WHERE type = 'table' AND name NOT GLOB 'sqlite_*' ORDER BY name";

const catalog_pragma_list = "PRAGMA main.index_list(";

const catalog_pragma_xinfo = "PRAGMA main.index_xinfo(";

const catalog_pragma_table_info = "PRAGMA main.table_info(";

fn catalogPragma(allocator: std.mem.Allocator, prefix: []const u8, name: []const u8) std.mem.Allocator.Error![:0]u8 {
    var buffer: std.ArrayList(u8) = .empty;
    defer buffer.deinit(allocator);
    try buffer.appendSlice(allocator, prefix);
    try buffer.append(allocator, '"');
    for (name) |byte| {
        try buffer.append(allocator, byte);
        if (byte == '"') try buffer.append(allocator, byte);
    }
    try buffer.appendSlice(allocator, "\")");
    return allocator.dupeSentinel(u8, buffer.items, 0);
}

fn indexOrigin(text: ?[*:0]const u8) IndexOrigin {
    const bytes = std.mem.span(text orelse return .created);
    if (bytes.len == 0) return .created;
    return switch (bytes[0]) {
        'u' => .unique_constraint,
        'p' => .primary_key,
        else => .created,
    };
}

pub const Db = struct {
    index_target: ?*IndexTarget = null,
    handle: ?*sqlite.sqlite3 = null,
    mode: Mode = .internal,
    seen_create_index: bool = false,
    seen_write: bool = false,
    candidate_index: [256]u8 = undefined,
    candidate_index_len: usize = 0,
    clues: Clues = .{},
    observed: [max_observed_actions]c_int = @splat(0),
    observed_count: usize = 0,

    pub fn openReadOnly(self: *Db, path: [:0]const u8) OpenError!void {
        var handle: ?*sqlite.sqlite3 = null;
        const rc = sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READONLY, null);
        const conn = handle orelse return error.OpenFailed;
        if (rc != sqlite.SQLITE_OK) {
            _ = sqlite.sqlite3_close(conn);
            return error.OpenFailed;
        }
        self.* = .{ .handle = conn };
        errdefer {
            _ = sqlite.sqlite3_close(conn);
            self.* = .{};
        }

        if (sqlite.sqlite3_db_readonly(conn, "main") != 1) return error.NotReadOnlyConnection;

        if (!disableDoubleQuotedStrings(conn)) return error.GuardSetupFailed;
        if (sqlite.sqlite3_db_config(conn, sqlite.SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, @as(c_int, 1), @as(?*c_int, null)) != sqlite.SQLITE_OK) {
            return error.GuardSetupFailed;
        }

        if (sqlite.sqlite3_set_authorizer(conn, authorizer, self) != sqlite.SQLITE_OK) {
            return error.GuardSetupFailed;
        }
        if (sqlite.sqlite3_exec(conn, "PRAGMA query_only=1", null, null, null) != sqlite.SQLITE_OK) {
            return error.GuardSetupFailed;
        }
    }

    pub fn openWritable(self: *Db, path: [:0]const u8) OpenError!void {
        var handle: ?*sqlite.sqlite3 = null;
        const flags = sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_NOFOLLOW;
        const rc = sqlite.sqlite3_open_v2(path, &handle, flags, null);
        const conn = handle orelse return error.OpenFailed;
        if (rc != sqlite.SQLITE_OK) {
            _ = sqlite.sqlite3_close(conn);
            return error.OpenFailed;
        }
        self.* = .{ .handle = conn };
        errdefer {
            _ = sqlite.sqlite3_close(conn);
            self.* = .{};
        }

        if (sqlite.sqlite3_db_readonly(conn, "main") != 0) return error.NotWritableConnection;

        if (!disableDoubleQuotedStrings(conn)) return error.GuardSetupFailed;
        if (sqlite.sqlite3_exec(conn, "PRAGMA foreign_keys=ON", null, null, null) != sqlite.SQLITE_OK) {
            return error.GuardSetupFailed;
        }

        if (sqlite.sqlite3_set_authorizer(conn, authorizer, self) != sqlite.SQLITE_OK) {
            return error.GuardSetupFailed;
        }
    }

    pub fn close(self: *Db) CloseError!void {
        const conn = self.handle orelse return;
        if (sqlite.sqlite3_close(conn) != sqlite.SQLITE_OK) return error.CloseFailed;
        self.* = .{};
    }

    pub fn copySnapshotTo(self: *Db, dest_path: [:0]const u8, detail: *SnapshotDetail) SnapshotError!void {
        detail.len = 0;
        detail.error_code = 0;
        var handle: ?*sqlite.sqlite3 = null;
        const flags = sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_CREATE | sqlite.SQLITE_OPEN_NOFOLLOW;
        const open_rc = sqlite.sqlite3_open_v2(dest_path, &handle, flags, null);
        const dest = handle orelse return error.SnapshotFailed;
        var closed = false;
        defer if (!closed) {
            _ = sqlite.sqlite3_close(dest);
        };
        if (open_rc != sqlite.SQLITE_OK) {
            detail.capture(dest);
            return error.SnapshotFailed;
        }

        const backup = sqlite.sqlite3_backup_init(dest, "main", self.connection(), "main") orelse {
            detail.capture(dest);
            return error.SnapshotFailed;
        };
        const step_rc = sqlite.sqlite3_backup_step(backup, -1);
        const finish_rc = sqlite.sqlite3_backup_finish(backup);
        if (step_rc != sqlite.SQLITE_DONE or finish_rc != sqlite.SQLITE_OK) {
            detail.capture(dest);
            if (step_rc & 0xff == sqlite.SQLITE_BUSY) return error.SourceBusy;
            return error.SnapshotFailed;
        }

        if (sqlite.sqlite3_exec(dest, "PRAGMA journal_mode=DELETE", null, null, null) != sqlite.SQLITE_OK) {
            detail.capture(dest);
            return error.SnapshotFailed;
        }

        closed = true;
        if (sqlite.sqlite3_close(dest) != sqlite.SQLITE_OK) {
            detail.capture(dest);
            _ = sqlite.sqlite3_close(dest);
            return error.SnapshotFailed;
        }
    }

    pub fn prepareSelect(self: *Db, sql: [:0]const u8) CheckError!*sqlite.sqlite3_stmt {
        self.clues = .{};
        const previous = self.enterMode(.user_select);
        defer self.mode = previous;

        const statement = (try self.prepareSingle(sql)) orelse return error.EmptyStatement;
        errdefer _ = sqlite.sqlite3_finalize(statement);

        if (sqlite.sqlite3_stmt_readonly(statement) != 1) return error.StatementNotReadOnly;
        return statement;
    }

    pub fn checkSelect(self: *Db, sql: [:0]const u8) CheckError!void {
        const statement = try self.prepareSelect(sql);
        _ = sqlite.sqlite3_finalize(statement);
    }

    pub fn checkWrite(self: *Db, sql: [:0]const u8) CheckError!void {
        const statement = try self.prepareWrite(sql);
        _ = sqlite.sqlite3_finalize(statement);
    }

    pub fn prepareWrite(self: *Db, sql: [:0]const u8) CheckError!*sqlite.sqlite3_stmt {
        self.clues = .{};
        const previous = self.enterMode(.user_dml);
        defer self.mode = previous;

        if (!startsWithWriteKeyword(sql)) return error.StatementNotWrite;

        const statement = (try self.prepareSingle(sql)) orelse return error.EmptyStatement;
        errdefer _ = sqlite.sqlite3_finalize(statement);

        if (sqlite.sqlite3_stmt_readonly(statement) != 0) return error.StatementNotWrite;
        if (!self.seen_write) return error.StatementNotWrite;
        return statement;
    }

    pub fn checkCreateIndex(self: *Db, sql: [:0]const u8) CheckError!void {
        const previous = self.enterMode(.user_ddl);
        defer self.mode = previous;

        const statement = (try self.prepareSingle(sql)) orelse return error.EmptyStatement;
        defer _ = sqlite.sqlite3_finalize(statement);

        if (!self.seen_create_index) return error.StatementNotCreateIndex;
        if (sqlite.sqlite3_stmt_readonly(statement) != 0) return error.StatementNotCreateIndex;
    }

    pub const SchemaEntry = struct {
        name: []const u8,
        sql: []const u8,
    };

    pub fn readSchemaEntries(self: *Db, allocator: std.mem.Allocator) ![]SchemaEntry {
        const previous = self.enterMode(.user_select);
        const saved_clues = self.clues;
        defer self.mode = previous;
        defer self.clues = saved_clues;

        const statement = (try self.prepareSingle("SELECT name, sql FROM main.sqlite_schema WHERE sql IS NOT NULL")) orelse return error.SchemaReadFailed;
        defer _ = sqlite.sqlite3_finalize(statement);

        var entries: std.ArrayList(SchemaEntry) = .empty;
        errdefer {
            for (entries.items) |entry| {
                allocator.free(entry.name);
                allocator.free(entry.sql);
            }
            entries.deinit(allocator);
        }
        while (true) {
            switch (sqlite.sqlite3_step(statement)) {
                sqlite.SQLITE_ROW => {
                    const name_text = sqlite.sqlite3_column_text(statement, 0) orelse "";
                    const sql_text = sqlite.sqlite3_column_text(statement, 1) orelse "";
                    const name_len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 0));
                    const sql_len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 1));
                    try entries.append(allocator, .{
                        .name = try allocator.dupe(u8, name_text[0..name_len]),
                        .sql = try allocator.dupe(u8, sql_text[0..sql_len]),
                    });
                },
                sqlite.SQLITE_DONE => break,
                else => return error.SchemaReadFailed,
            }
        }
        return try entries.toOwnedSlice(allocator);
    }

    pub fn stepAll(self: *Db, statement: *sqlite.sqlite3_stmt, control: *StepControl, collector: ?*result.RowCollector) StepError!u64 {
        return self.stepAllInMode(.user_select, statement, control, collector);
    }

    pub fn stepDml(self: *Db, statement: *sqlite.sqlite3_stmt, control: *StepControl, collector: ?*result.RowCollector) StepError!u64 {
        return self.stepAllInMode(.user_dml, statement, control, collector);
    }

    fn stepAllInMode(self: *Db, mode: Mode, statement: *sqlite.sqlite3_stmt, control: *StepControl, collector: ?*result.RowCollector) StepError!u64 {
        const previous = self.enterMode(mode);
        defer self.mode = previous;

        control.start();

        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);

        var rows: u64 = 0;
        while (true) {
            switch (sqlite.sqlite3_step(statement)) {
                sqlite.SQLITE_ROW => {
                    rows += 1;
                    if (collector) |rows_out| rows_out.add(statement);
                },
                sqlite.SQLITE_DONE => return rows,
                else => |rc| {
                    if (rc == sqlite.SQLITE_INTERRUPT) {
                        if (control.reason) |reason| return switch (reason) {
                            .timeout => error.Timeout,
                            .signal => error.Interrupted,
                        };
                    }
                    return error.StepFailed;
                },
            }
        }
    }

    pub fn beginWrite(self: *Db, control: *StepControl) StepError!void {
        const previous = self.enterMode(.internal);
        defer self.mode = previous;
        control.start();
        if (controlStopError(control)) |stop| return stop;
        if (sqlite.sqlite3_exec(self.connection(), "BEGIN IMMEDIATE", null, null, null) != sqlite.SQLITE_OK) return error.StepFailed;
    }

    pub fn rollbackWrite(self: *Db) StepError!void {
        if (sqlite.sqlite3_get_autocommit(self.connection()) != 0) return;
        const previous = self.enterMode(.internal);
        defer self.mode = previous;
        if (sqlite.sqlite3_exec(self.connection(), "ROLLBACK", null, null, null) != sqlite.SQLITE_OK) return error.StepFailed;
    }

    pub fn changes(self: *const Db) u64 {
        return @intCast(@max(sqlite.sqlite3_changes64(self.connection()), 0));
    }

    pub fn totalChanges(self: *const Db) u64 {
        return @intCast(@max(sqlite.sqlite3_total_changes64(self.connection()), 0));
    }

    pub fn explainPlan(
        self: *Db,
        allocator: std.mem.Allocator,
        sql: [:0]const u8,
        binds: []const BindArg,
    ) (CheckError || BindError || ExplainError || StepError || std.mem.Allocator.Error)!Plan {
        return self.explainPlanBounded(allocator, sql, binds, null);
    }

    pub fn explainDml(
        self: *Db,
        allocator: std.mem.Allocator,
        sql: [:0]const u8,
        binds: []const BindArg,
        control: *StepControl,
    ) (CheckError || BindError || ExplainError || StepError || std.mem.Allocator.Error)!Plan {
        return self.explainPlanInMode(allocator, sql, binds, control, .user_dml);
    }

    pub fn explainPlanBounded(
        self: *Db,
        allocator: std.mem.Allocator,
        sql: [:0]const u8,
        binds: []const BindArg,
        control: ?*StepControl,
    ) (CheckError || BindError || ExplainError || StepError || std.mem.Allocator.Error)!Plan {
        return self.explainPlanInMode(allocator, sql, binds, control, .user_select);
    }

    fn explainPlanInMode(
        self: *Db,
        allocator: std.mem.Allocator,
        sql: [:0]const u8,
        binds: []const BindArg,
        control: ?*StepControl,
        mode: Mode,
    ) (CheckError || BindError || ExplainError || StepError || std.mem.Allocator.Error)!Plan {
        if (control) |running| {
            running.start();
            if (controlStopError(running)) |stop| return stop;
            sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, running);
        }
        defer if (control != null) {
            sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        };

        const statement = switch (mode) {
            .user_dml => try self.prepareWrite(sql),
            else => try self.prepareSelect(sql),
        };
        defer _ = sqlite.sqlite3_finalize(statement);
        try bindAll(statement, binds);

        const previous = self.enterMode(mode);
        defer self.mode = previous;

        if (sqlite.sqlite3_stmt_explain(statement, 2) != sqlite.SQLITE_OK) return error.ExplainFailed;
        if (sqlite.sqlite3_column_count(statement) != 4) return error.ExplainFailed;

        var rows: std.ArrayList(PlanRow) = .empty;
        errdefer {
            for (rows.items) |row| allocator.free(row.detail);
            rows.deinit(allocator);
        }
        while (true) {
            switch (sqlite.sqlite3_step(statement)) {
                sqlite.SQLITE_ROW => {
                    const text = sqlite.sqlite3_column_text(statement, 3) orelse return error.ExplainFailed;
                    const detail = try allocator.dupe(u8, std.mem.span(text));
                    errdefer allocator.free(detail);
                    try rows.append(allocator, .{
                        .id = sqlite.sqlite3_column_int64(statement, 0),
                        .parent = sqlite.sqlite3_column_int64(statement, 1),
                        .label = classifyDetail(detail),
                        .detail = detail,
                    });
                },
                sqlite.SQLITE_DONE => break,
                else => |rc| {
                    if (control) |running| {
                        if (rc == sqlite.SQLITE_INTERRUPT) return diagnosticStepError(rc, running);
                    }
                    return error.ExplainFailed;
                },
            }
        }
        if (control) |running| {
            if (controlStopError(running)) |stop| return stop;
        }
        return .{ .rows = try rows.toOwnedSlice(allocator) };
    }

    pub fn indexTarget(self: *Db, allocator: std.mem.Allocator, sql: [:0]const u8) ![]const u8 {
        var capture: IndexTarget = .{ .allocator = allocator };
        self.index_target = &capture;
        defer self.index_target = null;
        errdefer if (capture.table) |table| allocator.free(table);
        try self.checkCreateIndex(sql);
        return capture.table orelse error.OutOfMemory;
    }

    pub fn findBindDependentPartialIndex(
        self: *Db,
        allocator: std.mem.Allocator,
        plan: Plan,
        sql: [:0]const u8,
        binds: []const BindArg,
        control: *StepControl,
    ) !?[]const u8 {
        if (binds.len == 0) return null;
        if (!planMentionsAnyIndex(plan)) return null;

        var names = self.diagnosticTexts(allocator, "SELECT name FROM main.sqlite_schema WHERE type = 'index' AND sql IS NOT NULL", &.{}, control) catch return null;
        defer {
            for (names.items) |name| allocator.free(name);
            names.deinit(allocator);
        }

        var used: std.ArrayList([]const u8) = .empty;
        defer used.deinit(allocator);
        for (plan.rows) |row| {
            const name = usedIndexName(row.detail, names.items) orelse continue;
            var seen = false;
            for (used.items) |existing| {
                if (std.ascii.eqlIgnoreCase(existing, name)) {
                    seen = true;
                    break;
                }
            }
            if (!seen) try used.append(allocator, name);
        }
        if (used.items.len == 0) return null;

        const unknown_binds = try allocator.alloc(BindArg, binds.len);
        defer allocator.free(unknown_binds);
        for (unknown_binds, 0..) |*bind, position| bind.* = .{ .number = position + 1, .value = .null };

        const saved_clues = self.clues;
        defer self.clues = saved_clues;
        const unknown_plan = self.explainPlanBounded(allocator, sql, unknown_binds, control) catch return null;
        defer unknown_plan.deinit(allocator);

        for (used.items) |name| {
            if (planUsesIndex(unknown_plan, names.items, name)) continue;
            const partial = self.indexIsPartial(allocator, name, control) catch return null;
            if (!partial) continue;
            return try allocator.dupe(u8, name);
        }
        return null;
    }

    fn indexIsPartial(self: *Db, allocator: std.mem.Allocator, name: []const u8, control: *StepControl) !bool {
        const table = (try self.diagnosticText(allocator, "SELECT tbl_name FROM main.sqlite_schema WHERE type = 'index' AND name = ?1 COLLATE NOCASE", &.{
            .{ .number = 1, .value = .{ .text = name } },
        }, control)) orelse return false;
        defer allocator.free(table);

        var query: Io.Writer.Allocating = .init(allocator);
        defer query.deinit();
        try query.writer.writeAll("PRAGMA main.index_list(\"");
        for (table) |byte| {
            try query.writer.writeByte(byte);
            if (byte == '"') try query.writer.writeByte(byte);
        }
        try query.writer.writeAll("\")");
        const sql = try allocator.dupeSentinel(u8, query.written(), 0);
        defer allocator.free(sql);

        const previous = self.enterMode(.internal);
        defer self.mode = previous;
        const statement = (try self.prepareSingle(sql)) orelse return false;
        defer _ = sqlite.sqlite3_finalize(statement);
        if (sqlite.sqlite3_column_count(statement) < 5) return false;

        control.start();
        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        while (true) {
            switch (sqlite.sqlite3_step(statement)) {
                sqlite.SQLITE_ROW => {
                    const text = sqlite.sqlite3_column_text(statement, 1) orelse continue;
                    const len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 1));
                    if (std.ascii.eqlIgnoreCase(text[0..len], name)) return sqlite.sqlite3_column_int64(statement, 4) != 0;
                },
                sqlite.SQLITE_DONE => return false,
                else => |rc| return diagnosticStepError(rc, control),
            }
        }
    }

    pub fn readIndexCatalog(self: *Db, allocator: std.mem.Allocator, control: *StepControl) IndexCatalogError!IndexCatalog {
        const previous = self.enterMode(.internal);
        defer self.mode = previous;
        const saved_clues = self.clues;
        defer self.clues = saved_clues;

        var tables: std.ArrayList([]const u8) = .empty;
        defer {
            for (tables.items) |name| allocator.free(name);
            tables.deinit(allocator);
        }
        {
            const statement = (try self.prepareSingle(catalog_tables)) orelse return error.IndexCatalogFailed;
            defer _ = sqlite.sqlite3_finalize(statement);
            control.start();
            sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
            defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
            while (true) {
                switch (sqlite.sqlite3_step(statement)) {
                    sqlite.SQLITE_ROW => {
                        const text = sqlite.sqlite3_column_text(statement, 0) orelse continue;
                        const len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 0));
                        const name = try allocator.dupe(u8, text[0..len]);
                        tables.append(allocator, name) catch |err| {
                            allocator.free(name);
                            return err;
                        };
                    },
                    sqlite.SQLITE_DONE => break,
                    else => |rc| return diagnosticStepError(rc, control),
                }
            }
        }

        var indexes: std.ArrayList(IndexInfo) = .empty;
        errdefer {
            for (indexes.items) |info| freeIndexInfo(allocator, info);
            indexes.deinit(allocator);
        }
        var rowid_primary_keys: std.ArrayList(RowidPrimaryKey) = .empty;
        errdefer {
            for (rowid_primary_keys.items) |key| {
                allocator.free(key.table);
                allocator.free(key.column);
            }
            rowid_primary_keys.deinit(allocator);
        }

        for (tables.items) |table| {
            var has_primary_key_index = false;
            const list_sql = try catalogPragma(allocator, catalog_pragma_list, table);
            defer allocator.free(list_sql);
            {
                const statement = (try self.prepareSingle(list_sql)) orelse return error.IndexCatalogFailed;
                defer _ = sqlite.sqlite3_finalize(statement);
                if (sqlite.sqlite3_column_count(statement) < 5) return error.IndexCatalogFailed;
                control.start();
                sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
                defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
                while (true) {
                    switch (sqlite.sqlite3_step(statement)) {
                        sqlite.SQLITE_ROW => {
                            const name_text = sqlite.sqlite3_column_text(statement, 1) orelse continue;
                            const name_len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 1));
                            const name = try allocator.dupe(u8, name_text[0..name_len]);
                            const origin = indexOrigin(sqlite.sqlite3_column_text(statement, 3));
                            if (origin == .primary_key) has_primary_key_index = true;
                            self.appendIndex(allocator, &indexes, table, name, origin, sqlite.sqlite3_column_int64(statement, 2) != 0, sqlite.sqlite3_column_int64(statement, 4) != 0, control) catch |err| return err;
                        },
                        sqlite.SQLITE_DONE => break,
                        else => |rc| return diagnosticStepError(rc, control),
                    }
                }
            }
            if (has_primary_key_index) continue;
            const table_info_sql = try catalogPragma(allocator, catalog_pragma_table_info, table);
            defer allocator.free(table_info_sql);
            const statement = (try self.prepareSingle(table_info_sql)) orelse return error.IndexCatalogFailed;
            defer _ = sqlite.sqlite3_finalize(statement);
            if (sqlite.sqlite3_column_count(statement) < 6) return error.IndexCatalogFailed;
            control.start();
            sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
            defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
            while (true) {
                switch (sqlite.sqlite3_step(statement)) {
                    sqlite.SQLITE_ROW => {
                        if (sqlite.sqlite3_column_int64(statement, 5) != 1) continue;
                        if (!std.ascii.eqlIgnoreCase(columnText(statement, 2), "INTEGER")) continue;
                        const column = try allocator.dupe(u8, columnText(statement, 1));
                        const table_name = allocator.dupe(u8, table) catch |err| {
                            allocator.free(column);
                            return err;
                        };
                        rowid_primary_keys.append(allocator, .{ .table = table_name, .column = column }) catch |err| {
                            allocator.free(column);
                            allocator.free(table_name);
                            return err;
                        };
                        break;
                    },
                    sqlite.SQLITE_DONE => break,
                    else => |rc| return diagnosticStepError(rc, control),
                }
            }
        }

        const index_slice = try indexes.toOwnedSlice(allocator);
        errdefer {
            for (index_slice) |info| freeIndexInfo(allocator, info);
            allocator.free(index_slice);
        }
        return .{
            .indexes = index_slice,
            .rowid_primary_keys = try rowid_primary_keys.toOwnedSlice(allocator),
        };
    }

    fn appendIndex(
        self: *Db,
        allocator: std.mem.Allocator,
        indexes: *std.ArrayList(IndexInfo),
        table: []const u8,
        name: []const u8,
        origin: IndexOrigin,
        unique: bool,
        partial: bool,
        control: *StepControl,
    ) IndexCatalogError!void {
        errdefer allocator.free(name);
        var columns: std.ArrayList(IndexColumn) = .empty;
        errdefer {
            for (columns.items) |column| {
                allocator.free(column.name);
                allocator.free(column.collation);
            }
            columns.deinit(allocator);
        }
        var opaque_flag = false;
        const xinfo_sql = try catalogPragma(allocator, catalog_pragma_xinfo, name);
        defer allocator.free(xinfo_sql);
        {
            const statement = (try self.prepareSingle(xinfo_sql)) orelse return error.IndexCatalogFailed;
            defer _ = sqlite.sqlite3_finalize(statement);
            if (sqlite.sqlite3_column_count(statement) >= 6) {
                control.start();
                sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
                defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
                while (true) {
                    switch (sqlite.sqlite3_step(statement)) {
                        sqlite.SQLITE_ROW => {
                            if (sqlite.sqlite3_column_int64(statement, 5) == 0) continue;
                            const key_text = sqlite.sqlite3_column_text(statement, 2);
                            const coll_text = sqlite.sqlite3_column_text(statement, 4);
                            const key_name = if (key_text) |text| text[0..@intCast(sqlite.sqlite3_column_bytes(statement, 2))] else "<expression>";
                            const collation = if (coll_text) |text| text[0..@intCast(sqlite.sqlite3_column_bytes(statement, 4))] else "";
                            if (key_text == null) opaque_flag = true;
                            const column_name = try allocator.dupe(u8, key_name);
                            const column_collation = allocator.dupe(u8, collation) catch |err| {
                                allocator.free(column_name);
                                return err;
                            };
                            columns.append(allocator, .{
                                .name = column_name,
                                .collation = column_collation,
                                .descending = sqlite.sqlite3_column_int64(statement, 3) != 0,
                            }) catch |err| {
                                allocator.free(column_name);
                                allocator.free(column_collation);
                                return err;
                            };
                        },
                        sqlite.SQLITE_DONE => break,
                        else => |rc| return diagnosticStepError(rc, control),
                    }
                }
            } else {
                opaque_flag = true;
            }
        }
        const columns_slice = columns.toOwnedSlice(allocator) catch |err| return err;
        const table_name = allocator.dupe(u8, table) catch |err| {
            for (columns_slice) |column| {
                allocator.free(column.name);
                allocator.free(column.collation);
            }
            allocator.free(columns_slice);
            return err;
        };
        const info: IndexInfo = .{
            .name = name,
            .table = table_name,
            .origin = origin,
            .unique = unique,
            .partial = partial,
            .unreadable = opaque_flag,
            .columns = columns_slice,
        };
        indexes.append(allocator, info) catch |err| {
            allocator.free(info.table);
            for (info.columns) |column| {
                allocator.free(column.name);
                allocator.free(column.collation);
            }
            allocator.free(info.columns);
            return err;
        };
    }

    pub fn tableWarnings(self: *Db, allocator: std.mem.Allocator, table: []const u8, control: *StepControl) !TableWarnings {
        const has_stat1 = try self.diagnosticInt("SELECT count(*) FROM main.sqlite_schema WHERE type = 'table' AND name = 'sqlite_stat1'", &.{}, control) != 0;
        const has_stats = has_stat1 and try self.diagnosticInt("SELECT count(*) FROM main.sqlite_stat1 WHERE tbl = ?1 COLLATE NOCASE AND length(trim(stat)) > 0", &.{.{ .number = 1, .value = .{ .text = table } }}, control) != 0;
        var query: Io.Writer.Allocating = .init(allocator);
        defer query.deinit();
        try query.writer.writeAll("SELECT count(*) FROM (SELECT 1 FROM main.\"");
        for (table) |byte| {
            try query.writer.writeByte(byte);
            if (byte == '"') try query.writer.writeByte(byte);
        }
        try query.writer.writeAll("\" LIMIT 1000)");
        const sql = try allocator.dupeSentinel(u8, query.written(), 0);
        defer allocator.free(sql);
        const rows = try self.diagnosticInt(sql, &.{}, control);
        return .{ .no_analyze_stats = !has_stats, .data_too_small = rows < 1000, .rows = if (rows > 0) @as(u64, @intCast(rows)) else 0 };
    }

    fn diagnosticText(self: *Db, allocator: std.mem.Allocator, sql: [:0]const u8, binds: []const BindArg, control: *StepControl) !?[]const u8 {
        const previous = self.enterMode(.user_select);
        const saved = self.clues;
        defer self.mode = previous;
        defer self.clues = saved;
        const statement = try self.prepareSingle(sql) orelse return error.StepFailed;
        defer _ = sqlite.sqlite3_finalize(statement);
        try bindAll(statement, binds);
        control.start();
        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        switch (sqlite.sqlite3_step(statement)) {
            sqlite.SQLITE_DONE => return null,
            sqlite.SQLITE_ROW => {},
            else => |rc| return diagnosticStepError(rc, control),
        }
        const text = sqlite.sqlite3_column_text(statement, 0) orelse return null;
        const len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 0));
        return try allocator.dupe(u8, text[0..len]);
    }

    fn diagnosticTexts(self: *Db, allocator: std.mem.Allocator, sql: [:0]const u8, binds: []const BindArg, control: *StepControl) !std.ArrayList([]const u8) {
        const previous = self.enterMode(.user_select);
        const saved = self.clues;
        defer self.mode = previous;
        defer self.clues = saved;
        const statement = try self.prepareSingle(sql) orelse return error.StepFailed;
        defer _ = sqlite.sqlite3_finalize(statement);
        try bindAll(statement, binds);

        var out: std.ArrayList([]const u8) = .empty;
        errdefer {
            for (out.items) |item| allocator.free(item);
            out.deinit(allocator);
        }

        control.start();
        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        while (true) {
            switch (sqlite.sqlite3_step(statement)) {
                sqlite.SQLITE_ROW => {
                    const text = sqlite.sqlite3_column_text(statement, 0) orelse continue;
                    const len: usize = @intCast(sqlite.sqlite3_column_bytes(statement, 0));
                    const copy = try allocator.dupe(u8, text[0..len]);
                    errdefer allocator.free(copy);
                    try out.append(allocator, copy);
                },
                sqlite.SQLITE_DONE => return out,
                else => |rc| return diagnosticStepError(rc, control),
            }
        }
    }

    fn diagnosticInt(self: *Db, sql: [:0]const u8, binds: []const BindArg, control: *StepControl) !i64 {
        const previous = self.enterMode(.user_select);
        const saved = self.clues;
        defer self.mode = previous;
        defer self.clues = saved;
        const statement = try self.prepareSingle(sql) orelse return error.StepFailed;
        defer _ = sqlite.sqlite3_finalize(statement);
        try bindAll(statement, binds);
        control.start();
        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        const rc = sqlite.sqlite3_step(statement);
        if (rc != sqlite.SQLITE_ROW) return diagnosticStepError(rc, control);
        return sqlite.sqlite3_column_int64(statement, 0);
    }

    pub fn bytesInUse(self: *Db, control: *StepControl) BytesInUseError!u64 {
        const pages = try self.pragmaInt("PRAGMA page_count", control);
        const free = try self.pragmaInt("PRAGMA freelist_count", control);
        const page_size = try self.pragmaInt("PRAGMA page_size", control);
        const used: u64 = @intCast(@max(pages - free, 0));
        const bytes_per_page: u64 = @intCast(@max(page_size, 0));
        return used * bytes_per_page;
    }

    pub fn pragmaInt(self: *Db, sql: [:0]const u8, control: *StepControl) BytesInUseError!i64 {
        const previous = self.enterMode(.internal);
        defer self.mode = previous;
        const statement = try self.prepareSingle(sql) orelse return error.StepFailed;
        defer _ = sqlite.sqlite3_finalize(statement);
        control.start();
        sqlite.sqlite3_progress_handler(self.connection(), progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(self.connection(), 0, null, null);
        const rc = sqlite.sqlite3_step(statement);
        if (rc != sqlite.SQLITE_ROW) return diagnosticStepError(rc, control);
        return sqlite.sqlite3_column_int64(statement, 0);
    }

    pub fn message(self: *const Db) []const u8 {
        return std.mem.span(sqlite.sqlite3_errmsg(self.connection()));
    }

    pub fn errorCode(self: *const Db) c_int {
        return sqlite.sqlite3_errcode(self.connection());
    }

    pub fn candidateIndexName(self: *const Db) ?[]const u8 {
        if (self.candidate_index_len == 0) return null;
        return self.candidate_index[0..self.candidate_index_len];
    }

    pub fn observedActions(self: *const Db) []const c_int {
        return self.observed[0..self.observed_count];
    }

    fn connection(self: *const Db) *sqlite.sqlite3 {
        return self.handle orelse unreachable;
    }

    pub fn prepareSingle(self: *Db, sql: [:0]const u8) CheckError!?*sqlite.sqlite3_stmt {
        var statement: ?*sqlite.sqlite3_stmt = null;
        var tail: ?[*:0]const u8 = null;
        const rc = sqlite.sqlite3_prepare_v2(self.connection(), sql.ptr, -1, &statement, &tail);
        if (rc != sqlite.SQLITE_OK) {
            return if (rc == sqlite.SQLITE_AUTH) error.StatementRejected else error.StatementInvalid;
        }
        const first = statement orelse return null;
        errdefer _ = sqlite.sqlite3_finalize(first);

        if (sqlite.sqlite3_stmt_isexplain(first) != 0) return error.StatementRejected;

        if (tail) |rest| {
            var extra: ?*sqlite.sqlite3_stmt = null;
            var extra_tail: ?[*:0]const u8 = null;
            const extra_rc = sqlite.sqlite3_prepare_v2(self.connection(), rest, -1, &extra, &extra_tail);
            if (extra) |second| {
                _ = sqlite.sqlite3_finalize(second);
                return error.MultipleStatements;
            }
            if (extra_rc != sqlite.SQLITE_OK) return error.MultipleStatements;
        }
        return first;
    }

    pub fn enterMode(self: *Db, mode: Mode) Mode {
        const previous = self.mode;
        self.mode = mode;
        self.seen_create_index = false;
        self.seen_write = false;
        self.candidate_index_len = 0;
        self.observed_count = 0;
        return previous;
    }

    fn record(self: *Db, action_code: c_int) void {
        if (self.observed_count == self.observed.len) return;
        self.observed[self.observed_count] = action_code;
        self.observed_count += 1;
    }

    fn noteClues(self: *Db, action_code: c_int, arg1: ?[*:0]const u8, arg2: ?[*:0]const u8, arg4: ?[*:0]const u8) void {
        if (arg4 != null) self.clues.view_or_cte = true;
        switch (action_code) {
            sqlite.SQLITE_FUNCTION => {
                const name = std.mem.span(arg2 orelse return);
                if (self.clues.nondeterministic_function == null) {
                    self.clues.nondeterministic_function = findName(&nondeterministic_functions, name);
                }
                if (self.clues.order_dependent_function == null) {
                    self.clues.order_dependent_function = findName(&order_dependent_functions, name);
                }
                if (self.clues.time_function == null) {
                    self.clues.time_function = findName(&time_functions, name);
                }
            },
            sqlite.SQLITE_READ => {
                const name = std.mem.span(arg1 orelse return);
                if (self.clues.schema_table != null) return;
                if (findName(&schema_tables, name)) |entry| {
                    self.clues.schema_table = entry;
                } else if (name.len >= stat_table_prefix.len and std.ascii.eqlIgnoreCase(name[0..stat_table_prefix.len], stat_table_prefix)) {
                    self.clues.schema_table = stat_table_prefix ++ "*";
                }
            },
            else => {},
        }
    }

    fn allows(self: *Db, action_code: c_int, arg1: ?[*:0]const u8, arg2: ?[*:0]const u8, arg3: ?[*:0]const u8) bool {
        switch (self.mode) {
            .internal => return true,
            .user_select => return switch (action_code) {
                sqlite.SQLITE_SELECT,
                sqlite.SQLITE_READ,
                sqlite.SQLITE_FUNCTION,
                sqlite.SQLITE_RECURSIVE,
                => true,
                else => false,
            },
            .user_dml => switch (action_code) {
                sqlite.SQLITE_INSERT, sqlite.SQLITE_UPDATE, sqlite.SQLITE_DELETE => {
                    self.seen_write = true;
                    return true;
                },
                sqlite.SQLITE_SELECT, sqlite.SQLITE_READ, sqlite.SQLITE_FUNCTION, sqlite.SQLITE_RECURSIVE => return true,
                else => return false,
            },
            .user_ddl => switch (action_code) {
                sqlite.SQLITE_CREATE_INDEX => {
                    self.seen_create_index = true;
                    if (self.index_target) |capture| {
                        if (capture.table == null) capture.table = capture.allocator.dupe(u8, std.mem.span(arg2 orelse "")) catch null;
                    }
                    const name = std.mem.span(arg1 orelse "");
                    self.candidate_index_len = if (name.len <= self.candidate_index.len) name.len else 0;
                    @memcpy(self.candidate_index[0..self.candidate_index_len], name[0..self.candidate_index_len]);
                    return true;
                },
                sqlite.SQLITE_READ, sqlite.SQLITE_FUNCTION => return true,
                sqlite.SQLITE_INSERT => return isSchemaTable(arg1) and isMainSchema(arg3),
                sqlite.SQLITE_REINDEX => return self.seen_create_index,
                else => return false,
            },
            .user_migration => switch (action_code) {
                sqlite.SQLITE_CREATE_INDEX,
                sqlite.SQLITE_DROP_INDEX,
                sqlite.SQLITE_SELECT,
                sqlite.SQLITE_READ,
                sqlite.SQLITE_FUNCTION,
                sqlite.SQLITE_REINDEX,
                => return true,
                sqlite.SQLITE_CREATE_TABLE => return isMainSchema(arg3),
                sqlite.SQLITE_ALTER_TABLE => return isMainSchema(arg1),
                sqlite.SQLITE_INSERT => return isMainSchema(arg3) and (isSchemaTable(arg1) or isStatTable(arg1)),
                sqlite.SQLITE_DELETE, sqlite.SQLITE_UPDATE => return (isMainSchema(arg3) or isTempSchema(arg3)) and (isSchemaTable(arg1) or isStatTable(arg1)),
                else => return false,
            },
        }
    }
};

pub const BindValue = union(enum) {
    int: i64,
    real: f64,
    text: []const u8,
    null,
};

pub const BindArg = struct {
    number: u64,
    value: BindValue,
};

pub const BindError = error{
    ParameterCountMismatch,
    BindNumberOutOfRange,
    DuplicateBindNumber,
    MissingBindNumber,
    BindFailed,
};

pub fn bindAll(statement: *sqlite.sqlite3_stmt, binds: []const BindArg) BindError!void {
    const count: u32 = @intCast(sqlite.sqlite3_bind_parameter_count(statement));
    std.debug.assert(count <= sqlite.max_parameter_number);

    if (binds.len > count) return error.ParameterCountMismatch;

    var seen: std.StaticBitSet(sqlite.max_parameter_number) = .empty;
    for (binds) |bind| {
        if (bind.number == 0 or bind.number > count) return error.BindNumberOutOfRange;
        const position: usize = @intCast(bind.number - 1);
        if (seen.isSet(position)) return error.DuplicateBindNumber;
        seen.set(position);
    }
    if (binds.len != count) return error.MissingBindNumber;

    for (binds) |bind| {
        const index: c_int = @intCast(bind.number);
        const rc = switch (bind.value) {
            .int => |value| sqlite.sqlite3_bind_int64(statement, index, value),
            .real => |value| sqlite.sqlite3_bind_double(statement, index, value),
            .text => |value| sqlite.sqlite3_bind_text(statement, index, value.ptr, @intCast(value.len), sqlite.SQLITE_TRANSIENT),
            .null => sqlite.sqlite3_bind_null(statement, index),
        };
        if (rc != sqlite.SQLITE_OK) return error.BindFailed;
    }
}

pub const PlanKind = enum {
    scan,
    search,
    temp_btree,
    other,
};

pub const PlanLabel = struct {
    kind: PlanKind,
    covering: bool = false,
    automatic: bool = false,
};

pub const PlanRow = struct {
    id: i64,
    parent: i64,
    label: PlanLabel,
    detail: []const u8,
};

pub const Plan = struct {
    rows: []PlanRow,

    pub fn deinit(self: Plan, allocator: std.mem.Allocator) void {
        for (self.rows) |row| allocator.free(row.detail);
        allocator.free(self.rows);
    }
};

pub fn classifyDetail(detail: []const u8) PlanLabel {
    const kind: PlanKind = if (std.mem.startsWith(u8, detail, "SCAN "))
        .scan
    else if (std.mem.startsWith(u8, detail, "SEARCH "))
        .search
    else if (std.mem.startsWith(u8, detail, "USE TEMP B-TREE"))
        .temp_btree
    else
        .other;
    if (kind != .scan and kind != .search) return .{ .kind = kind };

    const using = " USING ";
    const at = std.mem.indexOf(u8, detail, using) orelse return .{ .kind = kind };
    var rest = detail[at + using.len ..];
    const automatic = std.mem.startsWith(u8, rest, "AUTOMATIC ");
    if (automatic) {
        rest = rest["AUTOMATIC ".len..];
        if (std.mem.startsWith(u8, rest, "PARTIAL ")) rest = rest["PARTIAL ".len..];
    }
    return .{
        .kind = kind,
        .covering = std.mem.startsWith(u8, rest, "COVERING INDEX"),
        .automatic = automatic,
    };
}

fn planMentionsAnyIndex(plan: Plan) bool {
    for (plan.rows) |row| {
        if (std.mem.indexOf(u8, row.detail, "INDEX ") != null) return true;
    }
    return false;
}

pub fn planUsesIndex(plan: Plan, names: []const []const u8, wanted: []const u8) bool {
    for (plan.rows) |row| {
        const used = usedIndexName(row.detail, names) orelse continue;
        if (std.ascii.eqlIgnoreCase(used, wanted)) return true;
    }
    return false;
}

pub fn usedIndexName(detail: []const u8, names: []const []const u8) ?[]const u8 {
    var best: ?[]const u8 = null;
    for (names) |name| {
        if (!detailUsesIndex(detail, name)) continue;
        if (best == null or name.len > best.?.len) best = name;
    }
    return best;
}

fn detailUsesIndex(detail: []const u8, name: []const u8) bool {
    var offset: usize = 0;
    while (std.mem.indexOfPos(u8, detail, offset, "INDEX ")) |at| {
        if (indexReference(detail[at + "INDEX ".len ..], name)) return true;
        offset = at + "INDEX ".len;
    }
    return false;
}

fn indexReference(rest: []const u8, name: []const u8) bool {
    if (!std.mem.startsWith(u8, rest, name)) return false;
    if (name.len == rest.len) return true;
    return rest[name.len] == ' ' and name.len + 1 < rest.len and rest[name.len + 1] == '(';
}

pub const Counters = struct {
    rows_read: u32,
    rows_written: u32,
    fullscan_steps: u32,
    vm_steps: u32,
    sort_ops: u32,
    autoindex_rows: u32,
};

pub fn statementCounters(statement: *sqlite.sqlite3_stmt) Counters {
    return .{
        .rows_read = readCounter(statement, sqlite.LIBSQL_STMTSTATUS_ROWS_READ),
        .rows_written = readCounter(statement, sqlite.LIBSQL_STMTSTATUS_ROWS_WRITTEN),
        .fullscan_steps = readCounter(statement, sqlite.SQLITE_STMTSTATUS_FULLSCAN_STEP),
        .vm_steps = readCounter(statement, sqlite.SQLITE_STMTSTATUS_VM_STEP),
        .sort_ops = readCounter(statement, sqlite.SQLITE_STMTSTATUS_SORT),
        .autoindex_rows = readCounter(statement, sqlite.SQLITE_STMTSTATUS_AUTOINDEX),
    };
}

fn readCounter(statement: *sqlite.sqlite3_stmt, op: c_int) u32 {
    return @bitCast(sqlite.sqlite3_stmt_status(statement, op, 0));
}

fn takeCounter(statement: *sqlite.sqlite3_stmt, op: c_int) u32 {
    return @bitCast(sqlite.sqlite3_stmt_status(statement, op, 1));
}

pub fn takeCounters(statement: *sqlite.sqlite3_stmt) Counters {
    return .{
        .rows_read = takeCounter(statement, sqlite.LIBSQL_STMTSTATUS_ROWS_READ),
        .rows_written = takeCounter(statement, sqlite.LIBSQL_STMTSTATUS_ROWS_WRITTEN),
        .fullscan_steps = takeCounter(statement, sqlite.SQLITE_STMTSTATUS_FULLSCAN_STEP),
        .vm_steps = takeCounter(statement, sqlite.SQLITE_STMTSTATUS_VM_STEP),
        .sort_ops = takeCounter(statement, sqlite.SQLITE_STMTSTATUS_SORT),
        .autoindex_rows = takeCounter(statement, sqlite.SQLITE_STMTSTATUS_AUTOINDEX),
    };
}

pub fn resetStatement(statement: *sqlite.sqlite3_stmt) StepError!void {
    if (sqlite.sqlite3_reset(statement) != sqlite.SQLITE_OK) return error.StepFailed;
}

pub fn columnCount(statement: *sqlite.sqlite3_stmt) c_int {
    return sqlite.sqlite3_column_count(statement);
}

pub fn applyCreateIndex(path: [:0]const u8, sql: [:0]const u8, control: *StepControl, detail: *SnapshotDetail) ApplyError!void {
    detail.len = 0;
    detail.error_code = 0;
    var handle: ?*sqlite.sqlite3 = null;
    const open_rc = sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_NOFOLLOW, null);
    const conn = handle orelse return error.OpenFailed;
    var closed = false;
    defer if (!closed) {
        _ = sqlite.sqlite3_close(conn);
    };
    if (open_rc != sqlite.SQLITE_OK) {
        detail.capture(conn);
        return error.OpenFailed;
    }

    var target: Db = .{ .handle = conn };
    if (!disableDoubleQuotedStrings(conn)) return error.GuardSetupFailed;
    if (sqlite.sqlite3_set_authorizer(conn, authorizer, &target) != sqlite.SQLITE_OK) return error.GuardSetupFailed;

    {
        const previous = target.enterMode(.user_ddl);
        defer target.mode = previous;

        const statement = (target.prepareSingle(sql) catch |err| {
            if (sqlite.sqlite3_errcode(conn) != sqlite.SQLITE_OK) detail.capture(conn);
            return err;
        }) orelse return error.EmptyStatement;
        defer _ = sqlite.sqlite3_finalize(statement);
        if (!target.seen_create_index or sqlite.sqlite3_stmt_readonly(statement) != 0) return error.StatementNotCreateIndex;

        control.start();
        sqlite.sqlite3_progress_handler(conn, progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(conn, 0, null, null);
        const step_rc = sqlite.sqlite3_step(statement);
        if (step_rc != sqlite.SQLITE_DONE) {
            if (step_rc == sqlite.SQLITE_INTERRUPT) {
                if (control.reason) |reason| return switch (reason) {
                    .timeout => error.Timeout,
                    .signal => error.Interrupted,
                };
            }
            detail.capture(conn);
            return error.ApplyFailed;
        }
    }

    closed = true;
    if (sqlite.sqlite3_close(conn) != sqlite.SQLITE_OK) {
        detail.capture(conn);
        _ = sqlite.sqlite3_close(conn);
        return error.ApplyFailed;
    }
}

pub fn parseMigration(allocator: std.mem.Allocator, sql: [:0]const u8, detail: *SnapshotDetail) (MigrationError || std.mem.Allocator.Error)![]MigrationStatement {
    detail.len = 0;
    detail.error_code = 0;
    detail.statement_index = 0;

    var statements: std.ArrayList(MigrationStatement) = .empty;
    errdefer {
        for (statements.items) |statement| allocator.free(statement.sql);
        statements.deinit(allocator);
    }

    var start: usize = 0;
    while (sql_lexer.statementEnd(sql, start)) |end| {
        try appendMigrationStatement(allocator, &statements, sql[start..end], detail);
        start = end + 1;
    }
    try appendMigrationStatement(allocator, &statements, sql[start..sql.len], detail);

    if (statements.items.len == 0) return error.MigrationEmpty;
    detail.statement_index = 0;
    return statements.toOwnedSlice(allocator);
}

fn appendMigrationStatement(allocator: std.mem.Allocator, statements: *std.ArrayList(MigrationStatement), span: []const u8, detail: *SnapshotDetail) (MigrationError || std.mem.Allocator.Error)!void {
    const start = sql_lexer.skipTrivia(span, 0);
    if (start == span.len) return;
    const text = std.mem.trimEnd(u8, span[start..], " \t\r\n");
    if (text.len == 0) return;
    const kind = classifyMigrationStatement(text) orelse {
        detail.statement_index = statements.items.len + 1;
        return error.MigrationStatementNotAllowed;
    };
    const owned = try allocator.dupeSentinel(u8, text, 0);
    errdefer allocator.free(owned);
    try statements.append(allocator, .{ .kind = kind, .sql = owned });
}

pub fn applyMigration(path: [:0]const u8, statements: []const MigrationStatement, control: *StepControl, detail: *SnapshotDetail) MigrationApplyError!void {
    detail.len = 0;
    detail.error_code = 0;
    detail.statement_index = 0;

    var handle: ?*sqlite.sqlite3 = null;
    const open_rc = sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_NOFOLLOW, null);
    const conn = handle orelse return error.OpenFailed;
    var closed = false;
    defer if (!closed) {
        _ = sqlite.sqlite3_close(conn);
    };
    if (open_rc != sqlite.SQLITE_OK) {
        detail.capture(conn);
        return error.OpenFailed;
    }

    var target: Db = .{ .handle = conn };
    if (!disableDoubleQuotedStrings(conn)) return error.GuardSetupFailed;
    if (sqlite.sqlite3_set_authorizer(conn, authorizer, &target) != sqlite.SQLITE_OK) return error.GuardSetupFailed;

    {
        const previous = target.enterMode(.user_migration);
        defer target.mode = previous;
        sqlite.sqlite3_progress_handler(conn, progress_opcodes, progressHandler, control);
        defer sqlite.sqlite3_progress_handler(conn, 0, null, null);

        for (statements, 0..) |migration_statement, index| {
            detail.statement_index = index + 1;

            var statement: ?*sqlite.sqlite3_stmt = null;
            var tail: ?[*:0]const u8 = null;
            const prepare_rc = sqlite.sqlite3_prepare_v2(conn, migration_statement.sql.ptr, -1, &statement, &tail);
            if (prepare_rc != sqlite.SQLITE_OK) {
                detail.capture(conn);
                return error.MigrationApplyFailed;
            }
            const prepared = statement orelse return error.MigrationApplyFailed;

            const step_rc = blk: {
                defer _ = sqlite.sqlite3_finalize(prepared);
                if (sqlite.sqlite3_stmt_isexplain(prepared) != 0 or sqlite.sqlite3_stmt_readonly(prepared) != 0) return error.MigrationApplyFailed;
                control.start();
                const rc = sqlite.sqlite3_step(prepared);
                if (rc != sqlite.SQLITE_DONE) detail.capture(conn);
                break :blk rc;
            };
            if (step_rc != sqlite.SQLITE_DONE) {
                if (step_rc == sqlite.SQLITE_INTERRUPT) {
                    if (control.reason) |reason| return switch (reason) {
                        .timeout => error.Timeout,
                        .signal => error.Interrupted,
                    };
                }
                return error.MigrationApplyFailed;
            }
        }
    }

    closed = true;
    if (sqlite.sqlite3_close(conn) != sqlite.SQLITE_OK) {
        detail.capture(conn);
        _ = sqlite.sqlite3_close(conn);
        return error.MigrationApplyFailed;
    }
    detail.statement_index = 0;
}

fn startsWithWriteKeyword(sql: []const u8) bool {
    const start = sql_lexer.skipTrivia(sql, 0);
    const first = sql_lexer.keywordAt(sql, start);
    return std.ascii.eqlIgnoreCase(first.text, "insert") or
        std.ascii.eqlIgnoreCase(first.text, "replace") or
        std.ascii.eqlIgnoreCase(first.text, "update") or
        std.ascii.eqlIgnoreCase(first.text, "delete") or
        std.ascii.eqlIgnoreCase(first.text, "with");
}

fn classifyMigrationStatement(sql: []const u8) ?MigrationKind {
    var i = sql_lexer.skipTrivia(sql, 0);
    const first = sql_lexer.keywordAt(sql, i);
    if (std.ascii.eqlIgnoreCase(first.text, "create")) {
        i = sql_lexer.skipTrivia(sql, first.end);
        const second = sql_lexer.keywordAt(sql, i);
        if (std.ascii.eqlIgnoreCase(second.text, "unique")) {
            i = sql_lexer.skipTrivia(sql, second.end);
            const third = sql_lexer.keywordAt(sql, i);
            return if (std.ascii.eqlIgnoreCase(third.text, "index")) .create_index else null;
        }
        if (std.ascii.eqlIgnoreCase(second.text, "index")) return .create_index;
        if (std.ascii.eqlIgnoreCase(second.text, "table")) return if (createTableHasColumnList(sql, second.end)) .create_table else null;
        return null;
    }
    if (std.ascii.eqlIgnoreCase(first.text, "drop")) {
        i = sql_lexer.skipTrivia(sql, first.end);
        const second = sql_lexer.keywordAt(sql, i);
        return if (std.ascii.eqlIgnoreCase(second.text, "index")) .drop_index else null;
    }
    if (std.ascii.eqlIgnoreCase(first.text, "alter")) {
        i = sql_lexer.skipTrivia(sql, first.end);
        const second = sql_lexer.keywordAt(sql, i);
        if (!std.ascii.eqlIgnoreCase(second.text, "table")) return null;
        i = sql_lexer.skipTrivia(sql, skipMigrationTableName(sql, second.end));
        const third = sql_lexer.keywordAt(sql, i);
        if (std.ascii.eqlIgnoreCase(third.text, "add") or
            std.ascii.eqlIgnoreCase(third.text, "rename") or
            std.ascii.eqlIgnoreCase(third.text, "drop")) return .alter_table;
        return null;
    }
    return null;
}

fn skipMigrationTableName(sql: []const u8, start: usize) usize {
    var i = sql_lexer.skipTrivia(sql, start);
    if (i >= sql.len) return i;
    i = skipMigrationName(sql, i);
    const after = sql_lexer.skipTrivia(sql, i);
    if (after < sql.len and sql[after] == '.') {
        i = sql_lexer.skipTrivia(sql, after + 1);
        if (i >= sql.len) return i;
        return skipMigrationName(sql, i);
    }
    return i;
}

fn skipMigrationName(sql: []const u8, start: usize) usize {
    switch (sql[start]) {
        '\'', '"', '`', '[' => return sql_lexer.quotedSpan(sql, start).end,
        else => return sql_lexer.wordAt(sql, start).end,
    }
}

fn createTableHasColumnList(sql: []const u8, start: usize) bool {
    var i = start;
    while (i < sql.len) {
        const c = sql[i];
        switch (c) {
            '\'', '"', '`', '[' => i = sql_lexer.quotedSpan(sql, i).end,
            '-', '/' => i = sql_lexer.commentSpan(sql, i).end,
            '(' => return true,
            ';' => return false,
            else => {
                const word = sql_lexer.wordAt(sql, i);
                if (word.end == i) {
                    i += 1;
                    continue;
                }
                i = word.end;
                if (std.ascii.eqlIgnoreCase(word.text, "as")) return false;
            },
        }
    }
    return false;
}

pub fn mentionsLimitOrOffset(sql: []const u8) bool {
    var i: usize = 0;
    while (i < sql.len) {
        const c = sql[i];
        switch (c) {
            '\'', '"', '`', '[' => i = sql_lexer.quotedSpan(sql, i).end,
            '-', '/' => i = sql_lexer.commentSpan(sql, i).end,
            '?' => i = std.mem.findNonePos(u8, sql, i + 1, "0123456789") orelse sql.len,
            else => {
                if (!sql_lexer.isWordByte(c) and c != ':' and c != '@') {
                    i += 1;
                    continue;
                }
                const start = i;
                i = sql_lexer.wordAt(sql, i + 1).end;
                const word = sql[start..i];
                if (std.ascii.eqlIgnoreCase(word, "limit") or std.ascii.eqlIgnoreCase(word, "offset")) return true;
            },
        }
    }
    return false;
}

fn disableDoubleQuotedStrings(conn: *sqlite.sqlite3) bool {
    return sqlite.sqlite3_db_config(conn, sqlite.SQLITE_DBCONFIG_DQS_DDL, @as(c_int, 0), @as(?*c_int, null)) == sqlite.SQLITE_OK and
        sqlite.sqlite3_db_config(conn, sqlite.SQLITE_DBCONFIG_DQS_DML, @as(c_int, 0), @as(?*c_int, null)) == sqlite.SQLITE_OK;
}

fn isSchemaTable(name: ?[*:0]const u8) bool {
    const text = std.mem.span(name orelse return false);
    return std.mem.eql(u8, text, "sqlite_master") or std.mem.eql(u8, text, "sqlite_temp_master");
}

fn isMainSchema(name: ?[*:0]const u8) bool {
    return std.mem.eql(u8, std.mem.span(name orelse return false), "main");
}

fn isTempSchema(name: ?[*:0]const u8) bool {
    return std.mem.eql(u8, std.mem.span(name orelse return false), "temp");
}

fn isStatTable(name: ?[*:0]const u8) bool {
    const text = std.mem.span(name orelse return false);
    for ([_][]const u8{ "sqlite_stat1", "sqlite_stat2", "sqlite_stat3", "sqlite_stat4" }) |stat| {
        if (std.ascii.eqlIgnoreCase(text, stat)) return true;
    }
    return false;
}

fn authorizer(
    user_data: ?*anyopaque,
    action_code: c_int,
    arg1: ?[*:0]const u8,
    arg2: ?[*:0]const u8,
    arg3: ?[*:0]const u8,
    arg4: ?[*:0]const u8,
) callconv(.c) c_int {
    const self: *Db = @ptrCast(@alignCast(user_data orelse return sqlite.SQLITE_DENY));
    self.record(action_code);
    if (!self.allows(action_code, arg1, arg2, arg3)) return sqlite.SQLITE_DENY;
    if (self.mode == .user_select or self.mode == .user_dml) self.noteClues(action_code, arg1, arg2, arg4);
    return sqlite.SQLITE_OK;
}

fn progressHandler(user_data: ?*anyopaque) callconv(.c) c_int {
    const control: *StepControl = @ptrCast(@alignCast(user_data orelse return 1));
    return if (control.shouldStop()) 1 else 0;
}

pub fn createTestDatabase(path: [:0]const u8, schema: [:0]const u8) !void {
    comptime std.debug.assert(builtin.is_test);
    var handle: ?*sqlite.sqlite3 = null;
    if (sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_CREATE, null) != sqlite.SQLITE_OK) {
        return error.TestFixtureFailed;
    }
    const connection = handle orelse return error.TestFixtureFailed;
    defer _ = sqlite.sqlite3_close(connection);
    if (sqlite.sqlite3_exec(connection, schema, null, null, null) != sqlite.SQLITE_OK) {
        return error.TestFixtureFailed;
    }
}

pub fn openTestWriter(path: [:0]const u8, sql: [:0]const u8) !*sqlite.sqlite3 {
    comptime std.debug.assert(builtin.is_test);
    var handle: ?*sqlite.sqlite3 = null;
    const rc = sqlite.sqlite3_open_v2(path, &handle, sqlite.SQLITE_OPEN_READWRITE | sqlite.SQLITE_OPEN_CREATE, null);
    const connection = handle orelse return error.TestFixtureFailed;
    errdefer _ = sqlite.sqlite3_close(connection);
    if (rc != sqlite.SQLITE_OK) return error.TestFixtureFailed;
    if (sqlite.sqlite3_exec(connection, sql, null, null, null) != sqlite.SQLITE_OK) return error.TestFixtureFailed;
    return connection;
}

pub fn columnText(statement: *sqlite.sqlite3_stmt, column: c_int) []const u8 {
    return std.mem.span(sqlite.sqlite3_column_text(statement, column) orelse return "");
}
