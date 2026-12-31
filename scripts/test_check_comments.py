import atexit
import contextlib
import importlib.util
import io
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
CHECKER = os.path.join(HERE, "check_comments.py")

FAILURES: list[str] = []

CANONICAL_FILES = {
    ".gitattributes": "*.c linguist-vendored\n",
    ".gitignore": "\\#escaped\n/target/\npath#name\n",
    ".github/workflows/quality.yml": (
        "name: sample\n"
        'description: "a quoted value"\n'
        "literal: 'another value'\n"
        "script: |\n"
        '  echo "inside"\n'
        "  echo 'multi\n"
        "  still inside the string\n"
        "  done'\n"
    ),
    "Cargo.toml": '[package]\nname = "sample"\nversion = "0.0.0"\n',
    "Cargo.lock": "# generated\nversion = 4\n",
    "rust-toolchain.toml": '[toolchain]\nchannel = "1.100.0"\n',
    "README.md": "# excluded\n",
    "README.ja.md": "# excluded\n",
    "scripts/tool.py": (
        "import os\n"
        "\n"
        'TEXT = "# not a comment"\n'
        'BLOCK = """line\n'
        "# not a comment\n"
        '"""\n'
        'JOINED = os.path.join("a#b", "c")\n'
    ),
    "src/main.rs": (
        "fn main() {\n"
        "    let quote = '\\'';\n"
        "    let slash = '/';\n"
        '    let url = "a // b";\n'
        "    let _ = (quote, slash, url);\n"
        "}\n"
    ),
    "testdata/README.md": "# excluded\n",
    "testdata/query.sql": ("SELECT '--', \"--\", '/*', '*/';\nSELECT 1 AS [--], 2 AS `--`;\n"),
    "vendor/sqlite3/PROVENANCE.txt": "# not checked\n",
    "vendor/sqlite3/sqlite3.c": "/* vendored */\n",
    "vendor/sqlite3/sqlite3.h": "/* vendored */\n",
}

MAIN_RS_LINES = CANONICAL_FILES["src/main.rs"].count("\n")


def load_checker():
    spec = importlib.util.spec_from_file_location("check_comments", CHECKER)
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load " + CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CHECKER_MODULE = load_checker()


def write_file(root, rel_path, text):
    path = os.path.join(root, rel_path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(text)


def read_file(root, rel_path):
    with open(os.path.join(root, rel_path), encoding="utf-8") as handle:
        return handle.read()


def git(root, *args):
    return subprocess.run(["git", "-C", root] + list(args), capture_output=True, text=True)


def init_repo(root):
    done = git(root, "init", "-q")
    if done.returncode != 0:
        raise RuntimeError("git init failed: " + done.stderr)


def write_canonical_tree(root):
    for rel_path, text in CANONICAL_FILES.items():
        write_file(root, rel_path, text)


def add_all(root):
    done = git(root, "add", "-A")
    if done.returncode != 0:
        raise RuntimeError("git add failed: " + done.stderr)


SEED: str | None = None


def seed_tree():
    global SEED
    if SEED is None:
        root = tempfile.mkdtemp(prefix="qenome-comments-seed-")
        init_repo(root)
        write_canonical_tree(root)
        add_all(root)
        atexit.register(shutil.rmtree, root, ignore_errors=True)
        SEED = root
    return SEED


def run_checker(root, cwd=None, with_root=True, script=None):
    args = [sys.executable, script or CHECKER]
    if with_root:
        args += ["--root", root]
    done = subprocess.run(args, capture_output=True, text=True, cwd=cwd)
    return done.returncode, done.stdout + done.stderr


def run_in_process(root):
    out = io.StringIO()
    err = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = CHECKER_MODULE.main(["check_comments.py", "--root", root])
    return code, out.getvalue() + err.getvalue()


def case(mutate=None, post_add=None):
    holder = tempfile.mkdtemp(prefix="qenome-comments-")
    root = os.path.join(holder, "tree")
    try:
        shutil.copytree(seed_tree(), root)
        if mutate is not None:
            mutate(root)
        if post_add is not None:
            post_add(root)
        return run_in_process(root)
    finally:
        shutil.rmtree(holder, ignore_errors=True)


def append(rel_path, text):
    def mutate(root):
        write_file(root, rel_path, read_file(root, rel_path) + text)

    return mutate


def prepend(rel_path, text):
    def mutate(root):
        write_file(root, rel_path, text + read_file(root, rel_path))

    return mutate


def create(rel_path, text):
    def mutate(root):
        write_file(root, rel_path, text)
        add_all(root)

    return mutate


def expect(name, condition, detail):
    if condition:
        print("ok: " + name)
        return
    FAILURES.append(name)
    print("FAIL: " + name + ": " + str(detail))


def expect_clean(name, code, output):
    expect(name, code == 0, "exit " + str(code) + ", output: " + output.strip())


def expect_rejected(name, code, output, mention=None, label=None):
    expect(name, code == 1, "exit " + str(code) + ", output: " + output.strip())
    expect(name + " reports a comment", "comment" in output, output.strip())
    if mention is not None:
        expect(name + " names the place", mention in output, output.strip())
    if label is not None:
        expect(name + " names the kind", label in output, output.strip())


def main():
    code, output = case()
    expect_clean("the canonical tree passes", code, output)
    expect("the canonical tree reports its root", "root=" in output, output.strip())
    expect("the canonical tree counts the checked files", "8 files checked" in output, output.strip())
    expect("the canonical tree counts the excluded files", "7 excluded" in output, output.strip())

    code, output = case(append("scripts/tool.py", "# note\n"))
    expect_rejected("a Python comment fails", code, output, "scripts/tool.py:", "a Python comment")

    code, output = case(append("scripts/tool.py", 'def helper():\n    """doc"""\n    return 1\n'))
    expect_rejected("a Python function docstring fails", code, output, "scripts/tool.py:", "a Python docstring")

    code, output = case(append("scripts/tool.py", 'class Box:\n    """doc"""\n\n    value = 1\n'))
    expect_rejected("a Python class docstring fails", code, output, "scripts/tool.py:", "a Python docstring")

    code, output = case(create("scripts/module.py", '"""module doc"""\n\nVALUE = 1\n'))
    expect_rejected("a Python module docstring fails", code, output, "scripts/module.py:", "a Python docstring")

    code, output = case(
        append("scripts/tool.py", "def helper():\n    value = 1\n    'not a docstring'\n    return value\n")
    )
    expect_clean("a bare string that is not a docstring passes", code, output)

    code, output = case(append("scripts/tool.py", "OTHER = '# not a comment'\n"))
    expect_clean("a Python string with # passes", code, output)

    code, output = case(append("scripts/tool.py", 'ANOTHER = """line\n# not a comment\n"""\n'))
    expect_clean("a Python triple-quoted value passes", code, output)

    code, output = case(append("testdata/query.sql", "SELECT 1; -- note\n"))
    expect_rejected("a SQL line comment fails", code, output, "testdata/query.sql:", "a SQL line comment")

    code, output = case(append("testdata/query.sql", "/* note */\n"))
    expect_rejected("a SQL block comment fails", code, output, "testdata/query.sql:", "a SQL block comment")

    code, output = case(append("testdata/query.sql", "SELECT '--', '/*';\n"))
    expect_clean("a SQL string with markers passes", code, output)

    code, output = case(append("testdata/query.sql", 'SELECT 1 AS "--";\n'))
    expect_clean("a SQL quoted identifier passes", code, output)

    code, output = case(append(".github/workflows/quality.yml", "# note\n"))
    expect_rejected(
        "a YAML # fails",
        code,
        output,
        ".github/workflows/quality.yml:",
        "a YAML # character at column 1",
    )

    code, output = case(append(".github/workflows/quality.yml", "key: value # note\n"))
    expect_rejected(
        "a trailing YAML # fails",
        code,
        output,
        ".github/workflows/quality.yml:",
        "a YAML # character at column 12",
    )

    code, output = case(append(".github/workflows/quality.yml", "key: plain value\n"))
    expect_clean("a YAML value without # passes", code, output)

    code, output = case(append(".gitignore", "# note\n"))
    expect_rejected("a .gitignore comment fails", code, output, ".gitignore:", "a comment line")

    code, output = case(append(".gitignore", "\\# note\n"))
    expect_clean("an escaped .gitignore marker passes", code, output)

    code, output = case(append(".gitattributes", "# note\n"))
    expect_rejected("a .gitattributes comment fails", code, output, ".gitattributes:", "a comment line")

    code, output = case(create("scripts/tool.sh", "set -euo pipefail\nprintf ok\n"))
    expect_clean("a shell script without a comment line passes", code, output)

    code, output = case(create("scripts/tool.sh", "set -euo pipefail\n# note\n"))
    expect_rejected("a shell comment line fails", code, output, "scripts/tool.sh:", "a comment line")

    code, output = case(create("docs/demo.tape", "Output demo.gif\nSet FontSize 18\n"))
    expect_clean("a tape file without a comment line passes", code, output)

    code, output = case(create("docs/demo.tape", "Output demo.gif\n# note\n"))
    expect_rejected("a tape comment line fails", code, output, "docs/demo.tape:2:", "a comment line")

    code, output = case(append("Cargo.toml", "# note\n"))
    expect_rejected("a Cargo.toml # fails", code, output, "Cargo.toml:", "a TOML # character at column 1")

    code, output = case(append("rust-toolchain.toml", "# note\n"))
    expect_rejected(
        "a rust-toolchain.toml # fails",
        code,
        output,
        "rust-toolchain.toml:",
        "a TOML # character at column 1",
    )

    code, output = case(create("uv.lock", "# note\nversion = 1\n"))
    expect_clean("an excluded uv.lock passes", code, output)

    code, output = case(create(".python-version", "# note\n3.12\n"))
    expect_clean("an excluded .python-version passes", code, output)

    code, output = case(create("examples/d1-jsonc/wrangler.jsonc", '{\n  "name": "sample"\n}\n'))
    expect_clean("a JSONC file without a marker passes", code, output)

    code, output = case(create("examples/d1-jsonc/wrangler.jsonc", '{\n  // note\n  "name": "sample"\n}\n'))
    expect_rejected(
        "a JSONC // fails",
        code,
        output,
        "examples/d1-jsonc/wrangler.jsonc:2:",
        "a JSONC // at column 3",
    )

    code, output = case(create("examples/d1-jsonc/wrangler.jsonc", '{\n  /* note */\n  "name": "sample"\n}\n'))
    expect_rejected(
        "a JSONC /* fails",
        code,
        output,
        "examples/d1-jsonc/wrangler.jsonc:2:",
        "a JSONC /* at column 3",
    )

    code, output = case(create("docs/demo-suggest.gif", "GIF89a\n"))
    expect_clean("an excluded GIF passes", code, output)

    code, output = case(append("README.md", "# note\n"))
    expect_clean("an excluded document passes", code, output)

    code, output = case(append("vendor/sqlite3/sqlite3.c", "// note\n"))
    expect_clean("an excluded vendored file passes", code, output)

    code, output = case(post_add=lambda root: write_file(root, "scratch.rs", "// note\n"))
    expect_clean("an untracked file is not checked", code, output)

    code, output = case(create("data.json", '{\n  "url": "https://example.com/*"\n}\n'))
    expect_clean("a JSON string with // and /* passes", code, output)

    code, output = case(create("data.json", '{\n  // note\n  "name": "sample"\n}\n'))
    expect_rejected("a JSON line comment fails", code, output, "data.json:2:", "a JSON line comment")

    code, output = case(create("data.json", '{ "name": "sample" /* note */ }\n'))
    expect_rejected("a JSON block comment fails", code, output, "data.json:1:", "a JSON block comment")

    code, output = case(create("bin/tool.js", '#!/usr/bin/env node\nconst url = "https://example.com/*";\n'))
    expect_clean("a JavaScript shebang and a string pass", code, output)

    code, output = case(create("bin/tool.js", "#!/usr/bin/env node\n// note\n"))
    expect_rejected("a JavaScript line comment fails", code, output, "bin/tool.js:2:", "a JavaScript line comment")

    code, output = case(create("lib/d1.mjs", "export const value = 1; // note\n"))
    expect_rejected("an ES module line comment fails", code, output, "lib/d1.mjs:1:", "a JavaScript line comment")

    code, output = case(
        create(
            "src/extra.rs",
            (
                "fn pick<'a>(value: &'a str) -> &'static str {\n"
                '    let url = "https://example.com/*";\n'
                '    let raw = r#"/* not a comment */ // also text"#;\n'
                '    let bytes = br##"/* still text */"##;\n'
                "    let slash = '/';\n"
                "    let escaped = '\\'';\n"
                "    let _ = (value, url, raw, bytes, slash, escaped);\n"
                '    "ok"\n'
                "}\n"
            ),
        )
    )
    expect_clean("a Rust file with lifetimes, chars, and raw strings passes", code, output)

    code, output = case(append("src/main.rs", "// note\n"))
    expect_rejected(
        "a Rust line comment fails",
        code,
        output,
        "src/main.rs:" + str(MAIN_RS_LINES + 1),
        "a Rust line comment",
    )

    code, output = case(prepend("src/main.rs", "/// doc\n"))
    expect_rejected("a Rust doc comment fails", code, output, "src/main.rs:1:", "a Rust line comment")

    code, output = case(prepend("src/main.rs", "//! inner doc\n"))
    expect_rejected("a Rust inner doc comment fails", code, output, "src/main.rs:1:", "a Rust line comment")

    code, output = case(create("src/nested.rs", "fn main() { /* outer /* inner */ still outer */ }\n"))
    expect_rejected("a nested Rust block comment fails", code, output, "src/nested.rs:1:", "a Rust block comment")

    code, output = case(create("src/life.rs", "fn f<'a>(_x: &'a str) {}\n// trailing after lifetime\n"))
    expect_rejected(
        "a Rust comment after a lifetime is not swallowed",
        code,
        output,
        "src/life.rs:2:",
        "a Rust line comment",
    )

    code, output = case(create("src/chars.rs", "fn main() { let _ = ('\\'', '\\\\', '\\x27', '\\u{2F}'); }\n"))
    expect_clean("Rust escaped char literals pass", code, output)

    code, output = case(create("src/after_char.rs", "fn main() { let _ = '\\''; /* note */ }\n"))
    expect_rejected(
        "a Rust comment after an escaped quote char literal fails",
        code,
        output,
        "src/after_char.rs:1:",
        "a Rust block comment",
    )

    code, output = case(create("data.txt", "{}\n"))
    expect_rejected("an unclassified file fails", code, output, "unclassified-file", "data.txt")

    code, output = case(create("legacy.zig", "const x = 1;\n"))
    expect_rejected("a zig file is now unclassified", code, output, "unclassified-file", "legacy.zig")

    code, output = case(append("src/main.rs", "// one\n// two\n"))
    expect("two comments in one file fail", code == 1, "exit " + str(code))
    expect(
        "both comments are reported",
        "src/main.rs:" + str(MAIN_RS_LINES + 1) + ":" in output
        and "src/main.rs:" + str(MAIN_RS_LINES + 2) + ":" in output,
        output.strip(),
    )

    def copy_checker(root):
        os.makedirs(os.path.join(root, "scripts"), exist_ok=True)
        shutil.copyfile(CHECKER, os.path.join(root, "scripts", "check_comments.py"))

    for name, cwd in (
        ("the root resolves from the script location", None),
        ("the check does not depend on the working directory", os.path.abspath(os.sep)),
    ):
        root = tempfile.mkdtemp(prefix="qenome-comments-")
        try:
            init_repo(root)
            write_canonical_tree(root)
            add_all(root)
            copy_checker(root)
            add_all(root)
            script = os.path.join(root, "scripts", "check_comments.py")
            code, output = run_checker(root, cwd=cwd, with_root=False, script=script)
            expect_clean(name, code, output)
            expect(name + " reports the copied root", f"root={root}" in output, output.strip())
        finally:
            shutil.rmtree(root, ignore_errors=True)

    root = tempfile.mkdtemp(prefix="qenome-comments-")
    try:
        write_file(root, "src/main.rs", "// note\n")
        code, output = run_checker(root)
        expect("a tree without git is a usage error", code == 2, "exit " + str(code) + ", " + output)
        expect("a tree without git explains the failure", "tracked files" in output, output.strip())
    finally:
        shutil.rmtree(root, ignore_errors=True)

    done = subprocess.run([sys.executable, CHECKER, "--root"], capture_output=True, text=True)
    expect("a missing --root value is a usage error", done.returncode == 2, done.returncode)

    done = subprocess.run(
        [sys.executable, CHECKER, "--root", os.path.join(tempfile.gettempdir(), "qenome-no-such-tree")],
        capture_output=True,
        text=True,
    )
    expect("a missing root is a usage error", done.returncode == 2, done.returncode)

    if FAILURES:
        print(f"{len(FAILURES)} case(s) failed: " + ", ".join(FAILURES))
        return 1
    print("all cases passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
