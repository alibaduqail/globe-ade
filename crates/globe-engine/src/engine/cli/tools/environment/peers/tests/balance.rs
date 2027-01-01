use super::super::balance::{Preference, Settings};
use super::*;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

const OFFICE: &str = ID;
const STUDIO: &str = "orbit-22cd4567-4567-4567-8567-123456789abc";
const PROJECT: &str = "2a325cff-858d-445f-8980-2b47e7c35761";

/// A linked server that grants this project and reports `busy` running threads.
/// Its second import loses the reply after committing it.
fn server(
    id: &'static str,
    busy: u64,
    count: usize,
    source: Arc<OnceLock<String>>,
    imports: mpsc::Sender<&'static str>,
) -> (String, thread::JoinHandle<()>) {
    let received = Mutex::new(0);
    mock(count, move |_, path, _, body| {
        if path == "/.well-known/t3/environment" {
            return (
                200,
                String::new(),
                json!({"environmentId":id,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        let rpc: Value = serde_json::from_str(body).unwrap();
        let args = &rpc["params"]["arguments"];
        assert_eq!(args["environmentId"], id);
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => json!({"environmentId":id,"label":id,
                "handoff":{"sourceEnvironmentId":source.get().unwrap(),"projectId":PROJECT}}),
            "t3_thread_list" => {
                assert_eq!(
                    args,
                    &json!({"environmentId":id,"projectId":PROJECT,"limit":1,
                        "statuses":["starting","preparing","running","queued"]})
                );
                json!({"projectId":PROJECT,"threads":[],"nextCursor":null,"total":busy})
            }
            "t3_thread_import" => {
                assert_eq!(args["projectId"], PROJECT);
                imports.send(id).unwrap();
                let mut received = received.lock().unwrap();
                *received += 1;
                if *received == 2 {
                    return (502, String::new(), String::new());
                }
                json!({"projectId":PROJECT,"threadId":uuid::Uuid::new_v4(),"runId":null,"created":true})
            }
            _ => panic!("unexpected peer operation"),
        };
        (
            200,
            String::new(),
            json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result}})
                .to_string(),
        )
    })
}

#[test]
fn balancing_ranks_only_linked_servers_keeps_explicit_choices_and_never_retries_elsewhere() {
    let source = Arc::new(OnceLock::<String>::new());
    let (sent, imports) = mpsc::channel();
    // Link 3. Each balanced handoff reads the environment and the load of
    // every server it contacts, 4. A chosen server is read again, 2, and an
    // approved copy takes 3.
    let (office, office_worker) = server(
        OFFICE,
        2,
        3 + 4 + 4 + 4 + 2 + 4,
        source.clone(),
        sent.clone(),
    );
    let (studio, studio_worker) = server(
        STUDIO,
        0,
        3 + 4 + 2 + 3 + 4 + 2 + 4 + 2 + 3,
        source.clone(),
        sent,
    );
    super::super::super::tests::with_history(
        InteractionMode::Default,
        true,
        |root, project| {
            signed_peer(root, project, "office", &office);
            signed_peer(root, project, "studio", &studio);
            source
                .set(format!(
                    "orbit-{}",
                    crate::identity::project(root, project).unwrap()
                ))
                .unwrap();
        },
        |window, caller, key, profile| {
            let (socket, _provider) = UnixStream::pair().unwrap();
            let (script, answers) = mpsc::channel::<Value>();
            let (record, reviews) = mpsc::channel::<Value>();
            let feed = window.feed();
            let desktop = window.clone();
            let reviewer = thread::spawn(move || {
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool { id, action, .. } = event else {
                        continue;
                    };
                    record.send(serde_json::to_value(&action).unwrap()).unwrap();
                    desktop.answer_desktop_tool(id, Ok(answers.recv().unwrap()));
                }
            });
            let call = |args: Value, answers: &[Value]| -> Result<(Value, Vec<Value>), String> {
                for answer in answers {
                    script.send(answer.clone()).unwrap();
                }
                let tool: Tool =
                    serde_json::from_value(json!({"name":"t3_thread_handoff","arguments":args}))
                        .unwrap();
                let result = tool.run(caller, key, "test", Some(&socket));
                let shown: Vec<_> = reviews.try_iter().collect();
                assert_eq!(shown.len(), answers.len());
                let Reply::Tool(value) = result? else {
                    panic!()
                };
                Ok((value, shown))
            };
            let link = |hint: &str| {
                script.send(json!(true)).unwrap();
                let tool: Tool = serde_json::from_value(
                    json!({"name":"t3_environment_link","arguments":{"hint":hint}}),
                )
                .unwrap();
                tool.run(caller, key, "test", Some(&socket)).unwrap();
                assert!(reviews.recv().unwrap().get("PeerLink").is_some());
            };
            let save = |enabled: bool, preferences: &[(&str, Preference)]| {
                let mut settings = Settings {
                    enabled,
                    ..Settings::default()
                };
                for (id, preference) in preferences {
                    settings.environments.insert((*id).into(), *preference);
                }
                settings
                    .save(profile, &Settings::read(profile).unwrap())
                    .unwrap();
            };
            let choices = |shown: &Value| -> Vec<String> {
                shown["PeerDestination"]["choices"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|choice| choice.as_str().unwrap().to_owned())
                    .collect()
            };
            let destination = |shown: &Value| -> String {
                shown["PeerHandoff"]["destination"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            link("office");
            link("studio");

            // The idle server is recommended first. Choosing it sends the copy there.
            save(true, &[]);
            let (copied, shown) = call(json!({}), &[json!(0), json!(true)]).unwrap();
            assert_eq!(copied["state"], "proposed");
            assert_eq!(copied["environmentId"], STUDIO);
            let offered = choices(&shown[0]);
            assert_eq!(offered.len(), 2);
            assert!(offered[0].starts_with("Recommended · studio · 0 running · Normal"));
            assert!(offered[0].contains(STUDIO));
            assert!(offered[1].starts_with("office · 2 running · Normal"));
            let review = destination(&shown[1]);
            assert!(review.contains(STUDIO) && review.contains(PROJECT));
            assert!(
                review.contains("Chosen by load balancing. It has the fewest running threads.")
            );
            assert!(review.contains("office  2 running · Normal"));
            assert_eq!(imports.try_iter().collect::<Vec<_>>(), [STUDIO]);

            // Prefer outranks load. Declining the picker sends nothing.
            save(true, &[(OFFICE, Preference::Prefer)]);
            let (declined, shown) = call(json!({}), &[json!(false)]).unwrap();
            assert_eq!(declined["status"], "declined");
            assert!(choices(&shown[0])[0].starts_with("Recommended · office · 2 running · Prefer"));

            // Never is not contacted or offered. One remaining server needs no picker.
            save(true, &[(STUDIO, Preference::Never)]);
            let (declined, shown) = call(json!({}), &[json!(false)]).unwrap();
            assert_eq!(declined["environmentId"], OFFICE);
            let review = destination(&shown[0]);
            assert!(review.contains("It is the only computer that can take it."));
            assert!(review.contains("studio  Never chosen automatically"));

            // An explicit choice is kept, also for a server set to Never.
            let (declined, shown) = call(json!({"environmentId":STUDIO}), &[json!(false)]).unwrap();
            assert_eq!(declined["environmentId"], STUDIO);
            assert!(!destination(&shown[0]).contains("load balancing"));

            // An unconfirmed copy stops there and is never sent to the next server.
            save(true, &[]);
            let lost = call(json!({}), &[json!(0), json!(true)]).unwrap_err();
            assert!(lost.contains("could not confirm"));
            assert_eq!(imports.try_iter().collect::<Vec<_>>(), [STUDIO]);

            // Turned off, the user picks from the linked servers as before.
            save(false, &[]);
            let (declined, shown) = call(json!({}), &[json!(false)]).unwrap();
            assert_eq!(declined["status"], "declined");
            assert!(
                choices(&shown[0])
                    .iter()
                    .all(|c| !c.contains("Recommended"))
            );
            drop(window.feed());
            reviewer.join().unwrap();
        },
    );
    office_worker.join().unwrap();
    studio_worker.join().unwrap();
}

fn draft_server(
    id: &'static str,
    busy: u64,
    draft: bool,
    count: usize,
    source: Arc<OnceLock<String>>,
) -> (String, thread::JoinHandle<()>) {
    mock(count, move |_, path, _, body| {
        if path == "/.well-known/t3/environment" {
            return (
                200,
                String::new(),
                json!({"environmentId":id,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        let rpc: Value = serde_json::from_str(body).unwrap();
        let args = &rpc["params"]["arguments"];
        assert_eq!(args["environmentId"], id);
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => {
                let mut env = json!({"environmentId":id,"label":id,
                    "handoff":{"sourceEnvironmentId":source.get().unwrap(),"projectId":PROJECT}});
                if draft {
                    env["handoffContinuation"] = json!("draft");
                }
                env
            }
            "t3_thread_list" => {
                assert!(draft, "unsupported server load should not be queried");
                json!({"projectId":PROJECT,"threads":[],"nextCursor":null,"total":busy})
            }
            _ => panic!("unexpected peer operation"),
        };
        (
            200,
            String::new(),
            json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result}})
                .to_string(),
        )
    })
}

#[test]
fn balancing_skips_servers_without_draft_support_when_sending_a_continuation() {
    let source = Arc::new(OnceLock::<String>::new());
    // Link 3 + balanced environment read 2 (no thread list for unsupported server).
    let (office, office_worker) = draft_server(OFFICE, 0, false, 3 + 2, source.clone());
    // Link 3 + balanced env/load 4 + fresh env read 2.
    let (studio, studio_worker) = draft_server(STUDIO, 5, true, 3 + 4 + 2, source.clone());
    super::super::super::tests::with_history(
        InteractionMode::Default,
        true,
        |root, project| {
            signed_peer(root, project, "office", &office);
            signed_peer(root, project, "studio", &studio);
            source
                .set(format!(
                    "orbit-{}",
                    crate::identity::project(root, project).unwrap()
                ))
                .unwrap();
        },
        |window, caller, key, profile| {
            let (socket, _provider) = UnixStream::pair().unwrap();
            let (script, answers) = mpsc::channel::<Value>();
            let (record, reviews) = mpsc::channel::<Value>();
            let feed = window.feed();
            let desktop = window.clone();
            let reviewer = thread::spawn(move || {
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool { id, action, .. } = event else {
                        continue;
                    };
                    record.send(serde_json::to_value(&action).unwrap()).unwrap();
                    desktop.answer_desktop_tool(id, Ok(answers.recv().unwrap()));
                }
            });
            let link = |hint: &str| {
                script.send(json!(true)).unwrap();
                let tool: Tool = serde_json::from_value(
                    json!({"name":"t3_environment_link","arguments":{"hint":hint}}),
                )
                .unwrap();
                tool.run(caller, key, "test", Some(&socket)).unwrap();
                assert!(reviews.recv().unwrap().get("PeerLink").is_some());
            };
            link("office");
            link("studio");
            let settings = Settings {
                enabled: true,
                ..Settings::default()
            };
            settings
                .save(profile, &Settings::read(profile).unwrap())
                .unwrap();
            script.send(json!(false)).unwrap();
            let tool: Tool = serde_json::from_value(json!({
                "name":"t3_thread_handoff",
                "arguments":{"continuationPrompt":"Continue this work."}
            }))
            .unwrap();
            let Reply::Tool(declined) = tool.run(caller, key, "test", Some(&socket)).unwrap()
            else {
                panic!()
            };
            let shown = reviews.recv().unwrap();
            assert_eq!(declined["environmentId"], STUDIO);
            let review = shown["PeerHandoff"]["destination"].as_str().unwrap();
            assert!(review.contains("It is the only computer that can take it."));
            assert!(review.contains("office  Does not support this handoff"));
            drop(window.feed());
            reviewer.join().unwrap();
        },
    );
    office_worker.join().unwrap();
    studio_worker.join().unwrap();
}
