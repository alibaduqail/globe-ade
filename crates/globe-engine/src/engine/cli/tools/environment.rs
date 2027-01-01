mod host;
mod peers;
pub(super) use peers::transfer;
pub use peers::{Handoff, Link, Routed, ThreadList, Unlink, balance};
mod update;

use super::{Reply, ThreadHandle, independent, is_plan, projects::Environment};
use globe_core::policy::{self, Capability};
pub use host::{
    DEFAULT_ENVIRONMENT_NAME, environment_name, platform, save_environment_name,
    validate_environment_name,
};
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};
use serde_json::Value;
use std::path::Path;
pub(in crate::engine) use update::Pending;
pub use update::{Action, Mode, Update, Workspace, preferences_tool};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {}

fn local<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Environment>, D::Error> {
    let id = String::deserialize(de)?;
    Environment::deserialize(id.into_deserializer()).map(Some)
}

fn with_host(
    parent: &ThreadHandle,
    key: &str,
    read: impl FnOnce(&Path) -> Result<Value, String>,
) -> Result<Reply, String> {
    independent::actor(parent, key)?;
    let archive = parent
        .engine
        .archive()
        .ok_or("The Globe host profile is unavailable.")?;
    let result = read(archive.root())?;
    independent::actor(parent, key)?;
    Ok(Reply::Tool(result))
}

impl Read {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        with_host(parent, key, |data| {
            let mut value = host::read(data, parent.engine.thread_groups_enabled())?;
            value["capabilities"]["peerForwarding"] = Value::Bool(peers::has_links(parent));
            Ok(value)
        })
    }
}

pub(super) fn links(
    parent: &ThreadHandle,
    key: &str,
    peer: Option<&std::os::unix::net::UnixStream>,
) -> Result<Reply, String> {
    with_host(parent, key, |data| {
        if !policy::current().allows(Capability::LinkedEnvironments) {
            return Err("Managed policy disables linked environments on this host.".into());
        }
        let mut info = host::links(data, &parent.slot.space, parent.read(is_plan))?;
        if let Some(peer) = peer {
            let links = peers::list(parent, key, peer)?;
            info["self"]["capabilities"]["peerForwarding"] = Value::Bool(!links.is_empty());
            info["links"] = Value::Array(links);
        }
        Ok(info)
    })
}

#[cfg(test)]
mod tests {
    use super::super::{DesktopAction, InteractionMode, Permissions, Reply, Tool};
    use super::{Action as Review, Mode};
    use crate::{
        archive::Worker,
        engine::{Engine, Feed, Space, ThreadHandle, window::test_pair},
        history::Record,
        thread::{Action, State},
    };
    use async_io::{Timer, block_on};
    use futures_lite::future::FutureExt;
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::{fs::DirBuilderExt, net::UnixStream},
        path::Path,
        thread,
        time::Duration,
    };

    #[test]
    fn environment_preferences_update_accepts_one_local_change_and_explicit_resets() {
        let declaration = super::preferences_tool();
        let schema = jsonschema::validator_for(&declaration["inputSchema"]).unwrap();
        let parse = |arguments: &Value| {
            serde_json::from_value::<Tool>(json!({
                "name": "t3_environment_preferences_update", "arguments": arguments
            }))
        };
        for arguments in [
            json!({"environmentId":"local","environmentName":"Desk"}),
            json!({"environmentName":""}),
            json!({"defaultThreadEnvMode":"worktree"}),
            json!({"defaultThreadEnvMode":"local"}),
            json!({"environmentId":"local","defaultThreadEnvMode":null}),
        ] {
            assert!(schema.is_valid(&arguments), "{arguments}");
            let tool = parse(&arguments).unwrap();
            let encoded = serde_json::to_value(tool).unwrap();
            assert_eq!(encoded["arguments"], arguments);
            serde_json::from_value::<Tool>(encoded).unwrap();
        }
        for arguments in [
            json!({}),
            json!({"environmentId":"local"}),
            json!({"environmentId":null,"environmentName":"Wrong"}),
            json!({"environmentId":"remote","defaultThreadEnvMode":null}),
            json!({"environmentName":null}),
            json!({"defaultThreadEnvMode":{"local":null}}),
            json!({"defaultThreadEnvMode":"other"}),
            json!({"environmentName":"Desk","defaultThreadEnvMode":null}),
            json!({"environmentName":"Desk","backgroundActivity":{"profile":"balanced"}}),
            json!({"environmentName":"Desk","enableProviderUpdateChecks":true}),
            json!({"environmentName":"Desk","sourceControlWritingStyle":{}}),
            json!({"defaultThreadEnvMode":"local","threadGroupsEnabled":true}),
            json!({"newWorktreesStartFromOrigin":false}),
            json!({"environmentName":"Desk","approved":true}),
        ] {
            assert!(!schema.is_valid(&arguments), "{arguments}");
            assert!(parse(&arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn environment_tools_never_redirect_to_another_machine() {
        let parse = |name: &str, arguments: Value| {
            serde_json::from_value::<Tool>(json!({"name":name,"arguments":arguments}))
        };
        for arguments in [json!({}), json!({"environmentId":"local"})] {
            let tool = parse("t3_environment_read", arguments).unwrap();
            serde_json::from_value::<Tool>(serde_json::to_value(tool).unwrap()).unwrap();
        }
        assert!(parse("t3_environment_links", json!({})).is_ok());
        for arguments in [
            json!({"environmentId":"remote"}),
            json!({"environmentId":null}),
            json!({"environmentId":{"local":null}}),
            json!({"url":"https://private.example"}),
            json!({"projectId":"somebody-else"}),
        ] {
            assert!(parse("t3_environment_read", arguments.clone()).is_err());
            assert!(parse("t3_environment_links", arguments).is_err());
        }
        assert!(parse("t3_environment_links", json!({"environmentId":"local"})).is_err());
    }

    #[test]
    fn peer_reads_keep_the_exact_environment_through_both_transports() {
        let id = "orbit-12cd4567-4567-4567-8567-123456789abc";
        let parse = |name: &str, args: Value| {
            serde_json::from_value::<Tool>(json!({"name":name,"arguments":args}))
        };
        for (name, args) in [
            (
                "t3_environment_link",
                json!({"hint":"office","requestedAccess":"read-only","environmentId":id}),
            ),
            ("t3_environment_unlink", json!({"environmentId":id})),
            ("t3_environment_read", json!({"environmentId":id})),
            ("t3_project_list", json!({"environmentId":id})),
            (
                "t3_project_read",
                json!({"environmentId":id,"projectId":"p"}),
            ),
            (
                "t3_thread_list",
                json!({"environmentId":id,"allProjects":true,"cursor":0}),
            ),
            (
                "t3_thread_read",
                json!({"environmentId":id,"threadId":"t","view":"activity"}),
            ),
        ] {
            let call = parse(name, args.clone()).unwrap_or_else(|_| panic!("{name}"));
            let frame = serde_json::to_value(&call).unwrap();
            assert_eq!(frame["arguments"]["environmentId"], id);
            serde_json::from_value::<Tool>(frame).unwrap();
            for invalid in [
                Value::Null,
                json!("local-elsewhere"),
                json!("globe-123"),
                json!({"local":null}),
            ] {
                let mut args = args.clone();
                args["environmentId"] = invalid;
                assert!(parse(name, args).is_err(), "{name}");
            }
            let mut bad = args;
            bad["approved"] = json!(true);
            assert!(parse(name, bad).is_err(), "{name}");
        }
        for args in [
            json!({}),
            json!({"hint":"office","requestedAccess":"full-access"}),
            json!({"url":"https://private.example/mcp","hint":"office"}),
            json!({"hint":"office","requestedAccess":null}),
            json!({"hint":"office","requestedAccess":{"read-only":null}}),
            json!({"hint":"office","clientRequestId":"unsupported"}),
        ] {
            assert!(parse("t3_environment_link", args).is_err());
        }
        assert!(parse("t3_environment_unlink", json!({"environmentId":"local"})).is_err());
        assert!(
            parse(
                "t3_project_update",
                json!({"environmentId":id,"projectId":"p","title":"change"})
            )
            .is_err()
        );
    }

    fn with_caller(mode: InteractionMode, check: impl FnOnce(&Engine, &ThreadHandle, &str, &Path)) {
        with_servers(mode, |_, _| {}, check)
    }

    pub(super) fn with_servers(
        mode: InteractionMode,
        prepare: impl FnOnce(&Path, &str),
        check: impl FnOnce(&Engine, &ThreadHandle, &str, &Path),
    ) {
        with_history(mode, false, prepare, check)
    }

    pub(super) fn with_history(
        mode: InteractionMode,
        history: bool,
        prepare: impl FnOnce(&Path, &str),
        check: impl FnOnce(&Engine, &ThreadHandle, &str, &Path),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let program = root.join("agent");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
echo '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null
"#,
        );
        let profile = root.join("profile");
        fs::DirBuilder::new().mode(0o700).create(&profile).unwrap();
        prepare(&profile, &crate::engine::space_id(&project));
        let worker = Worker::start(profile.clone()).with_agent_tools("/bin/false".into());
        let archive = worker.archive.clone();
        let window = test_pair::open(Some(worker), Some(archive));
        let host = window.test_owner();
        let spaces = vec![Space {
            root: project.clone(),
            name: "Demo".into(),
            symbol: "D".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        }];
        let bytes = serde_json::to_vec(
            &json!({"projects":spaces, "notify":false, "local_agents":[{"private":"hidden"}]}),
        )
        .unwrap();
        window
            .prepare_spaces_save()
            .commit(bytes, spaces, None)
            .unwrap();
        host.loaded(&project);
        let mut record = Record::new(project.clone());
        if history {
            record.history_off = false;
            record.title = "Release notes".into();
            record
                .session
                .import_exchange("Check the build".into(), "It passed.".into());
            record
                .session
                .import_exchange("Check the webhook".into(), "/api/hooks/daily/pass".into());
            record.session.import_exchange(
                "Authorization: Bearer private-value".into(),
                "Skipped".into(),
            );
        }
        record.interaction = mode;
        record.permissions = Permissions::Bypass;
        let caller = host.adopt(record, Default::default());
        caller.use_program(program);
        let watch = caller.watch(None).unwrap();
        caller
            .desk(Action::Submit("Inspect the host".into()))
            .unwrap();
        block_on(
            async {
                while !caller
                    .read(|t| t.record().session.info().is_some() && t.state() == State::Running)
                {
                    assert_ne!(caller.state(), State::Error);
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("The scripted provider did not start");
            }),
        );
        let config: Value =
            serde_json::from_slice(&fs::read(project.join("config")).unwrap()).unwrap();
        let key = config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap();
        check(&window, &caller, key, &profile);
        window.shutdown();
    }

    #[test]
    fn only_the_live_plan_session_can_inspect_its_host() {
        with_caller(InteractionMode::Plan, |window, caller, key, profile| {
            let call = |name: &str, session: &str| {
                let tool: Tool =
                    serde_json::from_value(json!({"name":name,"arguments":{}})).unwrap();
                tool.run(caller, session, "test", None)
                    .map(|reply| match reply {
                        Reply::Tool(value) => value,
                        _ => panic!("Expected an environment tool reply"),
                    })
            };
            for name in ["t3_environment_read", "t3_environment_links"] {
                assert!(call(name, "wrong-session").is_err());
            }
            window.test_owner().set_thread_groups_enabled(true);
            let result = call("t3_environment_read", key).unwrap();
            assert_eq!(result["preferences"]["threadGroupsEnabled"], true);
            assert!(!result.to_string().contains(key));
            let result = call("t3_environment_links", key).unwrap();
            assert_eq!(result["self"]["interactionMode"], "plan");
            assert_eq!(
                result["self"]["projectId"],
                crate::engine::space_id(&profile.parent().unwrap().join("project"))
            );
            assert!(!result.to_string().contains(key));
            let tool: Tool = serde_json::from_value(json!({"name":"t3_environment_preferences_update","arguments":{"environmentName":"Blocked"}})).unwrap();
            let (peer, _provider) = UnixStream::pair().unwrap();
            assert!(tool.run(caller, key, "test", Some(&peer)).is_err());
            assert_eq!(
                call("t3_environment_read", key).unwrap()["preferences"]["environmentName"],
                ""
            );
        });
    }

    #[test]
    fn environment_preferences_update_rechecks_the_requester_and_persists_reviewed_values() {
        with_caller(InteractionMode::Default, |window, caller, key, profile| {
            let (peer, provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let requester = caller.clone();
            let storage = profile.to_owned();
            let reviews = thread::spawn(move || {
                let mut count = 0;
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool {
                        id,
                        action: DesktopAction::EnvironmentPreferences(action),
                        ..
                    } = event
                    else {
                        continue;
                    };
                    let reply = match action {
                        Review::Name { name, .. } => {
                            count += 1;
                            match name.as_deref() {
                                Some("Decline") => Err("Declined".to_owned()),
                                Some("Stale") => {
                                    super::save_environment_name(&storage, None, Some("From CLI"))
                                        .unwrap();
                                    Ok(Value::Bool(true))
                                }
                                Some("Revoked") => {
                                    requester
                                        .desk(Action::ChangePermissionsAtTheComputer(
                                            Permissions::Manual,
                                        ))
                                        .unwrap();
                                    Ok(Value::Bool(true))
                                }
                                _ => Ok(Value::Bool(true)),
                            }
                        }
                        Review::RefreshName => Ok(Value::Null),
                        Review::Workspace(review) => {
                            count += 1;
                            let file = storage.join("spaces.json");
                            let mut snapshot: Value =
                                serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
                            let spaces = desktop.spaces();
                            if review.before.is_none() && review.after == Some(Mode::Worktree) {
                                snapshot["defaultThreadEnvMode"] = json!("local");
                                desktop
                                    .prepare_spaces_save()
                                    .commit(
                                        serde_json::to_vec(&snapshot).unwrap(),
                                        spaces.clone(),
                                        None,
                                    )
                                    .unwrap();
                            }
                            if review.after == Some(Mode::Local) {
                                provider.shutdown(std::net::Shutdown::Both).unwrap();
                            }
                            snapshot["defaultThreadEnvMode"] = json!(review.after);
                            desktop
                                .prepare_spaces_save()
                                .commit_workspace(
                                    serde_json::to_vec(&snapshot).unwrap(),
                                    spaces,
                                    &review,
                                )
                                .map(|()| Value::Bool(true))
                                .map_err(|error| error.to_string())
                        }
                    };
                    desktop.answer_desktop_tool(id, reply);
                }
                count
            });
            let call = |name: &str, args: Value, session: &str| {
                let tool: Tool =
                    serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
                tool.run(caller, session, "test", Some(&peer))
                    .map(|reply| match reply {
                        Reply::Tool(value) => value,
                        _ => panic!("Expected environment preferences"),
                    })
            };
            let update = |args| call("t3_environment_preferences_update", args, key);
            let read =
                || call("t3_environment_read", json!({}), key).unwrap()["preferences"].clone();
            let name = |value: &str| update(json!({"environmentName":value}));
            let file = profile.join("spaces.json");
            let before = fs::read(&file).unwrap();
            assert!(
                call(
                    "t3_environment_preferences_update",
                    json!({"environmentName":"Wrong"}),
                    "wrong"
                )
                .is_err()
            );
            for invalid in [
                " ",
                "line\nbreak",
                "API_KEY=hidden",
                "https://private.example",
            ] {
                assert!(name(invalid).is_err());
            }
            assert!(name("Decline").is_err());
            assert!(name("Revoked").is_err());
            assert!(name("Still revoked").is_err());
            caller
                .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
                .unwrap();
            assert_eq!(read()["environmentName"], "");
            assert!(name("Stale").is_err());
            assert_eq!(read()["environmentName"], "From CLI");
            let result = name("  Demo  ").unwrap();
            assert_eq!(result["environmentName"], "Demo");
            assert_eq!(result, read());
            assert_eq!(result, name("Demo").unwrap());
            assert!(!result.to_string().contains("hidden"));
            assert_eq!(fs::read(&file).unwrap(), before);
            assert!(update(json!({"defaultThreadEnvMode":"worktree"})).is_err());
            assert_eq!(read()["defaultThreadEnvMode"], "local");
            let result = update(json!({"defaultThreadEnvMode":"worktree"})).unwrap();
            assert_eq!(result["defaultThreadEnvMode"], "worktree");
            assert_eq!(result, read());
            assert_eq!(
                result,
                update(json!({"defaultThreadEnvMode":"worktree"})).unwrap()
            );
            let result = update(json!({"defaultThreadEnvMode":null})).unwrap();
            assert!(result["defaultThreadEnvMode"].is_null());
            assert_eq!(result["environmentName"], "Demo");
            assert_eq!(result, read());
            assert_eq!(name("").unwrap()["environmentName"], "");
            assert!(update(json!({"defaultThreadEnvMode":"local"})).is_err());
            drop(window.feed());
            assert_eq!(reviews.join().unwrap(), 9);
            let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            assert!(saved["defaultThreadEnvMode"].is_null());
            assert_eq!(saved["notify"], false);
            assert_eq!(saved["local_agents"][0]["private"], "hidden");
            assert_eq!(super::environment_name(profile).unwrap(), None);
        });
    }
}
