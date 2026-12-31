import contextlib
import glob
import io
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import threading

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import publish_npm
import require_npm_release
import stage_npm
import verify_published_npm

ROOT = stage_npm.repo_root()
FAILURES: list[str] = []


def expect(name, condition, detail):
    if condition:
        print("ok: " + name)
        return
    FAILURES.append(name)
    print("FAIL: " + name + ": " + str(detail))


def snapshot(root):
    base = os.path.join(root, "npm")
    found = {}
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames.sort()
        for name in sorted(filenames):
            path = os.path.join(dirpath, name)
            with open(path, "rb") as handle:
                found[path] = handle.read()
    cargo = os.path.join(root, "Cargo.toml")
    with open(cargo, "rb") as handle:
        found[cargo] = handle.read()
    return found


def test_version():
    version = stage_npm.read_version(os.path.join(ROOT, "Cargo.toml"))
    expect("Cargo.toml version is semver", stage_npm.SEMVER.match(version) is not None, version)
    expect(
        "Cargo.toml version is not the placeholder",
        version != stage_npm.PLACEHOLDER_VERSION,
        version,
    )
    return version


def test_filenames():
    expect(
        "scoped tarball names drop the scope",
        stage_npm.tarball_filename("@qenome-cli/linux-x64", "1.2.3") == "qenome-cli-linux-x64-1.2.3.tgz",
        stage_npm.tarball_filename("@qenome-cli/linux-x64", "1.2.3"),
    )
    expect(
        "launcher tarball name uses the package name",
        stage_npm.tarball_filename("qenome", "1.2.3") == "qenome-1.2.3.tgz",
        stage_npm.tarball_filename("qenome", "1.2.3"),
    )


def test_sources():
    try:
        stage_npm.validate_sources(ROOT)
    except ValueError as error:
        expect("source packages match the platform table", False, error)
        return
    expect("source packages match the platform table", True, "")


def test_render(version):
    path = stage_npm.source_manifest_path(ROOT, stage_npm.MAIN_DIR)
    before = stage_npm.load_json(path)
    rendered = stage_npm.render_manifest(before, version)
    after = stage_npm.load_json(path)
    expect("render keeps the source placeholder", after == before, after.get("version"))
    expect("render writes the Cargo.toml version", rendered["version"] == version, rendered["version"])
    expect("render drops private", "private" not in rendered, rendered.get("private"))
    expect(
        "render keeps the keywords",
        rendered.get("keywords") == before.get("keywords") and bool(before.get("keywords")),
        rendered.get("keywords"),
    )
    optional = rendered["optionalDependencies"]
    expect(
        "render sets every optional dependency to the Cargo.toml version",
        set(optional) == {platform["npm"] for platform in stage_npm.PLATFORMS} and set(optional.values()) == {version},
        optional,
    )
    broken = dict(before)
    broken["version"] = version
    try:
        stage_npm.render_manifest(broken, version)
    except ValueError as error:
        expect("render rejects a source version that is already real", "0.0.0" in str(error), error)
    else:
        expect("render rejects a source version that is already real", False, "render succeeded")


def test_stage(version):
    work = tempfile.mkdtemp(prefix="qenome-stage-")
    dest = os.path.join(work, "dist")
    binaries = {}
    try:
        before = snapshot(ROOT)
        for platform in stage_npm.PLATFORMS:
            path = os.path.join(work, "fake", platform["dir"])
            os.makedirs(path)
            binary = os.path.join(path, "qenome")
            with open(binary, "wb") as handle:
                handle.write(b"fake-" + platform["dir"].encode("ascii"))
            binaries[platform["dir"]] = binary
        staged_version = stage_npm.stage_distribution(ROOT, dest, binaries)
        expect("stage reports the Cargo.toml version", staged_version == version, staged_version)
        expect("stage does not rewrite the source tree", snapshot(ROOT) == before, "source changed")
        launcher = stage_npm.load_json(os.path.join(dest, "qenome", "package.json"))
        expect("staged launcher version", launcher["version"] == version, launcher["version"])
        expect("staged launcher is publishable", "private" not in launcher, launcher.get("private"))
        source_launcher = stage_npm.load_json(stage_npm.source_manifest_path(ROOT, stage_npm.MAIN_DIR))
        expect(
            "staged launcher keeps the keywords",
            launcher.get("keywords") == source_launcher.get("keywords"),
            launcher.get("keywords"),
        )
        mode = os.stat(os.path.join(dest, "qenome", "bin", "qenome.js")).st_mode
        expect("staged launcher is executable", mode & stat.S_IXUSR != 0, oct(mode))
        module = os.path.join(dest, "qenome", "lib", "d1.mjs")
        expect(
            "staged launcher ships the d1 module",
            os.path.isfile(module) and os.path.getsize(module) > 0,
            module,
        )
        source_skill = os.path.join(ROOT, "skills", "qenome", "SKILL.md")
        staged_skill = os.path.join(dest, "qenome", "skills", "qenome", "SKILL.md")
        expect(
            "staged launcher ships the bundled skill",
            os.path.isfile(staged_skill) and open(staged_skill, "rb").read() == open(source_skill, "rb").read(),
            staged_skill,
        )
        for platform in stage_npm.PLATFORMS:
            manifest = stage_npm.load_json(os.path.join(dest, platform["dir"], "package.json"))
            binary = os.path.join(dest, platform["dir"], "bin", "qenome")
            with open(binary, "rb") as handle:
                body = handle.read()
            expect(
                "staged " + platform["dir"] + " version",
                manifest["version"] == version and "private" not in manifest,
                manifest.get("version"),
            )
            source_platform = stage_npm.load_json(stage_npm.source_manifest_path(ROOT, platform["dir"]))
            expect(
                "staged " + platform["dir"] + " keywords",
                manifest.get("keywords") == source_platform.get("keywords") and bool(source_platform.get("keywords")),
                manifest.get("keywords"),
            )
            expect(
                "staged " + platform["dir"] + " binary",
                body == b"fake-" + platform["dir"].encode("ascii"),
                body,
            )
            expect(
                "staged " + platform["dir"] + " license",
                "Apache License" in open(os.path.join(dest, platform["dir"], "LICENSE"), encoding="utf-8").read(),
                platform["dir"],
            )
        readme = open(os.path.join(dest, "qenome", "README.md"), encoding="utf-8").read()
        expect("staged readme names npx", "npx qenome --version" in readme, readme)
    except ValueError as error:
        expect("stage with fake binaries", False, error)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_binaries_dir(version):
    work = tempfile.mkdtemp(prefix="qenome-prebuilt-")
    prebuilt = os.path.join(work, "prebuilt")
    dest = os.path.join(work, "dist")
    try:
        for platform in stage_npm.PLATFORMS:
            folder = os.path.join(prebuilt, platform["dir"])
            os.makedirs(folder)
            magic = b"\x7fELF" if platform["kind"] == "elf" else b"\xcf\xfa\xed\xfe"
            with open(os.path.join(folder, "qenome"), "wb") as handle:
                handle.write(magic + b"-prebuilt-" + platform["dir"].encode("ascii"))
        code = stage_npm.main(["stage_npm.py", "--root", ROOT, "--dest", dest, "--binaries-dir", prebuilt])
        expect("stage_npm --binaries-dir succeeds with valid binaries", code == 0, code)
        manifest = stage_npm.load_json(os.path.join(dest, "qenome", "package.json"))
        expect("stage_npm --binaries-dir writes release version", manifest["version"] == version, manifest)

        bad_path = os.path.join(prebuilt, "linux-x64", "qenome")
        with open(bad_path, "wb") as handle:
            handle.write(b"not-elf")
        try:
            stage_npm.load_prebuilt_binaries(prebuilt)
        except ValueError as error:
            expect("load_prebuilt_binaries rejects wrong binary format", "elf" in str(error), error)
        else:
            expect("load_prebuilt_binaries rejects wrong binary format", False, "accepted wrong header")
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_build_binary():
    work = tempfile.mkdtemp(prefix="qenome-build-")
    pattern = os.path.join(tempfile.gettempdir(), "qenome-npm-*")
    before = set(glob.glob(pattern))
    calls = []

    def writing_run(args, **kwargs):
        calls.append(args)
        prefix = args[args.index("--target-dir") + 1]
        target = args[args.index("--target") + 1]
        out_dir = os.path.join(prefix, target, "release")
        os.makedirs(out_dir)
        with open(os.path.join(out_dir, "qenome"), "wb") as handle:
            handle.write(b"built-binary")
        return subprocess.CompletedProcess(args, 0, stdout="build output\n")

    def failing_run(args, **kwargs):
        calls.append(args)
        return subprocess.CompletedProcess(args, 2, stdout="compile error\n")

    def silent_run(args, **kwargs):
        calls.append(args)
        return subprocess.CompletedProcess(args, 0, stdout="ok\n")

    original = stage_npm.subprocess.run
    try:
        stage_npm.subprocess.run = writing_run
        dest = os.path.join(work, "built", "bin", "qenome")
        log = stage_npm.build_binary(ROOT, "aarch64-apple-darwin", dest)
        expect("build_binary copies the built binary", open(dest, "rb").read() == b"built-binary", dest)
        expect("build_binary returns the build log", log == "build output\n", log)
        expect(
            "build_binary makes the binary executable",
            stat.S_IMODE(os.stat(dest).st_mode) == 0o755,
            oct(stat.S_IMODE(os.stat(dest).st_mode)),
        )
        expect(
            "build_binary passes the release target",
            any("--release" in args and "aarch64-apple-darwin" in args for args in calls),
            calls,
        )
        blocker = os.path.join(work, "blocker")
        with open(blocker, "w", encoding="utf-8") as handle:
            handle.write("x")
        try:
            stage_npm.build_binary(ROOT, "x86_64-unknown-linux-gnu", os.path.join(blocker, "bin", "qenome"))
        except stage_npm.BuildError as error:
            expect("an install failure keeps the log", error.log == "build output\n", error.log)
            expect("an install failure names its target", "x86_64-unknown-linux-gnu" in str(error), error)
        else:
            expect("an install failure keeps the log", False, "build succeeded")
        stage_npm.subprocess.run = failing_run
        try:
            stage_npm.build_binary(ROOT, "x86_64-apple-darwin", os.path.join(work, "failed", "bin", "qenome"))
        except stage_npm.BuildError as error:
            expect("a failed build names its target", "x86_64-apple-darwin" in str(error), error)
            expect("a failed build keeps the log", error.log == "compile error\n", error.log)
        else:
            expect("a failed build names its target", False, "build succeeded")
        stage_npm.subprocess.run = silent_run
        try:
            stage_npm.build_binary(ROOT, "aarch64-unknown-linux-gnu", os.path.join(work, "silent", "bin", "qenome"))
        except stage_npm.BuildError as error:
            expect("a build without a binary is refused", "did not write a binary" in str(error), error)
            expect("a build without a binary keeps the log", error.log == "ok\n", error.log)
        else:
            expect("a build without a binary is refused", False, "build succeeded")
        expect("build_binary does not leave a temp prefix", set(glob.glob(pattern)) == before, glob.glob(pattern))
    finally:
        stage_npm.subprocess.run = original
        shutil.rmtree(work, ignore_errors=True)


def test_parallel_builds():
    work = tempfile.mkdtemp(prefix="qenome-parallel-")
    targets = [(platform, os.path.join(work, platform["dir"], "bin", "qenome")) for platform in stage_npm.PLATFORMS]
    barrier = threading.Barrier(len(targets), timeout=30)
    seen = []
    lock = threading.Lock()

    def builder(root, rust_target, dest):
        with lock:
            seen.append(rust_target)
        barrier.wait()
        return "log for " + rust_target + "\n"

    def failing_builder(root, rust_target, dest):
        with lock:
            seen.append(rust_target)
        if rust_target == "x86_64-apple-darwin":
            raise stage_npm.BuildError("cargo build failed for " + rust_target, "boom\n")
        return "log for " + rust_target + "\n"

    try:
        captured = io.StringIO()
        with contextlib.redirect_stdout(captured):
            stage_npm.build_binaries(ROOT, targets, builder)
        expect(
            "every target is built",
            sorted(seen) == sorted(platform["rust"] for platform in stage_npm.PLATFORMS),
            seen,
        )
        output = captured.getvalue()
        for platform in stage_npm.PLATFORMS:
            block = (
                "stage_npm: cargo build --release --target " + platform["rust"] + "\nlog for " + platform["rust"] + "\n"
            )
            expect("the log for " + platform["rust"] + " is one block", block in output, output)
        seen.clear()
        captured = io.StringIO()
        with contextlib.redirect_stdout(captured):
            try:
                stage_npm.build_binaries(ROOT, targets, failing_builder)
            except stage_npm.BuildError as error:
                expect("a parallel failure names its target", "x86_64-apple-darwin" in str(error), error)
            else:
                expect("a parallel failure names its target", False, "builds succeeded")
        expect(
            "a parallel failure still builds every target",
            sorted(seen) == sorted(platform["rust"] for platform in stage_npm.PLATFORMS),
            seen,
        )
        output = captured.getvalue()
        expect("a failed target prints its log", "boom\n" in output, output)
        expect("a failed log is printed once", output.count("boom\n") == 1, output)
        headers = [
            "stage_npm: cargo build --release --target " + platform["rust"] + "\n" for platform in stage_npm.PLATFORMS
        ]
        expect("every target prints a block on failure", all(header in output for header in headers), output)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_empty_binary():
    work = tempfile.mkdtemp(prefix="qenome-empty-")
    binaries = {}
    try:
        for platform in stage_npm.PLATFORMS:
            directory = os.path.join(work, "fake", platform["dir"])
            os.makedirs(directory)
            binary = os.path.join(directory, "qenome")
            with open(binary, "wb") as handle:
                handle.write(b"")
            binaries[platform["dir"]] = binary
        try:
            stage_npm.stage_distribution(ROOT, os.path.join(work, "dist"), binaries)
        except ValueError as error:
            expect("an empty binary is refused", "empty binary" in str(error), error)
            return
        expect("an empty binary is refused", False, "stage succeeded")
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_launcher_permissions():
    if shutil.which("node") is None:
        print("skip: the launcher test needs node")
        return
    done = subprocess.run(
        ["node", "-p", "process.platform + '-' + process.arch"],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
    )
    target = done.stdout.strip()
    known = [platform["dir"] for platform in stage_npm.PLATFORMS]
    if done.returncode != 0 or target not in known:
        print("skip: the launcher test needs a supported node target")
        return
    with open(stage_npm.launcher_path(ROOT), "rb") as handle:
        launcher = handle.read()
    work = tempfile.mkdtemp(prefix="qenome-launcher-")
    try:
        app = os.path.join(work, "app")
        os.makedirs(os.path.join(app, "bin"))
        package = os.path.join(app, "node_modules", "@qenome-cli", target)
        os.makedirs(os.path.join(package, "bin"))
        with open(os.path.join(package, "package.json"), "w", encoding="utf-8") as handle:
            handle.write('{"name": "@qenome-cli/' + target + '", "version": "0.0.0"}\n')
        script = os.path.join(app, "bin", "qenome.js")
        with open(script, "wb") as handle:
            handle.write(launcher)
        binary = os.path.join(package, "bin", "qenome")
        with open(binary, "wb") as handle:
            handle.write(b"#!/bin/sh\necho launcher-ok\n")
        os.chmod(binary, 0o500)
        done = subprocess.run(["node", script], capture_output=True, text=True, stdin=subprocess.DEVNULL)
        output = done.stdout.replace("\r\n", "\n")
        expect(
            "an executable binary starts without chmod",
            done.returncode == 0 and output == "launcher-ok\n",
            (done.returncode, done.stdout, done.stderr),
        )
        mode = stat.S_IMODE(os.stat(binary).st_mode)
        expect("an executable binary keeps its mode", mode == 0o500, oct(mode))
        os.chmod(binary, 0o644)
        done = subprocess.run(["node", script], capture_output=True, text=True, stdin=subprocess.DEVNULL)
        output = done.stdout.replace("\r\n", "\n")
        expect(
            "a binary without the execute bits still starts",
            done.returncode == 0 and output == "launcher-ok\n",
            (done.returncode, done.stdout, done.stderr),
        )
        mode = stat.S_IMODE(os.stat(binary).st_mode)
        expect("a binary without the execute bits is made executable", mode == 0o755, oct(mode))
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_publish_order():
    directories = publish_npm.publish_directories()
    expect(
        "platforms are published before the launcher",
        directories == [platform["dir"] for platform in stage_npm.PLATFORMS] + [stage_npm.MAIN_DIR],
        directories,
    )
    names = verify_published_npm.package_names()
    expect(
        "the post-publish check lists platforms before the launcher",
        names == [platform["npm"] for platform in stage_npm.PLATFORMS] + ["qenome"],
        names,
    )
    expect(
        "darwin packages are published before the launcher",
        directories.index("darwin-arm64") < directories.index(stage_npm.MAIN_DIR)
        and directories.index("darwin-x64") < directories.index(stage_npm.MAIN_DIR),
        directories,
    )


def test_release_guard():
    sha = "a" * 40
    other = "b" * 40
    expect(
        "a non-main ref is refused",
        require_npm_release.local_problem("refs/tags/v0.3.7", sha, "0.3.7") is not None,
        "accepted a tag ref",
    )
    expect(
        "a missing commit is refused",
        require_npm_release.local_problem("refs/heads/main", "", "0.3.7") is not None,
        "accepted an empty sha",
    )
    expect(
        "the placeholder version is refused",
        require_npm_release.local_problem("refs/heads/main", sha, "0.0.0") is not None,
        "accepted 0.0.0",
    )
    expect(
        "main at a release version passes the local guard",
        require_npm_release.local_problem("refs/heads/main", sha, "0.3.7") is None,
        require_npm_release.local_problem("refs/heads/main", sha, "0.3.7"),
    )
    expect(
        "a tag on another commit is refused",
        require_npm_release.remote_problem(sha, "0.3.7", other, "v0.3.7") is not None,
        "accepted a different commit",
    )
    expect(
        "a missing GitHub release is refused",
        require_npm_release.remote_problem(sha, "0.3.7", sha, "") is not None,
        "accepted a missing release",
    )
    expect(
        "the released tag on this commit passes",
        require_npm_release.remote_problem(sha, "0.3.7", sha.upper(), "v0.3.7") is None,
        require_npm_release.remote_problem(sha, "0.3.7", sha.upper(), "v0.3.7"),
    )
    expect(
        "a workflow_run at this commit passes the trigger guard",
        require_npm_release.trigger_problem("workflow_run", sha.upper(), sha) is None,
        require_npm_release.trigger_problem("workflow_run", sha.upper(), sha),
    )
    expect(
        "a workflow_run at another commit is refused",
        require_npm_release.trigger_problem("workflow_run", other, sha) is not None,
        "accepted a different triggering commit",
    )
    expect(
        "a workflow_run without a commit is refused",
        require_npm_release.trigger_problem("workflow_run", "", sha) is not None,
        "accepted a missing triggering commit",
    )
    expect(
        "a manual run does not need a triggering commit",
        require_npm_release.trigger_problem("workflow_dispatch", "", sha) is None,
        require_npm_release.trigger_problem("workflow_dispatch", "", sha),
    )
    script = os.path.join(HERE, "require_npm_release.py")
    env = dict(os.environ)
    env.pop("GITHUB_REF", None)
    env.pop("GITHUB_SHA", None)
    env.pop("GITHUB_REPOSITORY", None)
    env.pop("GITHUB_EVENT_NAME", None)
    env.pop("WORKFLOW_RUN_HEAD_SHA", None)
    done = subprocess.run(
        [sys.executable, script],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
        env=env,
    )
    expect("the release guard refuses outside Actions", done.returncode == 1, done.stderr)
    expect("the refusal names the ref", "refs/heads/main" in done.stderr, done.stderr)
    env = dict(os.environ)
    env["GITHUB_REF"] = "refs/heads/main"
    env["GITHUB_SHA"] = sha
    env["GITHUB_EVENT_NAME"] = "workflow_run"
    env["WORKFLOW_RUN_HEAD_SHA"] = other
    env.pop("GITHUB_REPOSITORY", None)
    done = subprocess.run(
        [sys.executable, script],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
        env=env,
    )
    expect("the guard refuses a triggering run at another commit", done.returncode == 1, done.stderr)
    expect("the refusal names the triggering run", "triggering run" in done.stderr, done.stderr)
    env["WORKFLOW_RUN_HEAD_SHA"] = sha.upper()
    done = subprocess.run(
        [sys.executable, script],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
        env=env,
    )
    expect(
        "a triggering run at this commit passes the trigger guard",
        "GITHUB_REPOSITORY is missing" in done.stderr,
        done.stderr,
    )


def test_parse_pack_json():
    array = '[\n  {\n    "name": "@qenome-cli/linux-x64",\n    "filename": "qenome-cli-linux-x64-0.3.8.tgz"\n  }\n]\n'
    keyed = (
        "{\n"
        '  "@qenome-cli/linux-x64": {\n'
        '    "name": "@qenome-cli/linux-x64",\n'
        '    "filename": "qenome-cli-linux-x64-0.3.8.tgz",\n'
        '    "files": [\n'
        '      {"path": "LICENSE", "size": 11358, "mode": 420}\n'
        "    ],\n"
        '    "bundled": []\n'
        "  }\n"
        "}\n"
    )
    for label, text in (("npm 11 array", array), ("npm 12 object", keyed)):
        try:
            packed = stage_npm.parse_pack_json(text)
        except ValueError as error:
            expect("the " + label + " pack output is read", False, error)
            continue
        expect(
            "the " + label + " pack output is read",
            len(packed) == 1
            and packed[0]["name"] == "@qenome-cli/linux-x64"
            and packed[0]["filename"] == "qenome-cli-linux-x64-0.3.8.tgz",
            packed,
        )
    try:
        packed = stage_npm.parse_pack_json(keyed + "npm notice [done]\n")
    except ValueError as error:
        expect("text after the pack JSON is ignored", False, error)
    else:
        expect("text after the pack JSON is ignored", packed[0]["filename"].endswith(".tgz"), packed)
    try:
        stage_npm.parse_pack_json("no json here\n")
    except ValueError as error:
        expect("pack output without JSON is refused", "did not return" in str(error), error)
    else:
        expect("pack output without JSON is refused", False, "accepted text without JSON")


def test_published_verify():
    calls = {"n": 0}
    names = verify_published_npm.package_names()

    def view(name, version):
        calls["n"] += 1
        if calls["n"] <= len(names):
            return ""
        return version

    missing = verify_published_npm.wait_for_packages("0.3.7", view, 3, lambda: None)
    expect("a package that appears on the next look is accepted", missing == [], missing)
    absent = verify_published_npm.wait_for_packages("0.3.7", lambda name, version: "", 2, lambda: None)
    expect("a package that never appears is reported", absent == names, absent)

    def flaky(name, version):
        calls["err"] = calls.get("err", 0) + 1
        if calls["err"] == 1:
            raise ValueError("registry unavailable")
        return version

    recovered = verify_published_npm.wait_for_packages("0.3.7", flaky, 2, lambda: None)
    expect("a registry error is retried", recovered == [], recovered)
    command = verify_published_npm.comparison_command("0.3.7", "/tmp/db", "/repo")
    expect(
        "the post-publish command runs the v3 compare subcommand",
        "compare" in command
        and "--version" not in command
        and "0" in command
        and any(item.endswith("improved.sql") for item in command),
        command,
    )
    expect(
        "a failing comparison is refused",
        verify_published_npm.comparison_problem(1, "verdict improved") is not None,
        "accepted a failure",
    )
    expect(
        "a comparison without the verdict is refused",
        verify_published_npm.comparison_problem(0, "improved.sql") is not None,
        "accepted a path mention",
    )
    expect(
        "a verdict of improved passes",
        verify_published_npm.comparison_problem(0, "verdict       improved: the rows match") is None,
        "rejected the verdict",
    )
    script = os.path.join(HERE, "verify_published_npm.py")
    done = subprocess.run(
        [sys.executable, script, "--nope"],
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
    )
    expect("verify refuses an unknown argument", done.returncode == 2, done.stderr)


def test_publish_guards():
    env = dict(os.environ)
    env.pop("ACTIONS_ID_TOKEN_REQUEST_URL", None)
    env.pop("NPM_TOKEN", None)
    env.pop("NODE_AUTH_TOKEN", None)
    script = os.path.join(HERE, "publish_npm.py")

    def run(args, publish_env):
        return subprocess.run(
            [sys.executable, script] + args,
            capture_output=True,
            text=True,
            env=publish_env,
        )

    done = run([], env)
    expect("publish without --publish is refused", done.returncode == 2, done.stderr)
    expect("the refusal says refusing", "refusing" in done.stderr, done.stderr)
    done = run(["--publish"], env)
    expect("publish without OIDC is refused", done.returncode == 2, done.stderr)
    expect("the refusal names OIDC", "OIDC" in done.stderr, done.stderr)
    token_env = dict(env)
    token_env["ACTIONS_ID_TOKEN_REQUEST_URL"] = "https://example.invalid/token"
    token_env["NPM_TOKEN"] = "not-a-real-token"
    done = run(["--publish"], token_env)
    expect("publish with a token is refused", done.returncode == 2, done.stderr)
    expect("the refusal names a token", "token" in done.stderr, done.stderr)


def main():
    version = test_version()
    test_filenames()
    test_sources()
    test_render(version)
    test_stage(version)
    test_binaries_dir(version)
    test_build_binary()
    test_parallel_builds()
    test_empty_binary()
    test_launcher_permissions()
    test_publish_order()
    test_release_guard()
    test_parse_pack_json()
    test_published_verify()
    test_publish_guards()
    if FAILURES:
        print(str(len(FAILURES)) + " case(s) failed: " + ", ".join(FAILURES))
        return 1
    print("all cases passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
