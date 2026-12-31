use std::path::PathBuf;

fn main() {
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
