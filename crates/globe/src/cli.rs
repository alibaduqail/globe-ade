//! Native entry points. The host and history import run without initializing GPUI.
mod auth;
mod connection;
mod diagnostics;
mod doctor;
mod environment;
mod mcp;
pub(crate) mod moves;
mod policy;
mod serve;
pub(crate) mod service;
pub(crate) mod ssh;
mod threads;
mod usage;
mod workflows;

use crate::{
    discovery,
    history::History,
    migration,
    shell::Claim,
    spaces::{Project, Settings},
    theme::Theme,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "Globe ADE · unofficial Rust and GPUI desktop port of T3 Code

  globe [app] [FOLDER ...]               Open projects in the native window
  globe globe://new?prompt=...           Review a prompt link without sending it
  globe --connect                        Connect to an existing T3 Code server
  globe project list [--json]            List native projects
  globe thread --help                    Read and control local threads
  globe move --help                      Take an idle conversation to another computer
  globe workflow --help                  Manage local workflows
  globe schedule --help                  Manage local scheduled prompts
  globe service --help                   Install and manage the background host
  globe status                           Show the local sharing status
  globe auth --help                      Manage pairing links and sessions
  globe environment id --project ID|PATH Show the project’s handoff ID
  globe environment name [NAME|--reset]  Show or set this host's name
  globe doctor [--dry-run] [--fix]       Inspect or repair the local profile
  globe setup                            Show how to share a project
  globe up --help                        Start a read-only sharing session
  globe pair --help                      Issue a single-use pairing link
  globe serve --help                     Share one project locally or over HTTPS
  globe mcp url [--json]                 Show the shared project’s MCP endpoint
  globe diagnostics [--json] [--output FILE]   Inspect local diagnostic details
  globe triage --help                    Prepare an issue investigation
  globe trace --help                     Inspect local traces
  globe usage --help                     Inspect token usage, costs and cached quotas
  globe policy --help                    Check and inspect managed policy
  globe import-t3 DATABASE [FOLDER ...]   Copy selected projects and history
  globe --version                         Print the version

DATABASE is a T3 statev2.sqlite file. With no folder filter, import-t3 copies
all existing, unarchived project folders and their conversations. The database
is opened read-only. Close Globe and finish local agent runs before importing.";

#[derive(Default)]
pub(crate) struct Launch {
    pub folders: Vec<PathBuf>,
    pub missing: bool,
    pub connect: bool,
    pub prompt_link: Option<String>,
    #[cfg(target_os = "linux")]
    pub pages: Vec<String>,
}

#[cfg(target_os = "linux")]
impl Launch {
    fn browser_argument(&mut self, value: &str) -> Result<bool, &'static str> {
        let Some((scheme, _)) = value.split_once("://") else {
            return Ok(false);
        };
        if !["http", "https", "file"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
        {
            return Ok(false);
        }
        if !crate::shell::Shell::accepts_browser_url(value) {
            return Err("Use an HTTP or HTTPS address without a username or password.");
        }
        if self.pages.len() == 8 {
            return Err("Open up to eight web addresses at once.");
        }
        self.pages.push(value.into());
        Ok(true)
    }
}

pub(crate) fn run() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(status) = policy::entry(&args) {
        return status;
    }
    match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{HELP}");
            #[cfg(target_os = "linux")]
            println!(
                "\nOn Linux, start Globe with up to eight HTTP or HTTPS addresses to open them in Globe Browser."
            );
        }
        [flag] if flag == "--version" || flag == "-V" => {
            println!("Globe ADE {}", env!("CARGO_PKG_VERSION"))
        }
        [command, mode] if command == "host" && mode == "--for-service" => {
            let Some(file) = Settings::path() else {
                return ExitCode::FAILURE;
            };
            let Some(data) = file.parent() else {
                return ExitCode::FAILURE;
            };
            return globe_host::main(data.into(), true);
        }
        [command, data] if command == "host" => return globe_host::main(data.into(), false),
        [command, args @ ..]
            if matches!(command.to_str(), Some("diagnostics" | "trace" | "triage")) =>
        {
            return diagnostics::run(command, args);
        }
        [command, args @ ..] if command == "auth" => return auth::run(args),
        [command, args @ ..] if command == "environment" => return environment::run(args),
        [command, args @ ..] if command == "doctor" => return doctor::run(args),
        [command, args @ ..] if command == "usage" => return usage::run(args),
        [command, args @ ..] if command == "move" => return moves::run(args),
        [command, args @ ..] if command == "workflow" => return workflows::run(args),
        [command, args @ ..] if command == "mcp" => {
            return match args {
                [flag, ..] if flag == "--thread" => mcp::run(args),
                [flag, rest @ ..] if flag == globe_core::runtime::servers::StdioRoute::FLAG => {
                    if rest.is_empty() {
                        mcp::gateway()
                    } else {
                        ExitCode::FAILURE
                    }
                }
                _ => mcp_url(args),
            };
        }
        [flag] if flag == "--ssh-serve" => return ssh::run(),
        [flag] if flag == "--ssh-projects" => return ssh::projects(),
        [flag] if flag == "--ssh-receive-move" => return moves::receive(),
        [command, args @ ..] if command == "service" => return service::run(args),
        [command, args @ ..]
            if matches!(command.to_str(), Some("status" | "setup" | "up" | "pair")) =>
        {
            return connection::run(command, args);
        }
        [command, args @ ..] if command == "serve" => return serve::run(args),
        [command, ..] if command == "project" || command == "thread" || command == "schedule" => {
            return threads::run(&args);
        }
        [command, input, folders @ ..] if command == "import-t3" => {
            if let Err(error) = import(Path::new(input), folders) {
                eprintln!("Could not import T3 Code history. {error}");
                return ExitCode::FAILURE;
            }
        }
        [command] if command == "import-t3" => {
            eprintln!("Specify the path to statev2.sqlite. See globe --help.");
            return ExitCode::FAILURE;
        }
        _ => {
            let mut launch = Launch::default();
            let mut thread = None;
            let mut flags = true;
            for (index, arg) in args.iter().enumerate() {
                if flags {
                    if index == 0 && arg == "app" {
                        continue;
                    }
                    if arg == "--" {
                        flags = false;
                        continue;
                    }
                    if let Some(link) = arg
                        .to_str()
                        .filter(|link| crate::shell::prompt_links::recognizes(link))
                    {
                        if launch.prompt_link.replace(link.to_owned()).is_some() {
                            eprintln!("Open one prompt link at a time.");
                            return ExitCode::FAILURE;
                        }
                        continue;
                    }
                    if arg == "--connect" {
                        launch.connect = true;
                        continue;
                    }
                    #[cfg(target_os = "linux")]
                    if let Some(value) = arg.to_str() {
                        match launch.browser_argument(value) {
                            Ok(true) => continue,
                            Ok(false) => {}
                            Err(reason) => {
                                eprintln!("{reason}");
                                return ExitCode::FAILURE;
                            }
                        }
                    }
                    if let Some(id) = arg
                        .to_str()
                        .and_then(|s| s.strip_prefix(globe_host::THREAD))
                    {
                        thread = Some(id.to_owned());
                        continue;
                    }
                    if arg.as_encoded_bytes().starts_with(b"-psn_") {
                        continue;
                    }
                    if arg.as_encoded_bytes().starts_with(b"-") {
                        eprintln!("Unknown option. See globe --help.");
                        return ExitCode::FAILURE;
                    }
                }
                let path = PathBuf::from(arg);
                if path.is_dir() {
                    launch.folders.push(path);
                } else {
                    launch.missing = true;
                }
            }
            if let Err(error) =
                globe_core::policy::current().require(globe_core::policy::Capability::Desktop)
            {
                eprintln!("Globe ADE: {error}");
                return ExitCode::FAILURE;
            }
            crate::desktop(thread, launch);
        }
    }
    ExitCode::SUCCESS
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_launch_collects_only_explicit_bounded_web_addresses() {
    let mut launch = Launch::default();
    for other in [
        "app",
        "--connect",
        "project",
        "folder",
        "globe://new?prompt=Review",
    ] {
        assert!(!launch.browser_argument(other).unwrap());
    }
    for bad in [
        "file:///tmp/chart.html",
        "https://user:password@example.test/",
        "https:///no-host",
        "https://example.test/\r\nother",
        "https://example.test/\u{202e}hidden",
    ] {
        assert!(launch.browser_argument(bad).is_err());
    }
    assert!(launch.pages.is_empty());
    for n in 0..8 {
        assert!(
            launch
                .browser_argument(&format!("http://127.0.0.1:8080/{n}"))
                .unwrap()
        );
    }
    assert!(
        launch
            .browser_argument("https://example.test/extra")
            .is_err()
    );
    assert_eq!(launch.pages.len(), 8);
    assert_eq!(launch.pages[7], "http://127.0.0.1:8080/7");
}

fn mcp_url(args: &[OsString]) -> ExitCode {
    let json = match args {
        [what] if what == "url" => false,
        [what, format] if what == "url" && format == "--json" => true,
        _ => {
            println!(
                "globe mcp url [--json]\n\nTo authorize an outside app, choose Local server in Settings or run globe serve --project PATH --mcp."
            );
            return if matches!(args,[flag] if flag=="-h" || flag=="--help") {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
    };
    let Some(file) = Settings::path() else {
        return ExitCode::FAILURE;
    };
    let Some(data) = file.parent() else {
        return ExitCode::FAILURE;
    };
    match globe_host::service::mcp_url(data) {
        Ok(url) => {
            if json {
                println!("{}", serde_json::json!({"url":url,"connect":false}));
            } else {
                println!("{url}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("Globe ADE: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Take the same exclusive profile claim as a window. A surviving host may
/// still own running agents and thread files even when the window has gone.
fn import(input: &Path, folders: &[OsString]) -> Result<(), String> {
    if !input.is_file() {
        return Err("Expected a statev2.sqlite file.".into());
    }
    let file = Settings::path().ok_or("Could not find the Globe ADE profile.")?;
    let data = file.parent().ok_or("Missing data directory.")?;
    let claim = Claim::take(data)
        .map_err(|e| e.to_string())?
        .ok_or("Close the Globe ADE window first.")?;
    if claim.unclean {
        return Err("Reopen Globe ADE to recover the previous window before importing.".into());
    }
    let result = if globe_host::taken(data) {
        Err("The local agent host is active. Wait until its work finishes.".to_owned())
    } else {
        import_into(input, folders, &file, data)
    };
    claim.closed();
    result
}

fn import_into(
    input: &Path,
    folders: &[OsString],
    file: &Path,
    storage: &Path,
) -> Result<(), String> {
    let opened = Settings::open(file);
    if opened.damage.is_some() {
        return Err("Inspect the damaged profile in Globe ADE before importing.".into());
    }
    let mut settings = opened.settings;
    let known = discovery::t3(input).map_err(|_| "No readable T3 projects in that database.")?;
    let mut roots = Vec::new();
    for path in known {
        if path.is_absolute()
            && let Ok(root) = path.canonicalize()
            && root.parent().is_some()
            && root.is_dir()
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    }
    if !folders.is_empty() {
        let mut chosen = Vec::new();
        for name in folders {
            let root = Path::new(name)
                .canonicalize()
                .map_err(|_| "A selected folder is missing.")?;
            if !roots.contains(&root) {
                return Err("A selected folder is not a project in this database.".into());
            }
            if !chosen.contains(&root) {
                chosen.push(root);
            }
        }
        roots = chosen;
    }
    if roots.is_empty() {
        return Err("No project folders were found on this machine.".into());
    }
    let mut report = migration::from_t3(input, storage, &roots);
    let history = History::new(storage.to_owned());
    let mut added = 0;
    for root in roots {
        if settings.projects.iter().any(|p| p.root == root) {
            continue;
        }
        if let Some(index) = settings.removed.iter().position(|p| p.root == root) {
            let restored = settings.removed.remove(index);
            settings.projects.push(restored);
            added += 1;
            continue;
        }
        let profile = report.profiles.remove(&root).unwrap_or_default();
        let last_thread = history
            .list(&root)?
            .records
            .iter()
            .max_by_key(|r| r.updated_ms)
            .map(|r| r.id.clone());
        settings.projects.push(Project {
            root,
            profile,
            last_thread,
            theme: Theme::for_space(settings.projects.len()),
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        });
        added += 1;
    }
    if added > 0 {
        settings.save(file).map_err(|e| e.to_string())?;
    }
    println!(
        "New projects {added} · New threads {} · Already imported {}",
        report.imported, report.known
    );
    if report.errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Some records could not be copied. Check {}.",
            report.errors.join(", ")
        ))
    }
}
