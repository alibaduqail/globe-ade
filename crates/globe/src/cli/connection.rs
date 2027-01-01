//! Status, setup and pairing inspect an existing lease. Only an explicit up owns one.
use super::{serve, threads};
use crate::spaces::Settings;
use globe_core::policy::{Capability, current};
use globe_engine::engine::{cli::ProjectRef, space_id};
use globe_host::service::{
    self, Access, Endpoint, PairLink, Pairing, Publication, ShareRoute, ShareStatus,
};
use qrcode::{QrCode, render::unicode::Dense1x2};
use serde_json::json;
use std::{
    ffi::{OsStr, OsString},
    io::{self, IsTerminal, Write},
    num::NonZeroU16,
    path::Path,
    process::ExitCode,
};

const STATUS_HELP: &str = "globe status [--json]

Show the active native share and its permissions without testing the network.
To check login startup, use globe service status.";

const SETUP_HELP: &str = "globe setup [--json]
globe up [--json]
globe up --project ID|PATH --yes [--no-lan | [--lan] --https-origin URL --proxy-port N] [--json]

Setup and up without a project show the next steps without changing anything.
With --project and --yes, up shares project conversations read-only until Ctrl+C.
Run globe pair in a second terminal to create a one-time sign-in link.

The default is this computer only. To use your own HTTPS reverse proxy, supply
its public HTTPS origin and the local port it forwards to on 127.0.0.1.
Preserve the Host header and WebSocket upgrades. Plain HTTP on a LAN is unavailable.
For a TLS certificate or Tailscale, see globe serve --help.
These commands do not install services, set up tunnels or sign in to T3 Connect.";

const PAIR_HELP: &str =
    "globe pair [--web | --guest | --suggestions THREAD] [--tailscale] [--scope NAME]... [--qr | --no-qr] [--json]

Issue a single-use link for the current share. It expires in five minutes and
replaces the previous unused link. Keep the URL and QR code private.

  --web        Pair the hosted web client or app.t3.codes without --web-dist
  --guest      Give a browser 15 minutes of read-only access to conversations
               across the shared project. Guest links take no --scope flags.
  --suggestions THREAD
               Give the same guest access and let the guest propose messages
               on one thread by ID. Review them in Settings > Local server.
               Use the Globe phone app or serve the web companion with --web-dist.
  --tailscale  Require an existing Tailscale HTTPS share
  --scope      Restrict the share's permissions. Repeat for each scope.
  --qr         Show a QR code even when output is piped. JSON omits the QR.
  --no-qr      Omit the QR code in a terminal

Without --scope, the link grants the share's current access for up to 24 hours.
Explicit scopes must include orchestration:read. You can add orchestration:operate,
issues:read, issues:write with issues:read, filesystem:read, filesystem:write with
filesystem:read, source-control:write, and terminal:read together with terminal:operate.
For project workflows, add workflows:read. If you also grant orchestration:operate,
include workflows:operate to explicitly grant control on supported hosts.
Interactive MCP apps need mcp-apps:operate together with orchestration:operate.
Explicit scopes omit saved patches. Only native clients can edit issues. They can
post comments and change issues using the host’s tracker account.

Run globe status to check access. Stopping the share ends all sessions.";

const STOP: &str = "Stop sharing in Settings > Local server or press Ctrl+C in the serving terminal to revoke access.";
pub(super) const ISSUE_WARNING: &str = "The client can create, close and reopen issues and post public comments using the host’s tracker account.";
const SHELL_WARNING: &str = "Terminal access allows commands outside this project as the host user without agent approvals.";
pub(super) const APPS_WARNING: &str = "MCP apps allow calls to interactive tools on enabled project HTTP servers. These tools can change data outside Globe.";
pub(super) const WORKFLOW_WARNING: &str = "The client can start eligible workflows, signal waits, cancel runs and use private calculation drafts when host policy allows.";

pub(super) fn warnings(access: Access) -> impl Iterator<Item = &'static str> {
    [
        access.edit_issues.then_some(ISSUE_WARNING),
        access.mcp_apps.then_some(APPS_WARNING),
        (access.workflows && access.operate).then_some(WORKFLOW_WARNING),
        access.terminal.then_some(SHELL_WARNING),
    ]
    .into_iter()
    .flatten()
}

pub(super) fn run(command: &OsStr, args: &[OsString]) -> ExitCode {
    let json = args.iter().any(|arg| arg == "--json");
    finish(execute(command, args, json), json)
}

pub(super) fn finish(result: Result<(), String>, json: bool) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if json {
                eprintln!("{}", json!({ "error": error }));
            } else {
                eprintln!("Globe ADE: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn execute(command: &OsStr, args: &[OsString], json: bool) -> Result<(), String> {
    let help = match command.to_str() {
        Some("pair") => PAIR_HELP,
        Some("setup" | "up") => SETUP_HELP,
        _ => STATUS_HELP,
    };
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return print(help);
    }
    let file = Settings::path().ok_or("Could not find the Globe ADE profile.")?;
    let data = file.parent().ok_or("Missing profile directory.")?;
    match command.to_str() {
        Some("status" | "setup" | "up") if args.len() == usize::from(json) => {
            let share = service::share_status(data)?;
            print(&status(data, share.as_ref(), command != "status", json))
        }
        Some("up") => up(&file, args, json),
        Some("pair") => pair(data, args, json),
        _ => Err(help.into()),
    }
}

fn up(file: &Path, args: &[OsString], json: bool) -> Result<(), String> {
    let mut args = args.iter();
    let value = |arg: Option<&OsString>| {
        arg.and_then(|v| v.to_str())
            .filter(|v| !v.is_empty() && !v.starts_with('-'))
            .map(str::to_owned)
            .ok_or(SETUP_HELP)
    };
    let (mut project, mut origin, mut proxy, mut lan) = (None, None, None, None);
    let (mut yes, mut format) = (false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--project") if project.is_none() => project = Some(value(args.next())?),
            Some("--yes") if !yes => yes = true,
            Some("--json") if !format => format = true,
            Some("--lan" | "--no-lan") if lan.is_none() => lan = Some(arg == "--lan"),
            Some("--https-origin") if origin.is_none() => origin = Some(value(args.next())?),
            Some("--proxy-port") if proxy.is_none() => {
                proxy = Some(
                    value(args.next())?
                        .parse::<NonZeroU16>()
                        .map_err(|_| SETUP_HELP)?
                        .get(),
                );
            }
            Some("--connect") => {
                return Err(
                    "This native host does not provision T3 Connect. See globe setup.".into(),
                );
            }
            Some("--tailscale") => {
                return Err("For an explicit Tailscale share, see globe serve --help.".into());
            }
            _ => return Err(SETUP_HELP.into()),
        }
    }
    let target = project.filter(|_| yes).ok_or(SETUP_HELP)?;
    let (endpoint, route) = match (lan, origin, proxy) {
        (None | Some(false), None, None) => (Endpoint::Local, ShareRoute::Loopback),
        (None | Some(true), Some(origin), Some(port)) => (Endpoint::Proxy { origin, port }, ShareRoute::Https),
        _ => return Err("Use --https-origin and --proxy-port together for LAN access, or --no-lan alone for loopback.".into()),
    };
    // Validate the origin and this command's policy before starting a cold host.
    endpoint.clone().prepare()?;
    let id = match threads::project(&target)? {
        ProjectRef::Id(id) => id,
        ProjectRef::Path(root) => space_id(&root),
    };
    let digest =
        service::token_digest(&service::fresh_token()?).ok_or("Could not initialize the share.")?;
    let access = Access::default();
    let controller = serve::reach_on(
        file,
        &globe_host::build_id(),
        &id,
        access,
        digest,
        &Publication::Direct(endpoint),
        None,
    )?;
    let share = ShareStatus {
        origin: controller.origin.clone(),
        route,
        access,
    };
    let data = file.parent().ok_or("Missing profile directory.")?;
    print(&status(data, Some(&share), true, json))?;
    controller
        .wait()
        .map_err(|_| "The local host disconnected.".into())
}

pub(super) fn requested_access(scopes: &[&str]) -> Result<Option<Access>, String> {
    if scopes.is_empty() {
        return Ok(None);
    }
    if !scopes.contains(&"orchestration:read") {
        return Err("Include --scope orchestration:read for project conversations.".into());
    }
    let access = Access {
        operate: scopes.contains(&"orchestration:operate"),
        workflows: scopes.contains(&"workflows:read"),
        mcp_apps: scopes.contains(&"mcp-apps:operate"),
        files: scopes.contains(&"filesystem:read"),
        edit_files: scopes.contains(&"filesystem:write"),
        git_write: scopes.contains(&"source-control:write"),
        terminal: scopes.contains(&"terminal:operate"),
        issues: scopes.contains(&"issues:read"),
        edit_issues: scopes.contains(&"issues:write"),
        changes: false,
    };
    let expected = access.scopes();
    if expected.len() != scopes.len() || expected.iter().any(|scope| !scopes.contains(scope)) {
        return Err("Unsupported, repeated or incomplete scopes. See globe pair --help.".into());
    }
    Ok(Some(access))
}

pub(super) fn pair(data: &Path, args: &[OsString], json: bool) -> Result<(), String> {
    let mut args = args.iter();
    let mut scopes = Vec::new();
    let (mut kind, mut qr) = (None, None);
    let (mut tailscale, mut format) = (false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--web" | "--web-pair") if kind.is_none() => kind = Some(Pairing::Web),
            Some("--guest") if kind.is_none() => kind = Some(Pairing::Guest),
            Some("--suggestions") if kind.is_none() => {
                let thread = args
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(|id| uuid::Uuid::try_parse(id).ok())
                    .ok_or("Pass the thread ID after --suggestions.")?;
                kind = Some(Pairing::Suggestions(thread));
            }
            Some("--tailscale") if !tailscale => tailscale = true,
            Some("--scope") => scopes.push(args.next().and_then(|v| v.to_str()).ok_or(PAIR_HELP)?),
            Some("--json") if !format => format = true,
            Some("--no-qr") if qr.is_none() => qr = Some(false),
            Some("--qr") if qr.is_none() && !json => qr = Some(true),
            _ => return Err(PAIR_HELP.into()),
        }
    }
    let kind = kind.unwrap_or(Pairing::Native);
    if matches!(kind, Pairing::Guest | Pairing::Suggestions(_)) && !scopes.is_empty() {
        return Err("Guest links cannot grant extra permissions. Omit --scope.".into());
    }
    let access = requested_access(&scopes)?;
    if kind == Pairing::Web && access.is_some_and(|a| a.edit_issues) {
        return Err("Web links cannot grant issue editing. Omit --scope issues:write.".into());
    }
    let link = service::pair(data, kind, access, tailscale)?;
    print(&pair_output(
        &link,
        kind,
        json,
        qr.unwrap_or_else(|| io::stdout().is_terminal()),
    ))
}

fn pair_output(link: &PairLink, kind: Pairing, json: bool, qr: bool) -> String {
    let share = &link.target;
    let scopes = share.access.scopes();
    let guest = matches!(kind, Pairing::Guest | Pairing::Suggestions(_));
    if json {
        let mut output = json!({
            "pairingUrl": link.url, "origin": share.origin, "route": share.route,
            "id": link.id, "expiresAt": link.expires_at,
            "guest": guest, "scopes": scopes, "changes": share.access.changes,
            "expiresInSeconds": 300, "sessionSeconds": if guest { 900 } else { 86400 },
        });
        if let Pairing::Suggestions(thread) = kind {
            output["suggestionsFor"] = json!(thread);
        }
        return output.to_string();
    }
    let lifetime = if guest {
        "Guest access covers all conversations in this project for up to 15 minutes."
    } else {
        "The paired session lasts up to 24 hours."
    };
    let mut result = format!(
        "{} · {}\nAccess   {}{}\n{lifetime}\nKeep this single-use link private. It expires in five minutes and replaces any unused link.\n",
        route_label(share.route),
        share.origin,
        scopes.join(", "),
        if share.access.changes {
            " and saved patches"
        } else {
            ""
        },
    );
    if let Pairing::Suggestions(thread) = kind {
        result.push_str(&format!(
            "Suggestions for thread {thread} require your review in Globe.\n"
        ));
    }
    for warning in warnings(share.access) {
        result.push_str(warning);
        result.push('\n');
    }
    if qr && let Ok(code) = QrCode::new(link.url.as_bytes()) {
        let color = io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && std::env::var_os("TERM").is_some_and(|term| term != "dumb");
        for line in code.render::<Dense1x2>().build().lines() {
            if color {
                result.push_str("\x1b[30;47m");
            }
            result.push_str(line);
            if color {
                result.push_str("\x1b[0m");
            }
            result.push('\n');
        }
    }
    result.push_str(&link.url);
    result.push_str(&format!(
        "\nRevoke this unused link with globe auth pairing revoke {}",
        link.id
    ));
    result.push('\n');
    result.push_str(STOP);
    result
}

pub(super) fn print(message: &str) -> Result<(), String> {
    let mut output = io::stdout().lock();
    writeln!(output, "{message}")
        .and_then(|()| output.flush())
        .map_err(|_| "Could not write the connection details.".into())
}

fn route_label(route: ShareRoute) -> &'static str {
    match route {
        ShareRoute::Loopback => "This computer only",
        ShareRoute::Https => "Configured HTTPS origin",
        ShareRoute::Tailscale => "Tailscale HTTPS",
    }
}

fn next_steps(share: Option<&ShareStatus>) -> Vec<&'static str> {
    let local = current().allows(Capability::LocalBrowser);
    let remote = current().allows(Capability::Remote);
    if let Some(share) = share {
        if !share.route.allowed() {
            return vec!["Managed policy disables new links for this route.", STOP];
        }
        return vec![
            "Run globe pair in another terminal for a private link. To grant conversation reads only, use globe pair --scope orchestration:read.",
            if share.access.edit_issues {
                "For a browser link without issue editing, use globe pair --web --scope orchestration:read."
            } else {
                "For a browser link use globe pair --web. Loopback links work only on this computer."
            },
            STOP,
        ];
    }
    if !local && !remote {
        return vec!["Managed policy disables local and remote sharing."];
    }
    let mut steps = vec!["Open a project in Globe, then find its ID with globe project list."];
    if local {
        steps.push("For this computer, run globe up --project ID --yes or start sharing in Settings > Local server.");
    }
    if remote {
        steps.push("For an existing HTTPS proxy, run globe up --project ID --yes --https-origin URL --proxy-port N. See globe serve --help for other routes.");
    }
    steps.push("Leave the share running and use globe pair in another terminal. Press Ctrl+C in the serving terminal to stop sharing.");
    steps
}

fn status(data: &Path, share: Option<&ShareStatus>, guide: bool, json: bool) -> String {
    let running = globe_host::taken(data);
    let background = globe_host::background_active(data);
    let scopes = share.map(|s| s.access.scopes()).unwrap_or_default();
    let changes = share.is_some_and(|s| s.access.changes);
    if json {
        let mut report = json!({
            "hostRunning": running, "service": { "active": background },
            "sharing": share.is_some(), "origin": share.map(|s| &s.origin),
            "route": share.map(|s| s.route), "scopes": scopes, "changes": changes,
            "connect": null,
        });
        if guide {
            report["nextSteps"] = json!(next_steps(share));
        }
        return report.to_string();
    }
    let host = if background {
        "Background service"
    } else if running {
        "Running"
    } else {
        "Stopped"
    };
    let mut report = format!("Host     {host}\nSharing  ");
    if let Some(share) = share {
        let patches = if changes { " and saved patches" } else { "" };
        report.push_str(&format!(
            "{}\nOrigin   {}\nAccess   {}{patches}",
            route_label(share.route),
            share.origin,
            scopes.join(", ")
        ));
        for warning in warnings(share.access) {
            report.push('\n');
            report.push_str(warning);
        }
    } else {
        report.push_str("Off");
    }
    if guide {
        for (index, step) in next_steps(share).iter().enumerate() {
            report.push_str(&format!("\n{}. {step}", index + 1));
        }
    } else if let Some(share) = share {
        if share.route.allowed() {
            report.push_str("\nRun globe pair for a one-time link.");
        } else {
            report.push_str("\nManaged policy disables new links for this route.");
        }
        report.push_str(&format!("\n{STOP}"));
    } else {
        report.push_str("\nRun globe setup for connection options.");
    }
    report
}
