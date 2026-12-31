pub mod diff;
#[allow(clippy::module_inception)]
pub mod skill;

use std::io::{self, BufRead, Write};
use std::path::Path;

use crate::contract::ExitCode;
use crate::skill::skill::{
    CONTENT, Command, Location, Options, ParseError, RemoveOutcome, ResolveError, State, USAGE,
    inspect, parse_reporting, read, remove, render_diff, resolve, write,
};

pub fn run(
    argv: &[&str],
    home: Option<&str>,
    stdin: Option<&mut dyn BufRead>,
    project_root: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let mut offending = None;
    let command = match parse_reporting(argv, &mut offending) {
        Ok(command) => command,
        Err(err) => {
            report_parse_error(stderr, err, offending, argv);
            return ExitCode::Usage;
        }
    };
    match command {
        Command::Help => {
            let _ = stdout.write_all(USAGE.as_bytes());
            ExitCode::Ok
        }
        Command::Print => {
            let _ = stdout.write_all(CONTENT.as_bytes());
            ExitCode::Ok
        }
        Command::Install(options) => install(options, home, stdin, project_root, stdout, stderr),
        Command::Uninstall(options) => {
            uninstall(options, home, stdin, project_root, stdout, stderr)
        }
        Command::Status(options) => status(options, home, project_root, stdout, stderr),
    }
}

fn report_parse_error(
    stderr: &mut dyn Write,
    err: ParseError,
    offending: Option<&str>,
    argv: &[&str],
) {
    let argument = offending.unwrap_or("");
    match err {
        ParseError::MissingSubcommand => {
            let _ = stderr.write_all(
                b"error: qenome skill needs a subcommand: print, install, uninstall or status (see qenome skill --help)\n",
            );
        }
        ParseError::UnknownSubcommand => {
            let _ = writeln!(
                stderr,
                "error: unknown skill subcommand '{argument}'; use print, install, uninstall or status (see qenome skill --help)"
            );
        }
        ParseError::UnknownOption => {
            let _ = writeln!(
                stderr,
                "error: unknown option '{argument}' for qenome skill (see qenome skill --help)"
            );
        }
        ParseError::UnsupportedOption => {
            let subcommand = argv.first().copied().unwrap_or("qenome skill");
            let _ = writeln!(
                stderr,
                "error: {subcommand} does not take {argument} (see qenome skill --help)"
            );
        }
        ParseError::UnexpectedArgument => {
            let _ = writeln!(
                stderr,
                "error: unexpected argument '{argument}' (see qenome skill --help)"
            );
        }
        ParseError::MissingValue => {
            let _ = stderr.write_all(
                b"error: --target needs a value: claude, agents or all (see qenome skill --help)\n",
            );
        }
        ParseError::UnknownTarget => {
            let _ = writeln!(
                stderr,
                "error: unknown --target '{argument}'; use claude, agents or all"
            );
        }
    }
}

fn resolve_locations(
    options: Options,
    home: Option<&str>,
    project_root: &Path,
    stderr: &mut dyn Write,
) -> Option<Vec<Location>> {
    match resolve(home, project_root, options) {
        Ok(locations) => Some(locations),
        Err(ResolveError::HomeNotFound) => {
            let _ = stderr.write_all(
                b"error: cannot find the home directory (HOME is not set, empty, or not an absolute path); pass --project to use the current directory\n",
            );
            None
        }
    }
}

fn print_action(stdout: &mut dyn Write, location: &Location, action: &str) {
    let _ = writeln!(
        stdout,
        "{}  {}  {action}",
        location.target.name(),
        location.path.display()
    );
}

fn report_file_error(stderr: &mut dyn Write, verb: &str, path: &Path, err: &io::Error) {
    let _ = writeln!(stderr, "error: cannot {verb} '{}': {err}", path.display());
}

fn read_yes(stdin: &mut Option<&mut dyn BufRead>) -> bool {
    let Some(reader) = stdin.as_deref_mut() else {
        return false;
    };
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => return false,
        Ok(_) => {}
    }
    let trimmed = line.trim();
    trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
}

fn confirm(
    verb: &str,
    stdin: &mut Option<&mut dyn BufRead>,
    stdout: &mut dyn Write,
    path: &Path,
) -> bool {
    if write!(stdout, "{verb} {}? [y/N] ", path.display()).is_err() {
        return false;
    }
    let _ = stdout.flush();
    read_yes(stdin)
}

fn write_location(
    location: &Location,
    action: &str,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> bool {
    if let Err(err) = write(location) {
        report_file_error(stderr, "write", &location.path, &err);
        return false;
    }
    print_action(stdout, location, action);
    true
}

fn install(
    options: Options,
    home: Option<&str>,
    mut stdin: Option<&mut dyn BufRead>,
    project_root: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let Some(locations) = resolve_locations(options, home, project_root, stderr) else {
        return ExitCode::Rejected;
    };
    let mut code = ExitCode::Ok;
    for location in &locations {
        let state = match inspect(location) {
            Ok(state) => state,
            Err(err) => {
                report_file_error(stderr, "read", &location.path, &err);
                code = ExitCode::Rejected;
                continue;
            }
        };
        match state {
            State::UpToDate => print_action(stdout, location, "up to date"),
            State::Missing => {
                if options.dry_run {
                    print_action(stdout, location, "would install");
                    continue;
                }
                if !write_location(location, "installed", stdout, stderr) {
                    code = ExitCode::Rejected;
                }
            }
            State::Differs => {
                if !options.yes {
                    let installed = read(location).ok().flatten().unwrap_or_default();
                    let rendered =
                        render_diff(&location.path.to_string_lossy(), &installed, CONTENT);
                    let _ = stdout.write_all(rendered.as_bytes());
                }
                if options.dry_run {
                    print_action(stdout, location, "would overwrite");
                    continue;
                }
                if !options.yes && !confirm("overwrite", &mut stdin, stdout, &location.path) {
                    print_action(
                        stdout,
                        location,
                        "skipped (kept the modified file; pass --yes to overwrite)",
                    );
                    code = ExitCode::Rejected;
                    continue;
                }
                if !write_location(location, "overwrote", stdout, stderr) {
                    code = ExitCode::Rejected;
                }
            }
        }
    }
    code
}

fn uninstall(
    options: Options,
    home: Option<&str>,
    mut stdin: Option<&mut dyn BufRead>,
    project_root: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let Some(locations) = resolve_locations(options, home, project_root, stderr) else {
        return ExitCode::Rejected;
    };
    let mut code = ExitCode::Ok;
    for location in &locations {
        let state = match inspect(location) {
            Ok(state) => state,
            Err(err) => {
                report_file_error(stderr, "read", &location.path, &err);
                code = ExitCode::Rejected;
                continue;
            }
        };
        match state {
            State::Missing => print_action(stdout, location, "not installed"),
            State::Differs => {
                print_action(
                    stdout,
                    location,
                    "kept (the file differs from this binary's copy; remove it yourself if you no longer want it)",
                );
                code = ExitCode::Rejected;
            }
            State::UpToDate => {
                if !options.yes && !confirm("remove", &mut stdin, stdout, &location.path) {
                    print_action(
                        stdout,
                        location,
                        "skipped (pass --yes to remove without asking)",
                    );
                    code = ExitCode::Rejected;
                    continue;
                }
                let outcome = match remove(location) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        report_file_error(stderr, "remove", &location.path, &err);
                        code = ExitCode::Rejected;
                        continue;
                    }
                };
                match outcome {
                    RemoveOutcome::Removed => print_action(stdout, location, "removed"),
                    RemoveOutcome::DirectoryKept => print_action(
                        stdout,
                        location,
                        "removed (the directory holds other files, so it stays)",
                    ),
                    RemoveOutcome::Missing => print_action(stdout, location, "not installed"),
                    RemoveOutcome::Differs => {
                        print_action(
                            stdout,
                            location,
                            "kept (the file differs from this binary's copy)",
                        );
                        code = ExitCode::Rejected;
                    }
                    RemoveOutcome::Linked => {
                        print_action(
                            stdout,
                            location,
                            "kept (a symbolic link or a file qenome did not install; remove it yourself if you no longer want it)",
                        );
                        code = ExitCode::Rejected;
                    }
                }
            }
        }
    }
    code
}

fn status(
    options: Options,
    home: Option<&str>,
    project_root: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let Some(locations) = resolve_locations(options, home, project_root, stderr) else {
        return ExitCode::Rejected;
    };
    let mut code = ExitCode::Ok;
    for location in &locations {
        let state = match inspect(location) {
            Ok(state) => state,
            Err(err) => {
                report_file_error(stderr, "read", &location.path, &err);
                code = ExitCode::Rejected;
                continue;
            }
        };
        let label = match state {
            State::Missing => "not installed",
            State::UpToDate => "up to date",
            State::Differs => "differs from this binary's copy",
        };
        print_action(stdout, location, label);
    }
    code
}
