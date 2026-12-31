use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::skill::diff;

pub const CONTENT: &str = include_str!("../../../skills/qenome/SKILL.md");
pub const MAX_SKILL_BYTES: usize = 1024 * 1024;

pub fn render_diff(path: &str, old: &str, new: &str) -> String {
    diff::render(path, old, new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Claude,
    Agents,
}

impl Target {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Agents => "agents",
        }
    }

    pub const fn directory_name(self) -> &'static str {
        match self {
            Self::Claude => ".claude",
            Self::Agents => ".agents",
        }
    }
}

pub const ALL_TARGETS: [Target; 2] = [Target::Claude, Target::Agents];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    User,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Targets {
    pub claude: bool,
    pub agents: bool,
    pub explicit: bool,
}

impl Targets {
    pub const fn has(self, target: Target) -> bool {
        match target {
            Target::Claude => self.claude,
            Target::Agents => self.agents,
        }
    }

    pub fn add(&mut self, target: Target) {
        match target {
            Target::Claude => self.claude = true,
            Target::Agents => self.agents = true,
        }
    }

    pub const fn any(self) -> bool {
        self.claude || self.agents
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    pub scope: Scope,
    pub targets: Targets,
    pub dry_run: bool,
    pub yes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Print,
    Install(Options),
    Uninstall(Options),
    Status(Options),
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    MissingSubcommand,
    UnknownSubcommand,
    UnknownOption,
    UnsupportedOption,
    UnexpectedArgument,
    MissingValue,
    UnknownTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Print,
    Install,
    Uninstall,
    Status,
}

fn parse_kind(name: &str) -> Option<Kind> {
    match name {
        "print" => Some(Kind::Print),
        "install" => Some(Kind::Install),
        "uninstall" => Some(Kind::Uninstall),
        "status" => Some(Kind::Status),
        _ => None,
    }
}

fn target_from_name(name: &str) -> Option<Target> {
    match name {
        "claude" => Some(Target::Claude),
        "agents" => Some(Target::Agents),
        _ => None,
    }
}

pub fn parse(argv: &[&str]) -> Result<Command, ParseError> {
    let mut offending = None;
    parse_reporting(argv, &mut offending)
}

pub fn parse_reporting<'a>(
    argv: &[&'a str],
    offending: &mut Option<&'a str>,
) -> Result<Command, ParseError> {
    *offending = None;
    let Some(&name) = argv.first() else {
        return Err(ParseError::MissingSubcommand);
    };
    if matches!(name, "--help" | "-h" | "help") {
        return Ok(Command::Help);
    }
    let Some(kind) = parse_kind(name) else {
        *offending = Some(name);
        return Err(ParseError::UnknownSubcommand);
    };

    let mut options = Options::default();
    let mut index = 1;
    while index < argv.len() {
        let arg = argv[index];
        *offending = Some(arg);
        if matches!(arg, "--help" | "-h") {
            *offending = None;
            return Ok(Command::Help);
        }
        if arg == "--project" {
            if kind == Kind::Print {
                return Err(ParseError::UnsupportedOption);
            }
            options.scope = Scope::Project;
            index += 1;
            continue;
        }
        if arg == "--dry-run" {
            if kind != Kind::Install {
                return Err(ParseError::UnsupportedOption);
            }
            options.dry_run = true;
            index += 1;
            continue;
        }
        if arg == "--yes" {
            if matches!(kind, Kind::Print | Kind::Status) {
                return Err(ParseError::UnsupportedOption);
            }
            options.yes = true;
            index += 1;
            continue;
        }
        if arg == "--target" {
            if kind == Kind::Print {
                return Err(ParseError::UnsupportedOption);
            }
            index += 1;
            let Some(&value) = argv.get(index) else {
                return Err(ParseError::MissingValue);
            };
            add_targets(&mut options, value, offending)?;
            index += 1;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--target=") {
            if kind == Kind::Print {
                return Err(ParseError::UnsupportedOption);
            }
            add_targets(&mut options, value, offending)?;
            index += 1;
            continue;
        }
        if arg.len() > 1 && arg.starts_with('-') {
            return Err(ParseError::UnknownOption);
        }
        return Err(ParseError::UnexpectedArgument);
    }

    *offending = None;
    Ok(match kind {
        Kind::Print => Command::Print,
        Kind::Install => Command::Install(options),
        Kind::Uninstall => Command::Uninstall(options),
        Kind::Status => Command::Status(options),
    })
}

fn add_targets<'a>(
    options: &mut Options,
    text: &'a str,
    offending: &mut Option<&'a str>,
) -> Result<(), ParseError> {
    if text.is_empty() {
        return Err(ParseError::MissingValue);
    }
    *offending = Some(text);
    if text == "all" {
        options.targets.explicit = true;
        for target in ALL_TARGETS {
            options.targets.add(target);
        }
        return Ok(());
    }
    let Some(target) = target_from_name(text) else {
        return Err(ParseError::UnknownTarget);
    };
    options.targets.explicit = true;
    options.targets.add(target);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub target: Target,
    pub scope: Scope,
    pub directory: PathBuf,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    HomeNotFound,
}

pub fn resolve(
    home: Option<&str>,
    project_root: &Path,
    options: Options,
) -> Result<Vec<Location>, ResolveError> {
    let root: PathBuf = match options.scope {
        Scope::User => {
            let value = home.ok_or(ResolveError::HomeNotFound)?;
            if value.is_empty() || !Path::new(value).is_absolute() {
                return Err(ResolveError::HomeNotFound);
            }
            PathBuf::from(value)
        }
        Scope::Project => project_root.to_path_buf(),
    };
    let canonical_root = fs::canonicalize(&root).unwrap_or(root);
    let selected = if options.targets.explicit {
        options.targets
    } else {
        detect(&canonical_root)
    };
    let mut locations = Vec::new();
    for target in ALL_TARGETS {
        if !selected.has(target) {
            continue;
        }
        locations.push(locate(&canonical_root, options.scope, target));
    }
    Ok(locations)
}

fn locate(root: &Path, scope: Scope, target: Target) -> Location {
    let directory = root
        .join(target.directory_name())
        .join("skills")
        .join("qenome");
    let path = directory.join("SKILL.md");
    Location {
        target,
        scope,
        directory,
        path,
    }
}

fn detect(root: &Path) -> Targets {
    let mut found = Targets {
        claude: false,
        agents: false,
        explicit: true,
    };
    if root.join(".claude").exists() {
        found.claude = true;
    }
    if root.join(".agents").exists()
        || root.join(".codex").exists()
        || root.join(".cursor").exists()
        || root.join(".gemini").exists()
    {
        found.agents = true;
    }
    if !found.any() {
        found.agents = true;
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Missing,
    UpToDate,
    Differs,
}

pub fn inspect(location: &Location) -> io::Result<State> {
    let Some(installed) = read(location)? else {
        return Ok(State::Missing);
    };
    Ok(if installed == CONTENT {
        State::UpToDate
    } else {
        State::Differs
    })
}

pub fn read(location: &Location) -> io::Result<Option<String>> {
    let file = match fs::File::open(&location.path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if file.metadata()?.is_dir() {
        return Ok(None);
    }
    let mut data = Vec::new();
    let mut limited = file.take((MAX_SKILL_BYTES + 1) as u64);
    limited.read_to_end(&mut data)?;
    if data.len() > MAX_SKILL_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "the file is larger than 1 MiB",
        ));
    }
    let text =
        String::from_utf8(data).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    Ok(Some(text))
}

pub fn write(location: &Location) -> io::Result<()> {
    fs::create_dir_all(&location.directory)?;
    fs::write(&location.path, CONTENT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed,
    Missing,
    Differs,
    Linked,
    DirectoryKept,
}

pub fn remove(location: &Location) -> io::Result<RemoveOutcome> {
    match inspect(location)? {
        State::Missing => return Ok(RemoveOutcome::Missing),
        State::Differs => return Ok(RemoveOutcome::Differs),
        State::UpToDate => {}
    }
    if linked(location) {
        return Ok(RemoveOutcome::Linked);
    }
    fs::remove_file(&location.path)?;
    let mut entries = match fs::read_dir(&location.directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(RemoveOutcome::Removed),
        Err(err) => return Err(err),
    };
    if entries.next().is_some() {
        return Ok(RemoveOutcome::DirectoryKept);
    }
    if fs::remove_dir(&location.directory).is_err() {
        return Ok(RemoveOutcome::DirectoryKept);
    }
    Ok(RemoveOutcome::Removed)
}

fn linked(location: &Location) -> bool {
    let Ok(canonical) = fs::canonicalize(&location.path) else {
        return true;
    };
    canonical != location.path
}

pub const USAGE: &str = "\
usage: qenome skill print
       qenome skill install [--project] [--target <NAME>] [--dry-run] [--yes]
       qenome skill uninstall [--project] [--target <NAME>] [--yes]
       qenome skill status [--project] [--target <NAME>]

Shows, installs, and removes the bundled Agent Skill (skills/qenome/SKILL.md).

subcommands:
  print        write the skill to stdout
  install      copy the skill into each detected agent's skills directory
  uninstall    remove the copy that qenome installed
  status       show where the skill is installed and whether it is up to date

options:
  --project    use the current directory instead of the home directory
  --target <NAME>  claude or agents (repeatable, or all); default: detected
  --dry-run    show what install would do without writing (install only)
  --yes        do not ask before overwriting or removing
  --help, -h   print this message

targets:
  claude  ~/.claude/skills/qenome/SKILL.md, read by Claude Code
  agents  ~/.agents/skills/qenome/SKILL.md, read by Codex, Cursor, and Gemini CLI

With --project, the same paths are under the current directory. install keeps
a file that differs from this binary's copy unless you answer yes or pass
--yes. uninstall removes only a regular copy that still matches this binary,
and keeps a copy reached through a symbolic link.

exit status: 0 done or nothing to do, 1 a file could not be read, written
or removed, or an answer said no, 2 usage error
";

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        CONTENT, Command, Options, ParseError, RemoveOutcome, ResolveError, Scope, State, Target,
        Targets, USAGE, inspect, parse, parse_reporting, read, remove, resolve, write,
    };

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("qenome-skill-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let canonical = fs::canonicalize(&dir).unwrap();
            Self { path: canonical }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn every_subcommand_is_parsed() {
        assert_eq!(parse(&["print"]), Ok(Command::Print));
        assert_eq!(parse(&["help"]), Ok(Command::Help));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert_eq!(parse(&["install", "--help"]), Ok(Command::Help));

        let install = parse(&[
            "install",
            "--project",
            "--target",
            "claude",
            "--target=agents",
            "--dry-run",
            "--yes",
        ])
        .unwrap();
        let Command::Install(opts) = install else {
            panic!("expected install");
        };
        assert_eq!(opts.scope, Scope::Project);
        assert!(opts.targets.has(Target::Claude));
        assert!(opts.targets.has(Target::Agents));
        assert!(opts.targets.explicit);
        assert!(opts.dry_run);
        assert!(opts.yes);

        let Command::Status(status) = parse(&["status"]).unwrap() else {
            panic!("expected status");
        };
        assert_eq!(status.scope, Scope::User);
        assert!(!status.targets.explicit);

        let Command::Uninstall(uninstall) =
            parse(&["uninstall", "--yes", "--target", "all"]).unwrap()
        else {
            panic!("expected uninstall");
        };
        assert!(uninstall.yes);
        assert!(uninstall.targets.has(Target::Claude));
        assert!(uninstall.targets.has(Target::Agents));
    }

    #[test]
    fn missing_or_unknown_subcommand_is_usage_error() {
        assert_eq!(parse(&[]), Err(ParseError::MissingSubcommand));
        assert_eq!(parse(&["list"]), Err(ParseError::UnknownSubcommand));
    }

    #[test]
    fn unknown_and_unsupported_options_are_rejected() {
        assert_eq!(
            parse(&["install", "--force"]),
            Err(ParseError::UnknownOption)
        );
        assert_eq!(
            parse(&["print", "--project"]),
            Err(ParseError::UnsupportedOption)
        );
        assert_eq!(
            parse(&["status", "--yes"]),
            Err(ParseError::UnsupportedOption)
        );
        assert_eq!(
            parse(&["uninstall", "--dry-run"]),
            Err(ParseError::UnsupportedOption)
        );
        assert_eq!(
            parse(&["install", "claude"]),
            Err(ParseError::UnexpectedArgument)
        );
    }

    #[test]
    fn target_needs_known_name() {
        assert_eq!(
            parse(&["install", "--target"]),
            Err(ParseError::MissingValue)
        );
        assert_eq!(
            parse(&["install", "--target="]),
            Err(ParseError::MissingValue)
        );
        assert_eq!(
            parse(&["install", "--target", "vim"]),
            Err(ParseError::UnknownTarget)
        );
        let mut offending = None;
        assert_eq!(
            parse_reporting(&["install", "--target", "vim"], &mut offending),
            Err(ParseError::UnknownTarget)
        );
        assert_eq!(offending, Some("vim"));
    }

    #[test]
    fn usage_lists_every_subcommand_and_target() {
        for needle in [
            "print",
            "install",
            "uninstall",
            "status",
            "--dry-run",
            "--yes",
            "--target",
            ".claude",
            ".agents",
        ] {
            assert!(USAGE.contains(needle));
        }
    }

    #[test]
    fn user_and_project_paths_follow_documented_locations() {
        let tmp = TempDir::new();
        let root_str = tmp.path().to_str().unwrap();

        let user = resolve(
            Some(root_str),
            Path::new("/elsewhere"),
            Options {
                targets: Targets {
                    claude: true,
                    agents: true,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(user.len(), 2);
        assert!(user[0].path.ends_with(".claude/skills/qenome/SKILL.md"));
        assert!(user[1].path.ends_with(".agents/skills/qenome/SKILL.md"));
        assert_eq!(user[0].scope, Scope::User);

        let project = resolve(
            None,
            tmp.path(),
            Options {
                scope: Scope::Project,
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(project.len(), 1);
        assert_eq!(project[0].target.directory_name(), ".claude");
        assert!(project[0].path.starts_with(tmp.path()));
    }

    #[test]
    fn missing_empty_or_relative_home_is_reported() {
        assert_eq!(
            resolve(None, Path::new("/tmp"), Options::default()),
            Err(ResolveError::HomeNotFound)
        );
        assert_eq!(
            resolve(Some(""), Path::new("/tmp"), Options::default()),
            Err(ResolveError::HomeNotFound)
        );
        assert_eq!(
            resolve(Some("relative"), Path::new("/tmp"), Options::default()),
            Err(ResolveError::HomeNotFound)
        );
    }

    #[test]
    fn detection_picks_existing_agent_directories() {
        let tmp = TempDir::new();
        let root_str = tmp.path().to_str().unwrap();

        let fallback = resolve(Some(root_str), tmp.path(), Options::default()).unwrap();
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].target, Target::Agents);

        fs::create_dir(tmp.path().join(".claude")).unwrap();
        let claude = resolve(Some(root_str), tmp.path(), Options::default()).unwrap();
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].target, Target::Claude);

        fs::create_dir(tmp.path().join(".cursor")).unwrap();
        let both = resolve(Some(root_str), tmp.path(), Options::default()).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].target, Target::Claude);
        assert_eq!(both[1].target, Target::Agents);
    }

    #[test]
    fn write_inspect_and_remove_follow_installed_file() {
        let tmp = TempDir::new();
        let root_str = tmp.path().to_str().unwrap();
        let locations = resolve(
            Some(root_str),
            tmp.path(),
            Options {
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        let location = &locations[0];

        assert_eq!(inspect(location).unwrap(), State::Missing);
        assert_eq!(remove(location).unwrap(), RemoveOutcome::Missing);

        write(location).unwrap();
        assert_eq!(inspect(location).unwrap(), State::UpToDate);
        assert_eq!(read(location).unwrap().as_deref(), Some(CONTENT));

        assert_eq!(remove(location).unwrap(), RemoveOutcome::Removed);
        assert_eq!(inspect(location).unwrap(), State::Missing);
        assert!(!tmp.path().join(".claude/skills/qenome").exists());
    }

    #[test]
    fn modified_file_is_kept_by_remove() {
        let tmp = TempDir::new();
        let root_str = tmp.path().to_str().unwrap();
        let locations = resolve(
            Some(root_str),
            tmp.path(),
            Options {
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        let location = &locations[0];

        write(location).unwrap();
        fs::write(&location.path, "my own notes\n").unwrap();
        assert_eq!(inspect(location).unwrap(), State::Differs);
        assert_eq!(remove(location).unwrap(), RemoveOutcome::Differs);
        assert_eq!(read(location).unwrap().as_deref(), Some("my own notes\n"));
    }

    #[test]
    fn remove_keeps_directory_holding_another_file() {
        let tmp = TempDir::new();
        let root_str = tmp.path().to_str().unwrap();
        let locations = resolve(
            Some(root_str),
            tmp.path(),
            Options {
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        let location = &locations[0];

        write(location).unwrap();
        fs::write(location.directory.join("notes.txt"), "keep\n").unwrap();
        assert_eq!(remove(location).unwrap(), RemoveOutcome::DirectoryKept);
        assert_eq!(inspect(location).unwrap(), State::Missing);
        assert!(tmp.path().join(".claude/skills/qenome/notes.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_protection_matches_documented_rules() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new();
        let home_dir = tmp.path().join("home");
        fs::create_dir_all(home_dir.join(".claude/skills/qenome")).unwrap();
        fs::write(home_dir.join(".claude/skills/qenome/SKILL.md"), CONTENT).unwrap();
        let linked_home = tmp.path().join("linked-home");
        symlink(&home_dir, &linked_home).unwrap();

        let locations = resolve(
            Some(linked_home.to_str().unwrap()),
            tmp.path(),
            Options {
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        assert!(locations[0].path.starts_with(&home_dir));
        assert_eq!(inspect(&locations[0]).unwrap(), State::UpToDate);
        assert_eq!(remove(&locations[0]).unwrap(), RemoveOutcome::Removed);

        let shared = tmp.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("SKILL.md"), CONTENT).unwrap();
        fs::create_dir_all(tmp.path().join(".claude/skills")).unwrap();
        symlink(&shared, tmp.path().join(".claude/skills/qenome")).unwrap();
        let dir_linked = resolve(
            Some(tmp.path().to_str().unwrap()),
            tmp.path(),
            Options {
                targets: Targets {
                    claude: true,
                    agents: false,
                    explicit: true,
                },
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(remove(&dir_linked[0]).unwrap(), RemoveOutcome::Linked);
        assert_eq!(read(&dir_linked[0]).unwrap().as_deref(), Some(CONTENT));
    }

    #[test]
    fn embedded_skill_is_repository_file() {
        assert!(CONTENT.starts_with("---\nname: qenome\n"));
        assert!(CONTENT.contains("description:"));
    }
}
