use std::io::{self, Write};
use std::process::ExitCode as ProcessExitCode;

use qenome::cli::{Context, run};

fn main() -> ProcessExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let mut stdin = io::stdin();
    let mut stdout = String::new();
    let mut stderr = String::new();
    let code = run(
        &argv,
        Context {
            temp_parent: None,
            stdin: Some(&mut stdin),
        },
        &mut stdout,
        &mut stderr,
    );
    if !stdout.is_empty() {
        let _ = io::stdout().write_all(stdout.as_bytes());
    }
    if !stderr.is_empty() {
        let _ = io::stderr().write_all(stderr.as_bytes());
    }
    ProcessExitCode::from(code.as_u8())
}

#[cfg(test)]
mod tests {
    #[test]
    fn package_version_matches_pinned_version() {
        assert_eq!(env!("CARGO_PKG_VERSION"), "0.4.3");
    }
}
