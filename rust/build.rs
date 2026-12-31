use std::path::PathBuf;
use std::process::Command;

fn rustc_version() -> String {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let Ok(output) = Command::new(rustc).arg("--version").output() else {
        return "unknown".to_string();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("rustc ")
        && let Some(version) = rest.split_whitespace().next()
    {
        return version.to_string();
    }
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

fn main() {
    println!("cargo:rustc-env=RUSTC_VERSION={}", rustc_version());
    println!("cargo:rerun-if-env-changed=RUSTC");

    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"),
    );
    let sqlite_dir = manifest_dir.join("..").join("vendor").join("sqlite3");
    let sources = [
        sqlite_dir.join("sqlite3.c"),
        sqlite_dir.join("sqlite3expert.c"),
    ];
    let headers = [
        sqlite_dir.join("sqlite3.h"),
        sqlite_dir.join("sqlite3expert.h"),
    ];

    for path in sources.iter().chain(headers.iter()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    cc::Build::new()
        .include(&sqlite_dir)
        .files(&sources)
        .define("SQLITE_THREADSAFE", "0")
        .define("SQLITE_OMIT_LOAD_EXTENSION", None)
        .define("NDEBUG", None)
        .flag_if_supported("-fwrapv")
        .warnings(false)
        .compile("qenome_sqlite3");
}
