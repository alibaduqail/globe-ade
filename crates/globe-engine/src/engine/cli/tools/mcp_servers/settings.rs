use super::super::projects::Environment;
use globe_core::portable::shareable_text;
use globe_core::runtime::servers::{Config, Server, Transport, reference};
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

// An explicit null project must never turn a project edit into an all-projects edit.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(String::deserialize(de)?.into_deserializer()).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<Environment>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) project_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<Environment>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) project_id: Option<String>,
    pub(super) name: String,
    server: Change,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Change {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, Binding>,
        #[serde(default = "enabled")]
        enabled: bool,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, Binding>,
        #[serde(default = "enabled")]
        enabled: bool,
    },
    Switch {
        enabled: bool,
    },
    Remove,
}

fn enabled() -> bool {
    true
}

// A long absolute path with a digit can resemble one opaque credential.
fn public_path(value: &str) -> bool {
    value
        .split('/')
        .filter(|part| !part.is_empty())
        .all(shareable_text)
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Binding {
    Reference(#[serde(deserialize_with = "expression")] String),
    Stored { stored: bool },
}

// Reject literal values before the CLI forwards the request to the host.
fn expression<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let text = String::deserialize(de)?;
    if reference(&text, true).is_none() {
        return Err(serde::de::Error::custom("Use an environment reference."));
    }
    Ok(text)
}

fn references(
    input: BTreeMap<String, Binding>,
    same_destination: Option<&BTreeMap<String, String>>,
) -> Result<BTreeMap<String, String>, String> {
    input
        .into_iter()
        .map(|(name, value)| {
            let reference = match value {
                Binding::Reference(expr) => expr,
                Binding::Stored { stored: true } => same_destination
                    .and_then(|map| map.get(&name))
                    .ok_or("No reference is stored for that key and destination in this scope.")?
                    .clone(),
                Binding::Stored { stored: false } => {
                    return Err("Only stored: true keeps a reference.".into());
                }
            };
            Ok((name, reference))
        })
        .collect()
}

impl Update {
    pub(super) fn propose(self, current: &Config) -> Result<Config, String> {
        let project = self.project_id.as_deref();
        let existing = entries(current, project)
            .and_then(|servers| servers.get(&self.name))
            .map(|s| &s.transport);
        if matches!(existing, Some(Transport::OAuth { .. })) {
            return Err(
                "Sign out of this server in Tools and skills before replacing or removing it."
                    .into(),
            );
        }
        let mut next = current.clone();
        let server = match self.server {
            Change::Remove => {
                if existing.is_some() {
                    next.remove(project, &self.name);
                }
                return Ok(next);
            }
            Change::Switch { enabled } => {
                if project.is_none() || !current.mcp_servers.contains_key(&self.name) {
                    return Err("Only a project can switch an existing shared server.".into());
                }
                Server {
                    enabled,
                    transport: Transport::Inherit {},
                }
            }
            Change::Stdio {
                command,
                args,
                env,
                enabled,
            } => {
                if !public_path(&command)
                    || args.iter().any(|arg| {
                        if arg.starts_with('/') {
                            !public_path(arg)
                        } else {
                            !arg.is_empty() && !shareable_text(arg)
                        }
                    })
                {
                    return Err("Keep credentials out of commands and arguments. Use environment references.".into());
                }
                let previous = match existing {
                    Some(Transport::Stdio {
                        command: old,
                        args: params,
                        env,
                    }) if old == &command && params == &args => Some(env),
                    _ => None,
                };
                Server {
                    enabled,
                    transport: Transport::Stdio {
                        command,
                        args,
                        env: references(env, previous)?,
                    },
                }
            }
            Change::Http {
                url,
                headers,
                enabled,
            } => {
                if !public_path(&url) {
                    return Err("Use a public URL without credentials.".into());
                }
                let previous = match existing {
                    Some(Transport::Http { url: old, headers }) if old == &url => Some(headers),
                    _ => None,
                };
                Server {
                    enabled,
                    transport: Transport::Http {
                        url,
                        headers: references(headers, previous)?,
                    },
                }
            }
        };
        next.put(project, self.name, server);
        next.validate()?;
        Ok(next)
    }
}

fn entries<'a>(config: &'a Config, project: Option<&str>) -> Option<&'a BTreeMap<String, Server>> {
    match project {
        Some(id) => Some(&config.project_settings_overrides.get(id)?.mcp_servers),
        None => Some(&config.mcp_servers),
    }
}

// Even a saved URL path or positional command argument can contain a credential.
pub(super) fn describe(config: &Config, project: Option<&str>) -> Value {
    let stored = |fields: &BTreeMap<String, String>| {
        fields
            .keys()
            .map(|key| (key.clone(), json!({"stored":true})))
            .collect::<Map<_, _>>()
    };
    let servers = entries(config, project)
        .into_iter()
        .flatten()
        .map(|(name, server)| {
            let mut info = json!({"enabled": server.enabled});
            match &server.transport {
                Transport::Stdio { env, .. } => info["env"] = Value::Object(stored(env)),
                Transport::Http { headers, .. } => info["headers"] = Value::Object(stored(headers)),
                Transport::OAuth { .. } => info["signedIn"] = Value::Bool(true),
                Transport::Inherit {} => {}
            }
            (name.clone(), info)
        })
        .collect::<Map<_, _>>();
    json!({"servers":servers})
}

#[derive(Serialize, Deserialize)]
pub struct Action {
    pub project: String,
    pub title: String,
    pub details: String,
}

impl Action {
    pub(super) fn review(
        caller: &str,
        project: Option<&str>,
        name: &str,
        current: &Config,
        next: &Config,
    ) -> Result<Self, String> {
        let previous = entries(current, project).and_then(|map| map.get(name));
        let saved = entries(next, project).and_then(|map| map.get(name));
        let verb = match (previous, saved) {
            (_, None) => "Remove",
            (None, Some(_)) => "Add",
            _ => "Replace",
        };
        let mut details = match project {
            None if saved.is_none() => "All projects. This also removes project switches for this server.".to_string(),
            None => "All projects. Project switches still apply and can enable this server even if it is disabled here.".to_string(),
            Some(_) if saved.is_none() => "This project only. Restore the shared setting if one exists.".to_string(),
            Some(_) if saved.is_some_and(|s| matches!(s.transport, Transport::Inherit{})) => "This project only. Use the shared server with this switch.".to_string(),
            Some(_) => "This project only. Use its own server definition.".to_string()
        };
        if let Some(server) = next.effective(project).servers.get(name) {
            details.push_str(if server.enabled {
                "\nEnabled"
            } else {
                "\nDisabled"
            });
            let (label, fields) = match &server.transport {
                Transport::Stdio { command, args, env } => {
                    details.push_str(&format!("\nCommand  {command:?} {args:?}"));
                    ("Environment", env)
                }
                Transport::Http { url, headers } => {
                    details.push_str(&format!("\nURL  {url:?}"));
                    ("Headers", headers)
                }
                _ => return Err("Review this server in Tools and skills.".into()),
            };
            if !fields.is_empty() {
                details.push_str(&format!("\n{label}  {fields:?}"));
            }
        }
        if details.len() > 1500 {
            return Err("This change is too long for a complete review. Edit the server in Tools and skills.".into());
        }
        Ok(Self {
            project: caller.to_owned(),
            title: format!("{verb} MCP server “{name}”?"),
            details,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_servers_read_and_update_never_fall_back_to_an_unrequested_scope() {
        let literal = json!({"name":"docs","server":{"url":"https://example.test","headers":{"Authorization":"Bearer private"}}});
        assert!(serde_json::from_value::<Update>(literal).is_err());
        for id in [json!("remote"), Value::Null, json!({"local":null})] {
            assert!(serde_json::from_value::<Read>(json!({"environmentId":id})).is_err());
            assert!(
                serde_json::from_value::<Update>(
                    json!({"environmentId":id,"name":"docs","server":null})
                )
                .is_err()
            );
        }
        assert!(serde_json::from_value::<Read>(json!({"environmentId":"local"})).is_ok());
        assert!(serde_json::from_value::<Read>(json!({"projectId":null})).is_err());
        assert!(
            serde_json::from_value::<Update>(json!({"approved":true,"name":"docs","server":null}))
                .is_err()
        );
    }

    #[test]
    fn mcp_server_update_review_shows_exact_arguments_references_and_inherited_effects() {
        let current = Config::default();
        let executable = "/var/folders/xx/abcd01234567890123456789012345/T/abc/server";
        assert!(
            change(
                &current,
                json!({"name":"watch","server":{"command":executable}})
            )
            .is_ok()
        );
        let update: Update = serde_json::from_value(json!({"name":"watch","server":{
            "command":"watcher","args":["one value","two"],"env":{"KEY":"${WATCH_KEY}"}
        }}))
        .unwrap();
        let next = update.propose(&current).unwrap();
        let review = Action::review("here", None, "watch", &current, &next).unwrap();
        assert!(review.details.contains("All projects"));
        assert!(review.details.contains(r#""watcher" ["one value", "two"]"#));
        assert!(review.details.contains("WATCH_KEY"));
        let switched = change(
            &next,
            json!({"projectId":"here","name":"watch","server":{"enabled":false}}),
        )
        .unwrap();
        let reset = Action::review("here", Some("here"), "watch", &switched, &next).unwrap();
        assert!(reset.details.contains("shared"));
        assert!(reset.details.contains("Enabled"));
        assert!(reset.details.contains("watcher"));
        assert!(
            change(
                &next,
                json!({"name":"watch","server":{"command":"watcher","args":["ghp_private"]}})
            )
            .is_err()
        );
        let long = change(
            &current,
            json!({"name":"watch","server":{"command":"watcher","args":["x".repeat(2000)]}}),
        )
        .unwrap();
        assert!(Action::review("here", None, "watch", &current, &long).is_err());
    }

    #[test]
    fn mcp_server_update_leaves_signed_in_servers_to_the_local_sign_out_flow() {
        let config: Config = serde_json::from_value(json!({
            "mcpServers":{"login":{"command":"shared"}},
            "projectSettingsOverrides":{"here":{"mcpServers":{
                "login":{"url":"https://example.test","oauthGrant":"3a54450b-e98a-49d3-a85f-1af81153bb3e"}
            }}}
        })).unwrap();
        config.validate().unwrap();
        for server in [
            Value::Null,
            json!({"command":"replacement"}),
            json!({"enabled":false}),
        ] {
            assert!(
                change(
                    &config,
                    json!({"projectId":"here","name":"login","server":server})
                )
                .is_err()
            );
        }
    }

    #[test]
    fn mcp_server_update_reuses_references_only_at_the_same_destination_in_the_same_scope() {
        let initial = change(
            &Config::default(),
            json!({"name":"docs","server":{
                "command":"docs","args":["serve"],"env":{"TOKEN":"${PRIVATE_TOKEN}"}
            }}),
        )
        .unwrap();
        let mut request = json!({"name":"docs","server":{
            "command":"docs","args":["serve"],"env":{"TOKEN":{"stored":true}},"enabled":false
        }});
        let updated = change(&initial, request.clone()).unwrap();
        assert!(updated.mcp_servers["docs"].transport == initial.mcp_servers["docs"].transport);
        assert!(!updated.mcp_servers["docs"].enabled);
        request["projectId"] = json!("other");
        assert!(change(&initial, request).is_err());
        for server in [
            json!({"command":"other","args":["serve"],"env":{"TOKEN":{"stored":true}}}),
            json!({"command":"docs","args":["changed"],"env":{"TOKEN":{"stored":true}}}),
            json!({"url":"https://example.test","headers":{"TOKEN":{"stored":true}}}),
            json!({"url":"https://example.test","headers":{"Authorization":"Bearer literal"}}),
            json!({"command":"docs","env":{"KEY":"literal"}}),
            json!({"url":"https://example.test","command":"docs"}),
            json!({"command":"docs","args":["--token=secret"]}),
            json!({"url":"https://example.test/?credential=secret"}),
            json!({"command":"docs","eager":true}),
            json!({"command":"docs","approved":true}),
        ] {
            assert!(change(&initial, json!({"name":"docs","server":server})).is_err());
        }
        let http = change(
            &initial,
            json!({"name":"docs","server":{
                "url":"https://example.test/mcp","headers":{"Auth":"Bearer ${ACCESS}"}
            }}),
        )
        .unwrap();
        assert!(
            change(
                &http,
                json!({"name":"docs","server":{
                    "url":"https://different.test/mcp","headers":{"Auth":{"stored":true}}
                }})
            )
            .is_err()
        );
        let removed = change(&http, json!({"name":"docs","server":null})).unwrap();
        assert!(removed.mcp_servers.is_empty());
    }

    fn change(config: &Config, request: Value) -> Result<Config, String> {
        let update: Update = serde_json::from_value(request).map_err(|_| "Invalid request.")?;
        update.propose(config)
    }

    #[test]
    fn mcp_server_update_switches_only_the_requested_project_and_reset_restores_inheritance() {
        let base = change(
            &Config::default(),
            json!({"name":"docs","server":{
                "url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${DOCS_TOKEN}"}
            }}),
        )
        .unwrap();
        let mut here = change(
            &base,
            json!({"projectId":"here","name":"docs","server":{"enabled":false}}),
        )
        .unwrap();
        assert!(!here.effective(Some("here")).servers["docs"].enabled);
        assert!(here.effective(Some("other")).servers["docs"].enabled);
        here.hide_skill(Some("here"), "mine", true).unwrap();
        let reset = change(
            &here,
            json!({"projectId":"here","name":"docs","server":null}),
        )
        .unwrap();
        assert!(reset.effective(Some("here")).servers["docs"].enabled);
        assert!(
            reset
                .effective(Some("here"))
                .disabled_skills
                .contains("mine")
        );
        assert_eq!(describe(&reset, Some("here")), json!({"servers":{}}));
        assert!(change(&base, json!({"name":"docs","server":{"enabled":false}})).is_err());
        assert!(
            change(
                &base,
                json!({"projectId":"here","name":"missing","server":{"enabled":true}})
            )
            .is_err()
        );
        assert!(change(&base, json!({"name":"docs"})).is_err());
        assert!(change(&base, json!({"projectId":null,"name":"docs","server":null})).is_err());
    }

    #[test]
    fn mcp_servers_read_limits_each_scope_to_public_metadata() {
        let config: Config = serde_json::from_value(json!({
            "mcpServers": {
                "docs": {"url":"https://example.test/private-token","headers":{"Authorization":"Bearer ${PRIVATE_TOKEN}"}},
                "local": {"command":"/private/bin/secret","args":["private argument"],"env":{"KEY":"${MY_KEY}"}}
            },
            "projectSettingsOverrides": {
                "here": {"mcpServers":{
                    "docs":{"enabled":false},
                    "login":{"url":"https://example.test","oauthGrant":"3a54450b-e98a-49d3-a85f-1af81153bb3e"}
                }},
                "other": {"mcpServers":{"foreign":{"command":"hidden"}}}
            }
        })).unwrap();
        config.validate().unwrap();
        assert_eq!(
            describe(&config, None),
            json!({"servers":{
                "docs":{"enabled":true,"headers":{"Authorization":{"stored":true}}},
                "local":{"enabled":true,"env":{"KEY":{"stored":true}}}
            }})
        );
        assert_eq!(
            describe(&config, Some("here")),
            json!({"servers":{
                "docs":{"enabled":false}, "login":{"enabled":true,"signedIn":true}
            }})
        );
        assert_eq!(describe(&config, Some("new")), json!({"servers":{}}));
    }
}
