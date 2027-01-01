//! Owner-only access management for the single active native project share.
use super::connection::{finish, pair, print, requested_access, warnings};
use crate::spaces::Settings;
use globe_host::service::{AuthAction, AuthResult, Credential, CredentialKind, manage_auth};
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path, process::ExitCode};
use uuid::Uuid;

const HELP: &str =
    "globe auth pairing create (--scope NAME ... | --guest | --suggestions THREAD) [--web] [--json]
globe auth pairing list [--json]
globe auth pairing revoke ID [--json]
globe auth session issue --scope NAME ... [--ttl 1h] [--token-only | --json]
globe auth session list [--json]
globe auth session revoke ID [--json]

Manage a running share from its host computer. Start with globe status.
Use --scope orchestration:read for conversation access. Repeat --scope for
each extra permission. See globe pair --help for supported combinations.
The owner must already have enabled every requested permission.

Pairing links are single-use and expire in five minutes. Creating one replaces
the last unused link. Use pairing list to find an unused link's ID.
Session issue prints a private bearer token once. The lifetime defaults to
one hour. Specify whole seconds, minutes, hours or one day (30s, 15m, 2h, 1d).
Session revoke also disconnects open sockets. Stopping the share ends access.
Lists omit secrets and the controlling app's own credential.";

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let json = args.iter().any(|arg| arg == "--json");
    if args.is_empty()
        || args
            .last()
            .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        return finish(print(HELP), false);
    }
    let result = Settings::path()
        .as_deref()
        .and_then(Path::parent)
        .ok_or_else(|| "Could not find the Globe profile.".to_owned())
        .and_then(|data| execute(data, args, json));
    finish(result, json)
}

fn lifetime(value: &str) -> Option<u64> {
    let (number, unit) = value.split_at_checked(value.len().checked_sub(1)?)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number
        .parse::<u64>()
        .ok()?
        .checked_mul(seconds)
        .filter(|n| (1..=86400).contains(n))
}

fn issue(flags: &[OsString], json: bool) -> Result<(AuthAction, bool), String> {
    let mut flags = flags.iter();
    let mut scopes = Vec::new();
    let mut seconds = None;
    let mut token_only = false;
    let mut format = false;
    while let Some(flag) = flags.next() {
        match flag.to_str() {
            Some("--scope") => scopes.push(flags.next().and_then(|v| v.to_str()).ok_or(HELP)?),
            Some("--ttl") if seconds.is_none() => {
                seconds = Some(
                    flags
                        .next()
                        .and_then(|v| v.to_str())
                        .and_then(lifetime)
                        .ok_or("Use a lifetime between 1s and 24h, for example --ttl 15m.")?,
                );
            }
            Some("--json") if !format => format = true,
            Some("--token-only") if !json && !token_only => token_only = true,
            _ => return Err(HELP.into()),
        }
    }
    let access = requested_access(&scopes)?
        .ok_or("Specify --scope orchestration:read and any additional scopes.")?;
    Ok((
        AuthAction::Issue {
            access,
            seconds: seconds.unwrap_or(3600),
        },
        token_only,
    ))
}

fn execute(data: &Path, args: &[OsString], json: bool) -> Result<(), String> {
    let [group, verb, flags @ ..] = args else {
        return Err(HELP.into());
    };
    let kind = match group.to_str() {
        Some("session") => CredentialKind::Session,
        Some("pairing") => CredentialKind::Pairing,
        _ => return Err(HELP.into()),
    };
    let (action, token_only) = match (kind, verb.to_str()) {
        (CredentialKind::Pairing, Some("create")) => {
            if !flags
                .iter()
                .any(|arg| arg == "--guest" || arg == "--suggestions" || arg == "--scope")
            {
                return Err(
                    "Specify --scope orchestration:read, --guest or --suggestions THREAD for a pairing link."
                        .into(),
                );
            }
            return pair(data, flags, json);
        }
        (CredentialKind::Session, Some("issue")) => issue(flags, json)?,
        (_, Some("list")) if flags.len() == usize::from(json) => (AuthAction::List(kind), false),
        (_, Some("revoke")) => {
            let id = match flags {
                [id] => id,
                [id, flag] if flag == "--json" => id,
                [flag, id] if flag == "--json" => id,
                _ => return Err(HELP.into()),
            };
            let id = id
                .to_str()
                .and_then(|id| Uuid::try_parse(id).ok())
                .ok_or("Pass the ID shown by the matching list command.")?;
            (AuthAction::Revoke(kind, id.to_string()), false)
        }
        _ => return Err(HELP.into()),
    };
    match manage_auth(data, &globe_host::build_id(), action)? {
        AuthResult::Suggestions(_) | AuthResult::Reviewed(_) => {
            Err("Unexpected reply to a credential request.".into())
        }
        AuthResult::Listed(entries) if json => {
            let rows: Vec<_> = entries.iter().map(|row| metadata(kind, row)).collect();
            print(&Value::Array(rows).to_string())
        }
        AuthResult::Listed(entries) if entries.is_empty() => print(match kind {
            CredentialKind::Pairing => "No active pairing links.",
            CredentialKind::Session => "No active client sessions.",
        }),
        AuthResult::Listed(entries) => {
            for row in entries {
                print(&describe(&row))?;
            }
            print(&format!(
                "Revoke access with globe auth {} revoke ID.",
                group.to_string_lossy()
            ))
        }
        AuthResult::Revoked(revoked) if json => print(&json!({"revoked":revoked}).to_string()),
        AuthResult::Revoked(true) => print("Access revoked."),
        AuthResult::Revoked(false) => print("That credential is no longer active."),
        AuthResult::Issued(issued) if token_only => print(&issued.token),
        AuthResult::Issued(issued) if json => {
            let mut reply = metadata(kind, &issued.credential);
            reply["token"] = Value::String(issued.token);
            print(&reply.to_string())
        }
        AuthResult::Issued(issued) => print(&format!(
            "{}\nKeep this bearer token private. It is shown only once.\n{}\nRevoke with globe auth session revoke {}",
            describe(&issued.credential),
            issued.token,
            issued.credential.id,
        )),
    }
}

fn metadata(kind: CredentialKind, row: &Credential) -> Value {
    let mut value = json!({
        "guest":row.guest, "scopes":row.access.scopes(), "changes":row.access.changes,
        "expiresAt":row.expires_at,
    });
    match kind {
        CredentialKind::Pairing => value["id"] = json!(row.id),
        CredentialKind::Session => {
            value["sessionId"] = json!(row.id);
            value["method"] = json!("bearer-access-token");
            value["connected"] = json!(row.connected);
        }
    }
    value
}

fn describe(row: &Credential) -> String {
    let mut result = format!(
        "{}{}{} · expires {}\n  {}{}",
        row.id,
        if row.guest { " · guest" } else { "" },
        if row.connected { " · connected" } else { "" },
        row.expires_at,
        row.access.scopes().join(", "),
        if row.access.changes {
            " and saved patches"
        } else {
            ""
        },
    );
    for warning in warnings(row.access) {
        result.push_str("\n  ");
        result.push_str(warning);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_issue_requires_only_the_scopes_the_caller_named() {
        let parse = |args: &[&str]| {
            let args = args.iter().map(OsString::from).collect::<Vec<_>>();
            issue(&args, args.iter().any(|arg| arg == "--json"))
        };
        let read = ["--scope", "orchestration:read"];
        let request = [&read[..], &["--scope", "filesystem:read", "--ttl", "15m"]].concat();
        let (AuthAction::Issue { access, seconds }, false) = parse(&request).unwrap() else {
            panic!("Expected a scoped session");
        };
        assert_eq!(seconds, 900);
        assert_eq!(access.scopes(), ["orchestration:read", "filesystem:read"]);
        assert!(!access.changes);
        let issue_read = ["--scope", "issues:read"];
        let issue_write = ["--scope", "issues:write"];
        let (AuthAction::Issue { access, .. }, _) =
            parse(&[read, issue_read, issue_write].concat()).unwrap()
        else {
            panic!("Expected a scoped issue writer");
        };
        assert_eq!(
            access.scopes(),
            ["orchestration:read", "issues:read", "issues:write"]
        );
        assert!(parse(&[]).is_err());
        assert!(parse(&["--scope", "filesystem:read"]).is_err());
        for suffix in [
            issue_write,
            ["--scope", "filesystem:write"],
            ["--scope", "terminal:operate"],
            ["--scope", "terminal:read"],
            ["--scope", "orchestration:read"],
            ["--scope", "unknown"],
            ["--ttl", "0s"],
            ["--ttl", "25h"],
            ["--ttl", "18446744073709551615h"],
            ["--json", "--token-only"],
        ] {
            assert!(parse(&[read, suffix].concat()).is_err());
        }
    }
}
