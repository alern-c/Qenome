import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
CHECKER = os.path.join(HERE, "check_architecture.py")
CONTRACT_FILE = "src/contract.rs"

FAILURES: list[str] = []


def configured(pattern):
    with open(CHECKER, encoding="utf-8") as handle:
        body = handle.read()
    found = re.search(pattern, body, re.MULTILINE)
    if found is None:
        raise SystemExit("the checker does not define " + pattern)
    return int(found.group(1))


def line_count(body):
    return body.count("\n")


CANONICAL_FILES = {
    "src/contract.rs": (
        "pub const SCHEMA_VERSION: u8 = 3;\n"
        "pub enum ExitCode { Ok = 0 }\n"
        "pub enum CommandName { Compare }\n"
        "pub enum Verdict { Improved }\n"
        'pub const WARNING_CODES: [&str; 1] = ["no_analyze_stats"];\n'
        'pub const WARNING_MESSAGES: [&str; 1] = ["a message"];\n'
        'pub const DATA_TOO_SMALL_FULL_SCAN: &str = "a";\n'
        'pub const LOCAL_MEASUREMENT_NOTE: &str = "b";\n'
        'pub const WRITE_ROLLBACK_NOTE: &str = "c";\n'
        'pub const WRITE_COUNT_INCOMPLETE_NOTE: &str = "d";\n'
        "pub const MIN_READ_GAIN_PERCENT: u32 = 1;\n"
        "pub const MIN_READ_REGRESSION_PERCENT: u32 = 1;\n"
        'pub const BELOW_MIN_READ_GAIN_REASON: &str = "e";\n'
        'pub const BELOW_MIN_READ_REGRESSION_REASON: &str = "f";\n'
    ),
    "src/sqlite.rs": 'pub fn libversion() -> &\'static str { "3" }\n',
    "src/skill/diff.rs": "pub fn diff() {}\n",
    "src/skill/skill.rs": "use crate::skill::diff;\n",
    "src/skill/mod.rs": "pub mod diff;\npub mod skill;\nuse crate::contract::ExitCode;\n",
    "src/d1/config.rs": "pub fn parse() {}\n",
    "src/d1/migrations.rs": "use crate::sqlite::libversion;\n",
    "src/d1/mod.rs": "pub mod config;\npub mod migrations;\n",
    "src/sql/lexer.rs": "pub struct Lexer;\n",
    "src/sql/classify.rs": "use crate::sql::lexer::Lexer;\n",
    "src/sql/mod.rs": "pub mod classify;\npub mod lexer;\n",
    "src/seed.rs": "use crate::sqlite::libversion;\n",
    "src/engine/result.rs": "use crate::sqlite::libversion;\n",
    "src/engine/db.rs": "use crate::engine::result;\nuse crate::sql::lexer;\nuse crate::sqlite;\n",
    "src/engine/sandbox.rs": "use crate::engine::db;\n",
    "src/engine/catalog.rs": "use crate::engine::db;\nuse crate::sqlite;\n",
    "src/engine/migration.rs": "use crate::engine::db;\nuse crate::sql::lexer;\nuse crate::sqlite;\n",
    "src/engine/mod.rs": "pub mod catalog;\npub mod db;\npub mod migration;\npub mod result;\npub mod sandbox;\n",
    "src/write_runner.rs": "use crate::engine::db;\nuse crate::engine::result;\nuse crate::sqlite;\n",
    "src/suggest.rs": "use crate::contract;\nuse crate::engine::db;\nuse crate::sql::lexer;\nuse crate::sqlite;\n",
    "src/compare/verdict.rs": (
        "use crate::contract;\nuse crate::engine::db;\nuse crate::engine::result;\nuse crate::sql::classify;\n"
    ),
    "src/compare/warnings.rs": "use crate::contract;\nuse crate::engine::result;\n",
    "src/compare/timing.rs": (
        "use crate::compare::pair;\nuse crate::compare::verdict;\nuse crate::contract;\nuse crate::engine::db;\n"
    ),
    "src/compare/pair.rs": (
        "use crate::compare::timing;\n"
        "use crate::compare::verdict;\n"
        "use crate::compare::warnings;\n"
        "use crate::contract;\n"
    ),
    "src/compare/mod.rs": "pub mod pair;\npub mod timing;\npub mod verdict;\npub mod warnings;\n",
    "src/report/model.rs": "use crate::compare::verdict;\nuse crate::contract;\nuse crate::engine::db;\n",
    "src/report/format.rs": "use crate::engine::db;\nuse crate::engine::result;\n",
    "src/report/time.rs": "use crate::compare::timing;\n",
    "src/report/human.rs": "use crate::compare::verdict;\nuse crate::report::format;\nuse crate::report::model;\n",
    "src/report/json.rs": "use crate::compare::verdict;\nuse crate::report::format;\nuse crate::report::model;\n",
    "src/report/mod.rs": "pub mod format;\npub mod human;\npub mod json;\npub mod model;\npub mod time;\n",
    "src/cli/usage_text.rs": 'pub const HELP: &str = "";\n',
    "src/cli/args.rs": "use crate::cli::usage_text;\nuse crate::contract;\n",
    "src/cli/control.rs": "use crate::compare::pair;\nuse crate::contract;\n",
    "src/cli/sql_input.rs": "use crate::cli::args;\n",
    "src/cli/suggest_cmd.rs": "use crate::cli::args;\nuse crate::cli::control;\nuse crate::suggest;\n",
    "src/modes/manifest.rs": "use crate::cli::args;\nuse crate::engine::db;\n",
    "src/modes/recommend.rs": "use crate::engine::db;\n",
    "src/modes/audit.rs": "use crate::cli::args;\nuse crate::modes::manifest;\n",
    "src/modes/rank.rs": "use crate::cli::args;\nuse crate::modes::manifest;\n",
    "src/modes/record.rs": "use crate::cli::args;\nuse crate::contract;\n",
    "src/modes/batch.rs": "use crate::cli::args;\nuse crate::modes::manifest;\nuse crate::modes::recommend;\n",
    "src/modes/mod.rs": (
        "pub mod audit;\npub mod batch;\npub mod manifest;\npub mod rank;\npub mod recommend;\npub mod record;\n"
    ),
    "src/cli/mod.rs": (
        "pub mod args;\n"
        "pub mod control;\n"
        "pub mod sql_input;\n"
        "pub mod suggest_cmd;\n"
        "pub mod usage_text;\n"
        "use crate::modes::batch;\n"
    ),
    "src/lib.rs": (
        "pub mod cli;\n"
        "pub mod compare;\n"
        "pub mod contract;\n"
        "pub mod d1;\n"
        "pub mod engine;\n"
        "pub mod modes;\n"
        "pub mod report;\n"
        "pub mod seed;\n"
        "pub mod skill;\n"
        "pub mod sql;\n"
        "pub mod sqlite;\n"
        "pub mod suggest;\n"
        "pub mod write_runner;\n"
    ),
    "src/main.rs": "fn main() { let _ = qenome::cli::args::HELP; }\n",
}


def write_file(root, rel_path, text):
    path = os.path.join(root, rel_path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(text)


def write_canonical_tree(root):
    for rel_path, text in CANONICAL_FILES.items():
        write_file(root, rel_path, text)


def run_checker(root, cwd=None, with_root=True, script=None):
    args = [sys.executable, script or CHECKER]
    if with_root:
        args += ["--root", root]
    done = subprocess.run(args, capture_output=True, text=True, cwd=cwd)
    return done.returncode, done.stdout + done.stderr


def case(mutate, cwd=None, with_root=True):
    root = tempfile.mkdtemp(prefix="qenome-arch-")
    try:
        write_canonical_tree(root)
        if mutate is not None:
            mutate(root)
        return run_checker(root, cwd=cwd, with_root=with_root)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def expect(name, condition, detail):
    if condition:
        print("ok: " + name)
        return
    FAILURES.append(name)
    print("FAIL: " + name + ": " + str(detail))


def expect_clean(name, code, output):
    expect(name, code == 0, "exit " + str(code) + ", output: " + output.strip())


def expect_rejected(name, code, output, rule, mention=None):
    expect(name, code == 1, "exit " + str(code) + ", output: " + output.strip())
    expect(name + " names the rule", rule in output, output.strip())
    if mention is not None:
        expect(name + " names the place", mention in output, output.strip())


def main():
    code, output = case(None)
    expect_clean("the smallest approved tree passes", code, output)
    expect("the whole tree is checked", "(46 files checked" in output, output.strip())

    code, output = case(lambda root: os.remove(os.path.join(root, "src/compare/pair.rs")))
    expect_rejected("a missing module fails", code, output, "missing-file", "src/compare/pair.rs")

    for rel_path in ("src/sqlite.rs", "src/engine/db.rs", "src/lib.rs", "src/main.rs"):
        code, output = case(lambda root, rel_path=rel_path: os.remove(os.path.join(root, rel_path)))
        expect_rejected("a missing " + rel_path + " fails", code, output, "missing-file", rel_path)

    code, output = case(lambda root: write_file(root, "src/cli/extra.rs", "pub fn x() {}\n"))
    expect_rejected("an unknown file under src/cli fails", code, output, "unknown-file", "extra.rs")

    code, output = case(lambda root: write_file(root, "src/extra.rs", "pub fn x() {}\n"))
    expect_rejected("an unknown file under src fails", code, output, "unknown-file", "src/extra.rs")

    code, output = case(lambda root: write_file(root, "src/d1/extra.rs", "pub fn x() {}\n"))
    expect_rejected("an unknown file under src/d1 fails", code, output, "unknown-file", "src/d1/extra.rs")

    code, output = case(lambda root: write_file(root, "src/cli/args.rs", "use crate::sqlite::libversion;\n"))
    expect_rejected("an unapproved import fails", code, output, "unapproved-import", "src/sqlite.rs")

    code, output = case(lambda root: write_file(root, "src/sqlite.rs", "use crate::cli::args;\n"))
    expect_rejected("the bottom layer may not import the cli", code, output, "layer-order", "src/cli/args.rs")

    code, output = case(lambda root: write_file(root, "src/sql/lexer.rs", "use crate::engine::db;\n"))
    expect_rejected("the sql layer may not import the engine", code, output, "layer-order", "src/engine/db.rs")

    code, output = case(
        lambda root: write_file(root, CONTRACT_FILE, CANONICAL_FILES[CONTRACT_FILE] + "use crate::cli::args;\n")
    )
    expect_rejected("the contract layer may not import the cli", code, output, "layer-order", "src/cli/args.rs")

    code, output = case(lambda root: write_file(root, "src/d1/config.rs", "use crate::engine::db;\n"))
    expect_rejected("the d1 layer may not import the engine", code, output, "layer-order", "src/engine/db.rs")

    code, output = case(lambda root: write_file(root, "src/report/model.rs", "use crate::cli::args;\n"))
    expect_rejected("the report layer may not import cli_base", code, output, "layer-order", "src/cli/args.rs")

    code, output = case(lambda root: write_file(root, "src/main.rs", "use crate::engine::db;\n"))
    expect_rejected("the binary may not import internal modules", code, output, "unapproved-import", "src/engine/db.rs")

    code, output = case(
        lambda root: (
            write_file(root, "src/engine/result.rs", "use crate::engine::db;\n"),
            write_file(root, "src/engine/db.rs", "use crate::engine::result;\n"),
        )
    )
    expect_rejected("a production cycle fails", code, output, "cycle", "src/engine/result.rs")

    max_lines = configured(r"^MAX_LINES = (\d+)$")
    code, output = case(
        lambda root: write_file(
            root,
            "src/compare/warnings.rs",
            CANONICAL_FILES["src/compare/warnings.rs"] + "const X: u8 = 0;\n" * (max_lines + 1),
        )
    )
    expect_rejected("a file over the cap fails", code, output, "file-size", "src/compare/warnings.rs")

    db_limit = configured(r'"src/engine/db.rs": (\d+)')
    at_limit = db_limit - line_count(CANONICAL_FILES["src/engine/db.rs"])
    code, output = case(
        lambda root: write_file(
            root,
            "src/engine/db.rs",
            CANONICAL_FILES["src/engine/db.rs"] + "const X: u8 = 0;\n" * at_limit,
        )
    )
    expect_clean("a ratcheted file at its limit passes", code, output)

    code, output = case(
        lambda root: write_file(
            root,
            "src/engine/db.rs",
            CANONICAL_FILES["src/engine/db.rs"] + "const X: u8 = 0;\n" * (at_limit + 1),
        )
    )
    expect_rejected("a ratcheted file that grows fails", code, output, "file-size", "src/engine/db.rs")

    code, output = case(
        lambda root: write_file(
            root,
            "src/d1/config.rs",
            'pub fn loud() { println!("hi"); }\n',
        )
    )
    expect_rejected("a forbidden stdout write fails", code, output, "stdout-write", "src/d1/config.rs")

    code, output = case(
        lambda root: write_file(
            root,
            "src/d1/config.rs",
            'pub fn quiet() {}\n#[cfg(test)]\nmod tests {\n    fn t() { println!("ok"); }\n}\n',
        )
    )
    expect_clean("a test-only print passes", code, output)

    code, output = case(
        lambda root: write_file(
            root,
            "src/d1/config.rs",
            "pub const SCHEMA_VERSION: u8 = 3;\n",
        )
    )
    expect_rejected("a duplicate contract value fails", code, output, "contract-value", "SCHEMA_VERSION")

    code, output = case(
        lambda root: write_file(
            root,
            "src/d1/config.rs",
            'pub const CODE: &str = "no_analyze_stats";\n',
        )
    )
    expect_rejected("a duplicate contract code fails", code, output, "contract-code", "no_analyze_stats")

    code, output = case(
        lambda root: write_file(
            root,
            "src/d1/config.rs",
            'pub fn ok() {}\n#[cfg(test)]\nmod tests {\n    const C: &str = "no_analyze_stats";\n}\n',
        )
    )
    expect_clean("a test-only contract code literal passes", code, output)

    code, output = case(
        lambda root: write_file(
            root,
            CONTRACT_FILE,
            CANONICAL_FILES[CONTRACT_FILE].replace("pub const SCHEMA_VERSION: u8 = 3;\n", ""),
        )
    )
    expect_rejected("a missing contract value fails", code, output, "missing-contract", "SCHEMA_VERSION")

    done = subprocess.run([sys.executable, CHECKER, "--root"], capture_output=True, text=True)
    expect("a missing --root value is a usage error", done.returncode == 2, done.returncode)

    if FAILURES:
        print(f"{len(FAILURES)} case(s) failed: " + ", ".join(FAILURES))
        return 1
    print("all cases passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
