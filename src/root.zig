pub const contract = @import("contract/values.zig");
pub const sql = @import("sql/lexer.zig");
pub const sqlite = @import("sqlite.zig");
pub const db = @import("db.zig");
pub const result = @import("result.zig");
pub const cli = @import("cli.zig");

test {
    _ = @import("contract/values.zig");
    _ = @import("sql/lexer.zig");
    _ = @import("sql/lint.zig");
    _ = @import("sqlite.zig");
    _ = @import("db.zig");
    _ = @import("db_select_tests.zig");
    _ = @import("db_plan_tests.zig");
    _ = @import("db_snapshot_tests.zig");
    _ = @import("db_migration_tests.zig");
    _ = @import("db_clue_tests.zig");
    _ = @import("db_counter_tests.zig");
    _ = @import("db_write_tests.zig");
    _ = @import("result.zig");
    _ = @import("cli.zig");
}
