import os
import re
import sys

APPROVED_FILES = [
    "src/contract.rs",
    "src/sqlite.rs",
    "src/skill/mod.rs",
    "src/skill/diff.rs",
    "src/skill/skill.rs",
    "src/d1/mod.rs",
    "src/d1/config.rs",
    "src/d1/migrations.rs",
    "src/sql/mod.rs",
    "src/sql/lexer.rs",
    "src/sql/classify.rs",
    "src/seed.rs",
    "src/engine/mod.rs",
    "src/engine/result.rs",
    "src/engine/db.rs",
    "src/engine/sandbox.rs",
    "src/engine/catalog.rs",
    "src/engine/migration.rs",
    "src/write_runner.rs",
    "src/suggest.rs",
    "src/compare/mod.rs",
    "src/compare/verdict.rs",
    "src/compare/warnings.rs",
    "src/compare/timing.rs",
    "src/compare/pair.rs",
    "src/report/mod.rs",
    "src/report/model.rs",
    "src/report/format.rs",
    "src/report/time.rs",
    "src/report/human.rs",
    "src/report/json.rs",
    "src/cli/usage_text.rs",
    "src/cli/args.rs",
    "src/cli/control.rs",
    "src/cli/sql_input.rs",
    "src/cli/suggest_cmd.rs",
    "src/modes/mod.rs",
    "src/modes/manifest.rs",
    "src/modes/recommend.rs",
    "src/modes/audit.rs",
    "src/modes/rank.rs",
    "src/modes/record.rs",
    "src/modes/batch.rs",
    "src/cli/mod.rs",
    "src/lib.rs",
    "src/main.rs",
]

APPROVED_SET = set(APPROVED_FILES)

PRODUCTION_IMPORTS = {
    "src/contract.rs": [],
    "src/sqlite.rs": [],
    "src/skill/diff.rs": [],
    "src/skill/skill.rs": ["src/skill/diff.rs"],
    "src/skill/mod.rs": ["src/contract.rs", "src/skill/diff.rs", "src/skill/skill.rs"],
    "src/d1/config.rs": [],
    "src/d1/migrations.rs": ["src/sqlite.rs"],
    "src/d1/mod.rs": ["src/d1/config.rs", "src/d1/migrations.rs"],
    "src/sql/lexer.rs": [],
    "src/sql/classify.rs": ["src/sql/lexer.rs"],
    "src/sql/mod.rs": ["src/sql/classify.rs", "src/sql/lexer.rs"],
    "src/seed.rs": ["src/sqlite.rs"],
    "src/engine/result.rs": ["src/sqlite.rs"],
    "src/engine/db.rs": ["src/engine/result.rs", "src/sql/lexer.rs", "src/sqlite.rs"],
    "src/engine/sandbox.rs": ["src/engine/db.rs"],
    "src/engine/catalog.rs": ["src/engine/db.rs", "src/sqlite.rs"],
    "src/engine/migration.rs": ["src/engine/db.rs", "src/sql/lexer.rs", "src/sqlite.rs"],
    "src/engine/mod.rs": [
        "src/engine/catalog.rs",
        "src/engine/db.rs",
        "src/engine/migration.rs",
        "src/engine/result.rs",
        "src/engine/sandbox.rs",
    ],
    "src/write_runner.rs": ["src/engine/db.rs", "src/engine/result.rs", "src/sqlite.rs"],
    "src/suggest.rs": ["src/contract.rs", "src/engine/db.rs", "src/sql/lexer.rs", "src/sqlite.rs"],
    "src/compare/verdict.rs": [
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/result.rs",
        "src/sql/classify.rs",
    ],
    "src/compare/warnings.rs": ["src/contract.rs", "src/engine/result.rs"],
    "src/compare/timing.rs": [
        "src/compare/pair.rs",
        "src/compare/verdict.rs",
        "src/contract.rs",
        "src/engine/db.rs",
    ],
    "src/compare/pair.rs": [
        "src/compare/timing.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/result.rs",
        "src/engine/sandbox.rs",
        "src/sql/classify.rs",
        "src/sql/lexer.rs",
        "src/sqlite.rs",
        "src/write_runner.rs",
    ],
    "src/compare/mod.rs": [
        "src/compare/pair.rs",
        "src/compare/timing.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
    ],
    "src/report/model.rs": [
        "src/compare/pair.rs",
        "src/compare/timing.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
    ],
    "src/report/format.rs": ["src/engine/db.rs", "src/engine/result.rs"],
    "src/report/time.rs": ["src/compare/timing.rs"],
    "src/report/human.rs": [
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/result.rs",
        "src/report/format.rs",
        "src/report/model.rs",
    ],
    "src/report/json.rs": [
        "src/compare/timing.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/result.rs",
        "src/report/format.rs",
        "src/report/model.rs",
    ],
    "src/report/mod.rs": [
        "src/report/format.rs",
        "src/report/human.rs",
        "src/report/json.rs",
        "src/report/model.rs",
        "src/report/time.rs",
    ],
    "src/cli/usage_text.rs": [],
    "src/cli/args.rs": [
        "src/cli/usage_text.rs",
        "src/compare/verdict.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/sql/lexer.rs",
    ],
    "src/cli/control.rs": ["src/compare/pair.rs", "src/contract.rs"],
    "src/cli/sql_input.rs": ["src/cli/args.rs"],
    "src/cli/suggest_cmd.rs": [
        "src/cli/args.rs",
        "src/cli/control.rs",
        "src/cli/sql_input.rs",
        "src/compare/pair.rs",
        "src/compare/timing.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/sandbox.rs",
        "src/report/json.rs",
        "src/report/model.rs",
        "src/seed.rs",
        "src/sqlite.rs",
        "src/suggest.rs",
    ],
    "src/modes/manifest.rs": ["src/cli/args.rs", "src/engine/db.rs", "src/suggest.rs"],
    "src/modes/recommend.rs": ["src/engine/db.rs"],
    "src/modes/audit.rs": [
        "src/cli/args.rs",
        "src/cli/control.rs",
        "src/compare/pair.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/catalog.rs",
        "src/engine/db.rs",
        "src/modes/manifest.rs",
        "src/report/human.rs",
        "src/sql/lexer.rs",
        "src/sqlite.rs",
    ],
    "src/modes/rank.rs": [
        "src/cli/args.rs",
        "src/cli/control.rs",
        "src/compare/pair.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/result.rs",
        "src/modes/manifest.rs",
        "src/report/human.rs",
        "src/sqlite.rs",
    ],
    "src/modes/record.rs": [
        "src/cli/args.rs",
        "src/contract.rs",
        "src/sql/classify.rs",
        "src/sql/lexer.rs",
    ],
    "src/modes/batch.rs": [
        "src/cli/args.rs",
        "src/cli/control.rs",
        "src/compare/pair.rs",
        "src/compare/verdict.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/engine/db.rs",
        "src/engine/migration.rs",
        "src/engine/sandbox.rs",
        "src/modes/manifest.rs",
        "src/modes/recommend.rs",
        "src/report/human.rs",
        "src/seed.rs",
        "src/sql/classify.rs",
        "src/sql/lexer.rs",
        "src/sqlite.rs",
        "src/suggest.rs",
        "src/write_runner.rs",
    ],
    "src/modes/mod.rs": [
        "src/modes/audit.rs",
        "src/modes/batch.rs",
        "src/modes/manifest.rs",
        "src/modes/rank.rs",
        "src/modes/recommend.rs",
        "src/modes/record.rs",
    ],
    "src/cli/mod.rs": [
        "src/cli/args.rs",
        "src/cli/control.rs",
        "src/cli/sql_input.rs",
        "src/cli/suggest_cmd.rs",
        "src/cli/usage_text.rs",
        "src/compare/pair.rs",
        "src/compare/timing.rs",
        "src/compare/warnings.rs",
        "src/contract.rs",
        "src/d1/mod.rs",
        "src/engine/db.rs",
        "src/engine/migration.rs",
        "src/engine/result.rs",
        "src/engine/sandbox.rs",
        "src/modes/audit.rs",
        "src/modes/batch.rs",
        "src/modes/manifest.rs",
        "src/modes/rank.rs",
        "src/modes/record.rs",
        "src/report/human.rs",
        "src/report/json.rs",
        "src/report/model.rs",
        "src/seed.rs",
        "src/skill/mod.rs",
        "src/sqlite.rs",
    ],
    "src/lib.rs": [
        "src/cli/mod.rs",
        "src/compare/mod.rs",
        "src/contract.rs",
        "src/d1/mod.rs",
        "src/engine/mod.rs",
        "src/modes/mod.rs",
        "src/report/mod.rs",
        "src/seed.rs",
        "src/skill/mod.rs",
        "src/sql/mod.rs",
        "src/sqlite.rs",
        "src/suggest.rs",
        "src/write_runner.rs",
    ],
    "src/main.rs": ["src/lib.rs"],
}

LAYERS = [
    ("src/contract.rs", "contract"),
    ("src/sqlite.rs", "sqlite"),
    ("src/skill/", "skill"),
    ("src/d1/", "d1"),
    ("src/sql/", "sql"),
    ("src/seed.rs", "engine"),
    ("src/engine/", "engine"),
    ("src/write_runner.rs", "engine"),
    ("src/suggest.rs", "engine"),
    ("src/compare/", "compare"),
    ("src/report/", "report"),
    ("src/cli/usage_text.rs", "cli_base"),
    ("src/cli/args.rs", "cli_base"),
    ("src/cli/control.rs", "cli_base"),
    ("src/cli/sql_input.rs", "cli_base"),
    ("src/cli/suggest_cmd.rs", "modes"),
    ("src/modes/", "modes"),
    ("src/cli/mod.rs", "cli"),
    ("src/lib.rs", "main"),
    ("src/main.rs", "main"),
]

LAYER_RANK = {
    "contract": 0,
    "sqlite": 1,
    "skill": 1,
    "d1": 2,
    "sql": 2,
    "engine": 3,
    "compare": 4,
    "report": 5,
    "cli_base": 6,
    "modes": 7,
    "cli": 8,
    "main": 9,
}

ALLOWED_SIBLING_CYCLES = {
    ("src/compare/pair.rs", "src/compare/timing.rs"),
    ("src/compare/timing.rs", "src/compare/pair.rs"),
}

LINE_LIMITS = {
    "src/cli/args.rs": 1455,
    "src/cli/mod.rs": 1762,
    "src/compare/pair.rs": 2093,
    "src/engine/db.rs": 2128,
    "src/modes/batch.rs": 1581,
    "src/report/human.rs": 802,
    "src/report/json.rs": 802,
    "src/seed.rs": 1425,
    "src/skill/skill.rs": 807,
}

MAX_LINES = 800

WRITE_ALLOWED = [
    "src/main.rs",
    "src/cli/mod.rs",
    "src/cli/args.rs",
    "src/cli/control.rs",
    "src/cli/sql_input.rs",
    "src/cli/suggest_cmd.rs",
    "src/compare/pair.rs",
    "src/compare/timing.rs",
    "src/compare/warnings.rs",
    "src/modes/audit.rs",
    "src/modes/batch.rs",
    "src/modes/rank.rs",
    "src/modes/record.rs",
    "src/report/format.rs",
    "src/report/human.rs",
    "src/report/json.rs",
    "src/report/time.rs",
    "src/skill/mod.rs",
    "src/skill/skill.rs",
]

CONTRACT_FILE = "src/contract.rs"

CONTRACT_VALUES = [
    "SCHEMA_VERSION",
    "WARNING_CODES",
    "WARNING_MESSAGES",
    "DATA_TOO_SMALL_FULL_SCAN",
    "LOCAL_MEASUREMENT_NOTE",
    "WRITE_ROLLBACK_NOTE",
    "WRITE_COUNT_INCOMPLETE_NOTE",
    "MIN_READ_GAIN_PERCENT",
    "MIN_READ_REGRESSION_PERCENT",
    "BELOW_MIN_READ_GAIN_REASON",
    "BELOW_MIN_READ_REGRESSION_REASON",
]

CONTRACT_TYPES = [
    "ExitCode",
    "CommandName",
    "Verdict",
]

CONTRACT_CODES = [
    "no_analyze_stats",
    "data_too_small",
    "allow_small_table_unknown",
    "allow_small_table_unused",
    "bind_dependent_partial_index",
    "unapplied_migrations",
    "suggest_query_skipped",
    "suggestions_truncated",
    "suggestion_rejected",
    "suggest_failed",
    "no_suggestions",
    "record_log_permissions",
    "record_manifest_binds",
    "batch_write_failed",
    "batch_write_timeout",
    "no_index_needed",
    "sqlite_toobig",
]

MOD_DECL = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-z0-9_]+)\s*;")
CRATE_REF = re.compile(r"\bcrate::([a-z0-9_]+(?:::[a-z0-9_]+)*)")
SUPER_REF = re.compile(r"\bsuper::([a-z0-9_]+(?:::[a-z0-9_]+)*)")
LIB_REF = re.compile(r"\bqenome::([a-z0-9_]+)")
WRITE_CALL = re.compile(
    r"\b(?:println|eprintln|print|eprint)!|\b(?:stdout|stderr)\.[A-Za-z_][A-Za-z0-9_]*\(|io::(?:stdout|stderr)\(\)"
)
CONST_DECL = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+([A-Z_][A-Z0-9_]*)\s*:")
TYPE_DECL = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:enum|struct)\s+([A-Za-z_][A-Za-z0-9_]*)\b")
CONTRACT_CODE_TEXT = re.compile(r'"(' + "|".join(CONTRACT_CODES) + r')"')


class Source:
    def __init__(self, path, lines):
        self.path = path
        self.lines = lines
        self.prod_limit = find_prod_limit(lines)
        self.imports = []


def find_prod_limit(lines):
    for index, line in enumerate(lines):
        if line.strip() == "#[cfg(test)]":
            return index
    return len(lines)


def read_source(root, rel_path):
    try:
        with open(os.path.join(root, rel_path), encoding="utf-8") as handle:
            return Source(rel_path, handle.read().split("\n")), None
    except (OSError, UnicodeDecodeError) as error:
        return None, str(error)


def resolve_mod(importer, name):
    directory = os.path.dirname(importer)
    if importer == "src/lib.rs":
        candidates = [f"src/{name}.rs", f"src/{name}/mod.rs"]
    elif os.path.basename(importer) == "mod.rs":
        candidates = [f"{directory}/{name}.rs", f"{directory}/{name}/mod.rs"]
    else:
        stem = os.path.splitext(os.path.basename(importer))[0]
        candidates = [f"{directory}/{stem}/{name}.rs", f"{directory}/{stem}/{name}/mod.rs"]
    for candidate in candidates:
        if candidate in APPROVED_SET:
            return candidate
    return None


def resolve_crate(parts):
    if len(parts) >= 2:
        candidate = f"src/{parts[0]}/{parts[1]}.rs"
        if candidate in APPROVED_SET:
            return candidate
    candidate_mod = f"src/{parts[0]}/mod.rs"
    if candidate_mod in APPROVED_SET:
        return candidate_mod
    candidate_file = f"src/{parts[0]}.rs"
    if candidate_file in APPROVED_SET:
        return candidate_file
    return None


def resolve_super(importer, parts):
    directory = os.path.dirname(importer)
    if not parts:
        return None
    for candidate in (f"{directory}/{parts[0]}.rs", f"{directory}/{parts[0]}/mod.rs"):
        if candidate in APPROVED_SET:
            return candidate
    return None


def parse(source):
    seen = set()
    for index in range(source.prod_limit):
        number = index + 1
        line = source.lines[index]
        mod_match = MOD_DECL.match(line)
        if mod_match:
            target = resolve_mod(source.path, mod_match.group(1))
            if target is not None and target != source.path and (number, target) not in seen:
                seen.add((number, target))
                source.imports.append((number, target))
        for crate_match in CRATE_REF.finditer(line):
            target = resolve_crate(crate_match.group(1).split("::"))
            if target is not None and target != source.path and (number, target) not in seen:
                seen.add((number, target))
                source.imports.append((number, target))
        for super_match in SUPER_REF.finditer(line):
            target = resolve_super(source.path, super_match.group(1).split("::"))
            if target is not None and target != source.path and (number, target) not in seen:
                seen.add((number, target))
                source.imports.append((number, target))
        if source.path == "src/main.rs" and LIB_REF.search(line):
            if (number, "src/lib.rs") not in seen:
                seen.add((number, "src/lib.rs"))
                source.imports.append((number, "src/lib.rs"))


def check_files(root, sources, violations):
    for rel_path in APPROVED_FILES:
        if rel_path not in sources:
            violations.append((rel_path, 0, "missing-file", "the approved file is missing"))
    src_root = os.path.join(root, "src")
    if not os.path.isdir(src_root):
        return
    for dirpath, dirnames, filenames in os.walk(src_root):
        dirnames.sort()
        for name in sorted(filenames):
            if not name.endswith(".rs"):
                continue
            rel_path = os.path.relpath(os.path.join(dirpath, name), root).replace(os.sep, "/")
            if rel_path not in APPROVED_SET:
                violations.append(
                    (
                        rel_path,
                        0,
                        "unknown-file",
                        "a file under src/ that the rules do not know",
                    )
                )


def layer_of(rel_path):
    for prefix, layer in LAYERS:
        if rel_path == prefix or rel_path.startswith(prefix):
            return layer
    return None


def check_layers(sources, violations):
    for rel_path, source in sorted(sources.items()):
        layer = layer_of(rel_path)
        if layer is None:
            violations.append((rel_path, 0, "unknown-layer", "the rules do not place this file in a layer"))
            continue
        for number, target_path in source.imports:
            target = layer_of(target_path)
            if target is None:
                continue
            if LAYER_RANK[target] > LAYER_RANK[layer]:
                violations.append(
                    (
                        rel_path,
                        number,
                        "layer-order",
                        f"the {layer} layer may not import the {target} layer: {target_path}",
                    )
                )


def check_imports(sources, violations):
    for rel_path, source in sorted(sources.items()):
        table = PRODUCTION_IMPORTS.get(rel_path)
        if table is None:
            continue
        for number, target_path in source.imports:
            if target_path not in table:
                violations.append(
                    (
                        rel_path,
                        number,
                        "unapproved-import",
                        f"{rel_path} may not import {target_path}",
                    )
                )


def count_lines(lines):
    if lines and lines[-1] == "":
        return len(lines) - 1
    return len(lines)


def check_sizes(sources, violations):
    for rel_path, source in sorted(sources.items()):
        limit = LINE_LIMITS.get(rel_path, MAX_LINES)
        lines = count_lines(source.lines)
        if lines > limit:
            violations.append(
                (
                    rel_path,
                    0,
                    "file-size",
                    f"{lines} lines is more than the limit of {limit}; split the file instead",
                )
            )


def check_writes(sources, violations):
    allowed = set(WRITE_ALLOWED)
    for rel_path, source in sorted(sources.items()):
        if rel_path in allowed:
            continue
        for index in range(source.prod_limit):
            line = source.lines[index]
            if WRITE_CALL.search(line):
                violations.append(
                    (
                        rel_path,
                        index + 1,
                        "stdout-write",
                        "only cli/, modes/, report/, skill/, and compare/ write output: " + line.strip()[:72],
                    )
                )


def check_contract(sources, violations):
    contract = sources.get(CONTRACT_FILE)
    if contract is not None:
        defined_consts = set()
        defined_types = set()
        for index in range(contract.prod_limit):
            line = contract.lines[index]
            const_match = CONST_DECL.match(line)
            if const_match is not None:
                defined_consts.add(const_match.group(1))
            type_match = TYPE_DECL.match(line)
            if type_match is not None:
                defined_types.add(type_match.group(1))
        for name in CONTRACT_VALUES:
            if name not in defined_consts:
                violations.append((contract.path, 0, "missing-contract", f"the contract does not define {name}"))
        for name in CONTRACT_TYPES:
            if name not in defined_types:
                violations.append((contract.path, 0, "missing-contract", f"the contract does not define {name}"))
    for rel_path, source in sorted(sources.items()):
        if rel_path == CONTRACT_FILE:
            continue
        for index in range(source.prod_limit):
            number = index + 1
            line = source.lines[index]
            const_match = CONST_DECL.match(line)
            if const_match is not None and const_match.group(1) in CONTRACT_VALUES:
                violations.append(
                    (
                        rel_path,
                        number,
                        "contract-value",
                        f"{const_match.group(1)} is defined in the contract, not here",
                    )
                )
            type_match = TYPE_DECL.match(line)
            if type_match is not None and type_match.group(1) in CONTRACT_TYPES:
                violations.append(
                    (
                        rel_path,
                        number,
                        "contract-value",
                        f"{type_match.group(1)} is defined in the contract, not here",
                    )
                )
            found = CONTRACT_CODE_TEXT.search(line)
            if found is not None:
                violations.append(
                    (
                        rel_path,
                        number,
                        "contract-code",
                        f"{found.group(1)} is defined in the contract, not here",
                    )
                )


def check_cycles(sources, violations):
    graph = {}
    for rel_path in APPROVED_FILES:
        source = sources.get(rel_path)
        if source is None:
            continue
        edges = []
        for _number, target in source.imports:
            if (rel_path, target) in ALLOWED_SIBLING_CYCLES:
                continue
            if target in APPROVED_SET and target not in edges:
                edges.append(target)
        graph[rel_path] = edges

    state = {}
    stack = []

    def walk(node):
        state[node] = 1
        stack.append(node)
        for neighbour in graph.get(node, []):
            if state.get(neighbour, 0) == 1:
                cycle = stack[stack.index(neighbour) :] + [neighbour]
                violations.append((neighbour, 0, "cycle", "the production dependency cycle: " + " -> ".join(cycle)))
                return True
            if state.get(neighbour, 0) == 0 and walk(neighbour):
                return True
        stack.pop()
        state[node] = 2
        return False

    for node in APPROVED_FILES:
        if state.get(node, 0) == 0 and walk(node):
            return


def run(root):
    violations = []
    sources = {}
    for rel_path in APPROVED_FILES:
        if not os.path.isfile(os.path.join(root, rel_path)):
            continue
        source, error = read_source(root, rel_path)
        if error is not None:
            violations.append((rel_path, 0, "unreadable-file", f"could not read the file: {error}"))
            continue
        sources[rel_path] = source
    check_files(root, sources, violations)
    for source in sources.values():
        parse(source)
    check_imports(sources, violations)
    check_layers(sources, violations)
    check_sizes(sources, violations)
    check_writes(sources, violations)
    check_contract(sources, violations)
    check_cycles(sources, violations)
    return violations


def main(argv):
    root = None
    rest = argv[1:]
    while rest:
        if rest[0] == "--root" and len(rest) > 1:
            root = rest[1]
            rest = rest[2:]
        else:
            sys.stderr.write("usage: python3 scripts/check_architecture.py [--root DIR]\n")
            return 2
    if root is None:
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    root = os.path.abspath(root)
    if not os.path.isdir(root):
        sys.stderr.write(f"architecture: not a directory: {root}\n")
        return 2
    violations = run(root)
    for rel_path, number, rule, reason in violations:
        print(f"{rel_path}:{number}: {rule}: {reason}")
    if violations:
        print(f"architecture: {len(violations)} violation(s), root={root}")
        return 1
    print(f"architecture: ok ({len(APPROVED_FILES)} files checked, root={root})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
