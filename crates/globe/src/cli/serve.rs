//! Foreground access to one native project.

use super::threads::{project, saved_spaces};
use crate::{shell::Claim, spaces::Settings};
use globe_core::policy::{Capability, current};
use globe_engine::engine::{Space, cli::ProjectRef, space_id};
use globe_host::service::{self, Access, Controller, Endpoint, Pairing, Publication};
use rustix::fs::{FileType, fstat};
use std::{
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HELP: &str = "Serve one Globe ADE project in the foreground

  globe serve --project ID|PATH (--token-stdin | --pair | --web-pair | --guest | --mcp)
              [--web-dist DIR]
              [--interactive-widgets | --workflow-author | --context-transfers |
               --context-merge | --receive-from orbit-UUID [--receive-patches]]
              [--operate] [--changes] [--workflows] [--mcp-apps] [--issues] [--edit-issues]
              [--files] [--edit-files] [--git-write] [--terminal]
              [--tailscale | --https-origin URL --proxy-port N |
               --https-origin URL --bind IP --cert FILE --key FILE]

Use an ID from globe project list or the project's root folder.
With --token-stdin pipe a random 32-byte token as 64 hex digits to print the
server address. Alternatively, print one private, single-use link valid for
five minutes. Stop the server to revoke all access.

  --web-dist DIR  Serve Globe's web/ folder or a trusted client build.
                  Browser and guest links open on this server's own origin.
                  Anyone who can reach it can load the app. Use a dedicated
                  build directory, separate from your profile and secrets.

The default address is loopback only. To connect from another device, choose
one of the following routes.
  --tailscale    Use private Tailscale Serve over HTTPS on port 8443
  --https-origin https://host[:port] --proxy-port N
                 Listen on 127.0.0.1:N behind your own HTTPS reverse proxy.
                 Preserve the original Host header and WebSocket upgrades.
  --https-origin https://host[:port] --bind IP --cert FILE --key FILE
                 Use TLS on one local IP and the origin's port (default 443).
                 Supply a PEM certificate chain and matching PEM private key.

Choose one sign-in method.
  --pair      Pair Globe with the selected permissions for up to 24 hours
  --web-pair  Pair a browser with those permissions for up to 24 hours
  --guest     Give a browser 15 minutes of read-only conversation access
              Without --web-dist both browser links use app.t3.codes.
  --mcp       Print the MCP URL, then a one-use sign-in code on its own line
              Paste the code only into the Globe approval page. It expires in
              five minutes. Use --operate to offer supervised turns too.
              With --operate alone, widget edits are display-only.
              MCP grants share saved theme colors and sidebar row layout.
              Custom names and IDs stay local. Apps cannot change themes.
              This project's stable Globe environment ID goes to stderr.

Choose at most one extra permission with --mcp --operate.
  --interactive-widgets
              Offer interactive widgets only in visible supervised threads
              launched by this grant. Replacing or deleting a widget requires
              its original thread and current version.
  --workflow-author
              On loopback only, let the app define, inspect, delete and
              explicitly start its own workflow drafts in this project.
              Drafts expire with this grant. They can perform
              immediate local calculations only. No agents, timers or automation.
  --context-transfers
              On loopback only, offer transfer status and idle text-only forks
              of supervised conversations the app starts in this project with
              this grant. Forking does not start an agent or copy files.
              The app cannot merge a fork back into its original conversation.
  --context-merge
              On loopback only, offer the same forks and transfer status as
              --context-transfers. The app can also stage a fork's shareable
              text for its idle parent's next prompt. Staging does not send
              the prompt, start an agent or merge Git changes.
  --receive-from orbit-UUID
              Offer a new link that can import idle conversation copies
              and optional unsent drafts from this sender.
              Confirm the sender's environment ID on the Globe approval page.
              By default, this also allows supervised turns.
  --receive-patches
              With --receive-from, offer read and import access only. Confirm
              separately to accept reviewed unified diffs as unsent drafts.
              This link cannot apply patches, edit files or start agents.
Paired clients can read sent messages in visible project conversations,
even when agent history sharing is off.
  --operate   Allow supervised turns, queued messages, answers and stops
  --workflows Read project workflow status. With --operate, allow compatible
              starts, signals, cancellation and private calculation drafts
              when host policy limits agents to manual approvals.
  --mcp-apps  With --operate, allow interactive tools on this project's
              enabled HTTP MCP servers that require no custom headers.
  --changes   Share saved worktree patches and public tool activity
  --issues    Read issues and comments for this project’s origin, including private issues
  --edit-issues  Read, create, close and reopen issues and post public comments
                 using the host’s tracker account. Use --pair or --token-stdin
                 without --web-dist.
  --files     Read tracked text here and Git status in shared repositories
  --edit-files  Read and replace existing tracked text, including scripts
  --git-write  Stage and commit here and in repositories shared for Git changes
  --terminal  Run an interactive shell with the host user's full access
Shell commands bypass agent approvals and can access other projects.
File contents and patches can include secrets and uncommitted edits.";

const USAGE: &str = "Expected --project with one of --token-stdin, --pair, --web-pair, --guest or --mcp. See globe serve --help.";
const TOKEN: &str = "Pipe one 64-digit hexadecimal token to standard input.";
const PROFILE: &str = "Could not open the Globe ADE profile.";
const STARTUP: Duration = Duration::from_secs(30);

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if matches!(args, [help] if help == "-h" || help == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match serve(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Globe ADE: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(args: &[OsString]) -> Result<(), String> {
    let mut args = args.iter();
    let (mut target, mut stdin) = (None, false);
    let mut access = Access::default();
    let mut pairing = None;
    let mut mcp_offer = None;
    let mut offer = |kind| {
        if mcp_offer.replace(kind).is_some() {
            return Err(
                "Choose only one of --interactive-widgets, --workflow-author, --context-transfers, --context-merge and --receive-from.",
            );
        }
        Ok(())
    };
    let mut receive_patches = false;
    let mut web_dist = None;
    let mut tailnet = false;
    let (mut origin, mut proxy, mut bind, mut cert, mut key) = (None, None, None, None, None);
    let value = |v: Option<&OsString>| {
        v.and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && !s.starts_with('-'))
            .map(str::to_owned)
            .ok_or(USAGE)
    };
    let absolute = |v| std::path::absolute(value(v)?).map_err(|_| USAGE);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--project") if target.is_none() => {
                target = Some(
                    args.next()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty() && !s.starts_with('-'))
                        .ok_or(USAGE)?,
                );
            }
            Some("--tailscale") if !tailnet => tailnet = true,
            Some("--https-origin") if origin.is_none() => origin = Some(value(args.next())?),
            Some("--proxy-port") if proxy.is_none() => {
                proxy = Some(
                    value(args.next())?
                        .parse::<std::num::NonZeroU16>()
                        .map_err(|_| USAGE)?
                        .get(),
                );
            }
            Some("--bind") if bind.is_none() => {
                bind = Some(value(args.next())?.parse().map_err(|_| USAGE)?)
            }
            Some("--cert") if cert.is_none() => cert = Some(absolute(args.next())?),
            Some("--key") if key.is_none() => key = Some(absolute(args.next())?),
            Some("--web-dist") if web_dist.is_none() => web_dist = Some(absolute(args.next())?),
            Some("--git-write") if !access.git_write => access.git_write = true,
            Some("--token-stdin") if !stdin => stdin = true,
            Some("--pair") if pairing.is_none() => pairing = Some(Pairing::Native),
            Some("--web-pair") if pairing.is_none() => pairing = Some(Pairing::Web),
            Some("--guest") if pairing.is_none() => pairing = Some(Pairing::Guest),
            Some("--mcp") if pairing.is_none() => pairing = Some(Pairing::Agent),
            Some("--interactive-widgets") => offer(Pairing::InteractiveWidgets)?,
            Some("--workflow-author") => offer(Pairing::WorkflowAuthor)?,
            Some("--context-transfers") => offer(Pairing::ContextTransfers)?,
            Some("--context-merge") => offer(Pairing::ContextMerge)?,
            Some("--receive-patches") if !receive_patches => receive_patches = true,
            Some("--receive-from") => {
                let source = value(args.next())?;
                let id = source
                    .strip_prefix("orbit-")
                    .and_then(|text| Uuid::try_parse(text).ok())
                    .filter(|id| {
                        id.get_version_num() == 4
                            && id.get_variant() == uuid::Variant::RFC4122
                            && format!("orbit-{id}") == source
                    })
                    .ok_or(
                        "Use the sender's exact orbit-UUIDv4 environment ID with --receive-from.",
                    )?;
                offer(Pairing::Receive(id))?;
            }
            Some("--operate") if !access.operate => access.operate = true,
            Some("--changes") if !access.changes => access.changes = true,
            Some("--workflows") if !access.workflows => access.workflows = true,
            Some("--mcp-apps") if !access.mcp_apps => access.mcp_apps = true,
            Some("--issues") if !access.issues => access.issues = true,
            Some("--edit-issues") if !access.edit_issues => access.edit_issues = true,
            Some("--files") if !access.files => access.files = true,
            Some("--edit-files") if !access.edit_files => access.edit_files = true,
            Some("--terminal") if !access.terminal => access.terminal = true,
            _ => return Err(USAGE.into()),
        }
    }
    let target = target.filter(|_| stdin != pairing.is_some()).ok_or(USAGE)?;
    if access.mcp_apps {
        if !access.operate || matches!(pairing, Some(Pairing::Agent | Pairing::Guest)) {
            return Err("MCP apps require --operate and a direct client.".into());
        }
        current().require(Capability::McpGateway)?;
        eprintln!("{}", super::connection::APPS_WARNING);
    }
    if access.edit_issues
        && (web_dist.is_some() || !matches!(pairing, None | Some(Pairing::Native)))
    {
        return Err("Issue editing requires --pair or --token-stdin without --web-dist.".into());
    }
    if mcp_offer.is_some() {
        if pairing != Some(Pairing::Agent) || !access.operate {
            return Err("These extra MCP permissions require --mcp --operate.".into());
        }
        current().require(Capability::McpGateway)?;
    }
    if let Some(Pairing::Receive(source)) = mcp_offer {
        current().require(Capability::LinkedEnvironments)?;
        current().require(Capability::Remote)?;
        if receive_patches {
            mcp_offer = Some(Pairing::ReceivePatches(source));
        }
    } else if receive_patches {
        return Err("--receive-patches requires --mcp --operate --receive-from orbit-UUID.".into());
    }
    let publication = match (tailnet, origin, proxy, bind, cert, key) {
        (false, None, None, None, None, None) => Publication::Direct(Endpoint::Local),
        (true, None, None, None, None, None) => Publication::PrivateNetwork { https: 8443 },
        (false, Some(origin), Some(port), None, None, None) => {
            Publication::Direct(Endpoint::Proxy { origin, port })
        }
        (false, Some(origin), None, Some(bind), Some(certificate), Some(private_key)) => {
            Publication::Direct(Endpoint::Https {
                origin,
                bind,
                certificate,
                private_key,
            })
        }
        _ => return Err("Choose one complete connection route. See globe serve --help.".into()),
    };
    if let Some(flag) = mcp_offer.and_then(Pairing::local_operator_flag) {
        if !matches!(publication, Publication::Direct(Endpoint::Local)) {
            return Err(format!(
                "{flag} is available only on the local loopback address."
            ));
        }
        current().require(Capability::LocalBrowser)?;
        current().require(Capability::Remote)?;
    }
    if pairing == Some(Pairing::Guest)
        && (access.operate
            || access.workflows
            || access.changes
            || access.files
            || access.edit_files
            || access.issues
            || access.git_write
            || access.terminal)
    {
        return Err("Guest links only allow reading project conversations.".into());
    }
    if pairing == Some(Pairing::Agent)
        && (access.changes
            || access.workflows
            || access.files
            || access.edit_files
            || access.issues
            || access.git_write
            || access.terminal)
    {
        return Err("Outside apps support read-only or supervised access. Use --mcp with optional --operate.".into());
    }
    let build = globe_host::build_id();
    let id = project_id(target)?;
    let digest = if stdin {
        token()?
    } else {
        service::token_digest(&service::fresh_token()?).ok_or(TOKEN)?
    };
    if access.edit_issues {
        eprintln!("{}", super::connection::ISSUE_WARNING);
    }
    if access.workflows && access.operate {
        eprintln!("{}", super::connection::WORKFLOW_WARNING);
    }
    if access.edit_files {
        eprintln!(
            "File editing enabled. The bearer can read and change tracked text, including scripts and configuration."
        );
    }
    if access.git_write {
        eprintln!(
            "Git writes enabled. The bearer can stage and commit in this project and repositories shared for Git changes."
        );
    }
    if access.terminal {
        eprintln!(
            "Terminal access enabled. The bearer can run shell commands as this user outside the project, without agent approvals."
        );
    }
    let file = Settings::path().ok_or(PROFILE)?;
    let mut controller = reach_on(
        &file,
        &build,
        &id,
        access,
        digest,
        &publication,
        web_dist.as_deref(),
    )?;
    let address = match pairing {
        Some(Pairing::Agent) => {
            let code = controller.pairing(mcp_offer.unwrap_or(Pairing::Agent))?;
            if let Some(id) = &controller.environment_id {
                eprintln!("Globe environment ID: {id}");
            }
            format!("{}/mcp\n{code}", controller.origin)
        }
        Some(kind) => controller.pairing(kind)?,
        None => controller.origin.clone(),
    };
    {
        let mut out = io::stdout().lock();
        writeln!(out, "{address}")
            .and_then(|()| out.flush())
            .map_err(|_| "Could not report the local service address.")?;
    }
    controller
        .wait()
        .map_err(|_| "The local host disconnected.".into())
}

fn token() -> Result<[u8; 32], &'static str> {
    let stdin = io::stdin();
    let info = fstat(&stdin).map_err(|_| TOKEN)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::Fifo {
        return Err(TOKEN);
    }
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(67)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| TOKEN)?;
    let line = std::str::from_utf8(&bytes).map_err(|_| TOKEN)?;
    let token = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    service::token_digest(token).ok_or(TOKEN)
}

fn reserve(data: &Path) -> Result<Option<Claim>, String> {
    let claim = Claim::reserve(data).map_err(|_| PROFILE)?;
    if claim.as_ref().is_some_and(|c| c.unclean) {
        return Err("Open Globe ADE to recover the previous window first.".into());
    }
    Ok(claim)
}

fn project_id(target: &str) -> Result<String, String> {
    Ok(match project(target)? {
        ProjectRef::Id(id) => id,
        ProjectRef::Path(root) => space_id(&root),
    })
}

fn check_data(data: &Path) -> Result<(), String> {
    let info = data.symlink_metadata().map_err(|_| PROFILE)?;
    if !info.is_dir() || info.uid() != rustix::process::geteuid().as_raw() {
        return Err(PROFILE.into());
    }
    Ok(())
}

pub(super) fn handoff_id(data: &Path, target: &str) -> Result<String, String> {
    current().require(Capability::LinkedEnvironments)?;
    check_data(data)?;
    let id = project_id(target)?;
    saved(&data.join("spaces.json"), &id)?;
    let environment = globe_engine::identity::project(data, &id)
        .map_err(|_| "Could not load or save this project’s handoff ID.")?;
    Ok(format!("orbit-{environment}"))
}

fn saved(file: &Path, id: &str) -> Result<Space, String> {
    service::select(&saved_spaces(file)?, id)
}

pub(super) fn reach(
    file: &Path,
    build: &str,
    id: &str,
    access: Access,
    digest: [u8; 32],
) -> Result<Controller, String> {
    reach_on(
        file,
        build,
        id,
        access,
        digest,
        &Publication::Direct(Endpoint::Local),
        None,
    )
}

pub(super) fn reach_on(
    file: &Path,
    build: &str,
    id: &str,
    access: Access,
    digest: [u8; 32],
    publication: &Publication,
    web_dist: Option<&Path>,
) -> Result<Controller, String> {
    let data = file.parent().ok_or(PROFILE)?;
    check_data(data)?;
    let deadline = Instant::now() + STARTUP;
    let mut claim = None;
    let mut seed = None;
    while Instant::now() < deadline {
        if globe_host::taken(data) {
            match globe_host::connect(data) {
                Ok(stream) => {
                    let controller = service::acquire_configured(
                        stream,
                        build,
                        service::Options {
                            project_id: id.into(),
                            access,
                            token_digest: digest,
                        },
                        publication,
                        web_dist,
                        || {
                            if let Some(space) = seed.take() {
                                return Ok(Some(space));
                            }
                            claim = reserve(data)?;
                            claim.as_ref().map(|_| saved(file, id)).transpose()
                        },
                    )?;
                    if let Some(controller) = controller {
                        return Ok(controller);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Err("Could not verify the local host.".into()),
            }
        } else if claim.is_none()
            && let Some(held) = reserve(data)?
            && !globe_host::taken(data)
        {
            seed = Some(saved(file, id)?);
            service::spawn(data).map_err(|_| "Could not start the local host.")?;
            claim = Some(held);
        }
        thread::sleep(Duration::from_millis(25));
    }
    Err("Timed out waiting for the local host. Check Globe ADE and any import in progress.".into())
}
