//! Runs against a separately launched, disposable T3 server. See ../README.md.
use std::{
    env,
    process::ExitCode,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use t3_client::{Command, Connection, Decision, Event, ModelSelection, Shell, Thread};

fn main() -> ExitCode {
    match probe() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("T3 probe failed. {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Turn,
    Question,
    Changes,
    Files,
    Terminal,
    Approval,
    Interrupt,
}

fn probe() -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = env::var("T3_NATIVE_ENDPOINT").map_err(|_| "Set T3_NATIVE_ENDPOINT.")?;
    let target = env::var("T3_NATIVE_THREAD_ID").ok();
    let project = env::var("T3_NATIVE_REPLAY_PROJECT_ID").ok();
    let readiness = env::var("T3_NATIVE_REPLAY_READY").as_deref() == Ok("1");
    let image = env::var("T3_NATIVE_REPLAY_IMAGE").as_deref() == Ok("1");
    if target.is_some() && project.is_some() {
        return Err("Select either an existing thread or a disposable replay project.".into());
    }
    let action = match env::var("T3_NATIVE_REPLAY_ACTION").as_deref() {
        Err(_) | Ok("turn") => Action::Turn,
        Ok("approval") => Action::Approval,
        Ok("question") => Action::Question,
        Ok("changes") => Action::Changes,
        Ok("files") => Action::Files,
        Ok("terminal")
            if project.is_some()
                && endpoint
                    .strip_prefix("http://127.0.0.1:")
                    .is_some_and(|s| s.parse::<u16>().is_ok()) =>
        {
            Action::Terminal
        }
        Ok("interrupt") => Action::Interrupt,
        _ => return Err("Unknown T3_NATIVE_REPLAY_ACTION.".into()),
    };
    let client = match (
        env::var("T3_NATIVE_TOKEN"),
        env::var("T3_NATIVE_PAIRING_CODE"),
    ) {
        (Ok(token), Err(_)) => Connection::connect(&endpoint, &token)?,
        (Err(_), Ok(code)) => Connection::pair(&endpoint, &code)?,
        _ => return Err("Set either T3_NATIVE_TOKEN or T3_NATIVE_PAIRING_CODE.".into()),
    };
    let model = match action {
        Action::Turn | Action::Changes | Action::Files | Action::Terminal => "multi-turn",
        Action::Question => "question",
        Action::Approval | Action::Interrupt => "approval",
    };
    let (tx, rx) = mpsc::sync_channel(1);
    let events = client.events().clone();
    thread::spawn(move || {
        while let Ok(event) = events.recv_blocking() {
            if tx.send(event).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut shell = Shell::default();
    let mut started = false;
    let mut selected = None;
    let mut detail: Option<Thread> = None;
    let mut sent = false;
    let mut accepted = false;
    // The disposable test driver owns the fixture. Never use a path from the
    // server to read or write a file on the machine running this client.
    let edit_fixture =
        action == Action::Changes && env::var("T3_NATIVE_REPLAY_EDIT").as_deref() == Ok("1");
    let mut recorded_edit = false;
    let mut terminal = None;
    let mut terminal_text = String::new();
    let mut waiting_for_shell = None;
    let mut written = false;
    let mut reattaching = false;
    let mut closing = false;
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("Replay timed out.")?;
        let event = rx.recv_timeout(remaining)?;
        match event {
            Event::Config(config) => {
                if action == Action::Terminal && !config.can_use_terminal {
                    return Err(
                        "The disposable server must grant both terminal permissions.".into(),
                    );
                }
                println!(
                    "Protocol 2 connected. {} provider instances.",
                    config.providers.len()
                );
                if project.is_some()
                    && !(config.can_operate
                        && config.providers.iter().any(|p| {
                            p.instance_id == "devReplay"
                                && p.driver == "acpRegistry"
                                && p.enabled
                                && p.installed
                                && p.models.iter().any(|m| m.slug == model)
                        }))
                {
                    return Err(
                        "A writable dev server with the requested devReplay model is required."
                            .into(),
                    );
                }
                if readiness {
                    // The descriptor answers before a newly bootstrapped
                    // environment has necessarily finished provider discovery.
                    return Ok(());
                }
            }
            Event::Shell(view) => {
                shell = view;
                if !started {
                    println!(
                        "Shell received. {} projects, {} active threads.",
                        shell.projects.len(),
                        shell.threads.len()
                    );
                    started = true;
                    if let Some(id) = target.as_ref() {
                        client.send(Command::Open(id.clone()))?;
                        selected = Some(id.clone());
                    } else if let Some(project_id) = project.as_ref() {
                        client.send(Command::Launch {
                            images: if image {
                                use base64::prelude::{BASE64_STANDARD,Engine as _};
                                let png=BASE64_STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=")?;
                                vec![t3_client::UploadImage::new("probe.png",png)?]
                            } else {Vec::new()},
                            plan:env::var("T3_NATIVE_REPLAY_PLAN").as_deref()==Ok("1"),
                            project_id: project_id.clone(),
                            title: format!("Native probe ({model})"),
                            workspace: if env::var("T3_NATIVE_REPLAY_WORKTREE").as_deref()
                                == Ok("1")
                            {
                                t3_client::Workspace::Worktree
                            } else {
                                t3_client::Workspace::Root
                            },
                            model_selection: ModelSelection::new("devReplay", model),
                            text: "Start the recorded turn.".to_owned(),
                        })?;
                    } else {
                        return Ok(());
                    }
                }
            }
            Event::Launched(id) => {
                println!("Replay thread launched.");
                client.send(Command::Open(id.clone()))?;
                selected = Some(id);
            }
            Event::Thread(view) if selected.as_ref() == Some(&view.id) => {
                if target.is_some() {
                    println!(
                        "Thread received. {} messages, {} open approvals.",
                        view.messages.len(),
                        view.approvals.len()
                    );
                    return Ok(());
                }
                detail = Some(view);
            }
            Event::Thread(_) => {}
            Event::Models(_) => return Err("Unexpected catalog update.".into()),
            Event::Archive(_) => return Err("Unexpected archive update.".into()),
            Event::Issues { .. } | Event::IssueChange { .. } => {
                return Err("Unexpected issue response.".into());
            }
            Event::Copied(_) | Event::CopyReview(_) => {
                return Err("Unexpected thread copy response.".into());
            }
            Event::GitStatus { .. } | Event::Refs { .. } | Event::Committed { .. } => {
                return Err("Unexpected Git update.".into());
            }
            Event::Terminal(update) => {
                use t3_client::terminal::{Change, Command as Pty};
                if action != Action::Terminal || Some(&update.target) != terminal.as_ref() {
                    return Err("Unexpected terminal session.".into());
                }
                let target = update.target;
                match update.event {
                    Change::Snapshot {
                        status,
                        pid: Some(pid),
                        history,
                        ..
                    } if status == "running" => {
                        if reattaching {
                            if !history.contains("globe-output-42") {
                                return Err("Missing command output after reattach.".into());
                            }
                            closing = true;
                            client.send(Command::Terminal(Pty::Close(target.clone())))?;
                        } else if !written {
                            // A running PID is available as soon as node-pty
                            // forks. Wait for shell output before typing.
                            waiting_for_shell = Some(pid);
                            terminal_text = history;
                            client.send(Command::Terminal(Pty::Resize {
                                target: target.clone(),
                                cols: 101,
                                rows: 31,
                            }))?;
                        }
                    }
                    Change::Output(data) if !reattaching => {
                        terminal_text.push_str(&data);
                        if terminal_text.contains("globe-output-42") {
                            reattaching = true;
                            client.send(Command::Terminal(Pty::Detach(target.clone())))?;
                            client.send(Command::Terminal(Pty::Attach {
                                target: target.clone(),
                                resume: true,
                                cols: 101,
                                rows: 31,
                            }))?;
                        }
                    }
                    Change::Failed(e) => return Err(e.into()),
                    Change::Closed if closing => {
                        println!(
                            "Verified a server PTY, keyboard input, output, reattach history and explicit close."
                        );
                        return Ok(());
                    }
                    Change::Closed if !closing => {
                        return Err(format!("Server closed the terminal (input sent {written}, reattaching {reattaching}).").into());
                    }
                    Change::Exited(exit) if !closing => {
                        return Err(format!("Server shell exited ({exit:?}, {} bytes received, input sent {written}, reattaching {reattaching}).", terminal_text.len()).into());
                    }
                    Change::Snapshot { status, exit, .. }
                        if status == "exited" || status == "error" =>
                    {
                        return Err(
                            format!("Server shell failed on attach ({status}, {exit:?}).").into(),
                        );
                    }
                    _ => {}
                }
                if !terminal_text.is_empty()
                    && let Some(pid) = waiting_for_shell.take()
                {
                    written = true;
                    client.send(Command::Terminal(Pty::Write {
                        target,
                        pid,
                        data: "printf 'globe-output-%s\\n' \"$((41+1))\"\r".into(),
                    }))?;
                }
            }
            Event::FileSaved { .. } => return Err("Unexpected file save.".into()),
            Event::Files { request, result } => {
                if action != Action::Files || selected.as_ref() != Some(&request.checkout.thread_id)
                {
                    return Err("Unexpected file response.".into());
                }
                match &*result? {
                    t3_client::Files::List { paths, .. }
                        if paths.iter().any(|p| p == "README.md") =>
                    {
                        client.send(Command::Files(t3_client::FileRequest {
                            checkout: request.checkout,
                            operation: t3_client::Read::Open("README.md".into()),
                        }))?;
                    }
                    t3_client::Files::Text(file)
                        if file.path == "README.md" && file.contents().starts_with('#') =>
                    {
                        println!("Verified the server's text preview, {} bytes.", file.bytes);
                        return Ok(());
                    }
                    _ => return Err("Expected the text fixture in the project.".into()),
                }
            }
            Event::Diff { request, result } => {
                let body = result?;
                if action != Action::Changes
                    || selected.as_ref() != Some(&request.thread_id)
                    || request.from_turn_count != u64::from(edit_fixture)
                    || request.to_turn_count != 1 + u64::from(edit_fixture)
                {
                    return Err("Unexpected diff response.".into());
                }
                if edit_fixture
                    && !(body.diff.contains("README.md")
                        && body
                            .diff
                            .lines()
                            .any(|line| line == "+Globe checkpoint proof"))
                {
                    return Err("The server did not return the fixture edit.".into());
                }
                if edit_fixture {
                    // The desktop check must open this exact checkpoint even
                    // if the server lists another thread first.
                    println!("Fixture thread {}", request.thread_id);
                }
                println!(
                    "Checkpoint diff received. {} bytes in the root patch, {} tracked repositories.",
                    body.diff.len(),
                    body.repositories.len()
                );
                return Ok(());
            }
            Event::Accepted { thread_id } if selected.as_ref() == Some(&thread_id) => {
                println!("Server accepted the command.");
                accepted = true;
            }
            Event::Accepted { .. } => return Err("Unexpected command response.".into()),
            Event::Error(error) | Event::Disconnected(error) | Event::ThreadEnded { error, .. } => {
                return Err(error.into());
            }
        }
        let Some(thread) = detail.as_ref() else {
            continue;
        };
        let Some(row) = shell.threads.iter().find(|row| row.id == thread.id) else {
            continue;
        };
        if project.as_ref() != Some(&row.project_id)
            || row.model_selection.instance_id != "devReplay"
            || row.model_selection.model != model
        {
            return Err("The server did not select the replay project and model.".into());
        }
        if image
            && let Some(user) = thread.messages.iter().find(|m| m.role == "user")
            && !user.attachments.iter().any(|att| {
                att.kind == "image"
                    && att.name == "probe.png"
                    && att.mime_type == "image/png"
                    && !att.id.is_empty()
            })
        {
            return Err("Uploaded attachment was missing from the user message.".into());
        }
        if row.status == "failed" {
            return Err("The replay turn failed.".into());
        }
        let users = thread.messages.iter().filter(|m| m.role == "user").count();
        let finished = thread
            .messages
            .iter()
            .filter(|m| m.role == "assistant" && !m.streaming && !m.text.is_empty())
            .count();
        if edit_fixture
            && !recorded_edit
            && row.status == "completed"
            && finished > 0
            && thread.reviewable_turns().contains(&1)
        {
            use std::io::Write;
            println!("Ready for fixture edit.");
            std::io::stdout().flush()?;
            let mut confirmation = String::new();
            std::io::stdin().read_line(&mut confirmation)?;
            if confirmation.trim() != "edited" {
                return Err("The fixture driver did not confirm the local edit.".into());
            }
            client.send(Command::Send {
                images: Vec::new(),
                steer: None,
                thread: row.clone(),
                model_selection: None,
                text: "Record the second checkpoint.".to_owned(),
            })?;
            recorded_edit = true;
            continue;
        }
        if !sent {
            let thread_id = thread.id.clone();
            let command = match action {
                Action::Terminal if row.status == "completed" => {
                    use t3_client::terminal::{Command as Pty, Target};
                    let target =
                        Target::new(shell.checkout(&thread_id).ok_or("Missing checkout.")?);
                    terminal = Some(target.clone());
                    Command::Terminal(Pty::Attach {
                        target,
                        resume: false,
                        cols: 90,
                        rows: 24,
                    })
                }
                Action::Files if row.status == "completed" => {
                    Command::Files(t3_client::FileRequest {
                        checkout: shell.checkout(&thread_id).ok_or("Missing checkout.")?,
                        operation: t3_client::Read::Search("README".into()),
                    })
                }
                Action::Changes
                    if row.status == "completed"
                        && thread
                            .reviewable_turns()
                            .contains(&(1 + u64::from(edit_fixture))) =>
                {
                    if thread.activity.is_empty() {
                        return Err("The replay has no projected activity.".into());
                    }
                    println!(
                        "{} public work items. Reading the checkpoint.",
                        thread.activity.len()
                    );
                    Command::Diff(t3_client::DiffRequest {
                        request_id: uuid::Uuid::new_v4(),
                        thread_id,
                        from_turn_count: u64::from(edit_fixture),
                        to_turn_count: 1 + u64::from(edit_fixture),
                        ignore_whitespace: false,
                    })
                }
                Action::Turn if row.status == "completed" && finished > 0 => {
                    println!("First replay response received.");
                    Command::Send {
                        images: Vec::new(),
                        steer: None,
                        thread: row.clone(),
                        model_selection: Some(row.model_selection.clone()),
                        text: "Continue the recording.".to_owned(),
                    }
                }
                Action::Question if !thread.questions.is_empty() => {
                    let request = thread.questions[0].clone();
                    let mut drafts = std::collections::BTreeMap::new();
                    for q in &request.questions {
                        let selected = q
                            .options
                            .first()
                            .map(|o| vec![o.value().to_owned()])
                            .unwrap_or_default();
                        let text = selected.is_empty().then(|| "Replay answer".to_owned());
                        drafts.insert(q.id.clone(), t3_client::DraftAnswer { selected, text });
                    }
                    println!("Answering a live question.");
                    Command::Answer {
                        thread_id,
                        request,
                        drafts,
                    }
                }
                Action::Approval if !thread.approvals.is_empty() => {
                    println!("Answering the replay approval.");
                    Command::Respond {
                        thread_id,
                        request_id: thread.approvals[0].id.clone(),
                        decision: Decision::Decline,
                    }
                }
                Action::Interrupt if !thread.approvals.is_empty() => {
                    let Some(run_id) = row.active_run_id.clone() else {
                        continue;
                    };
                    println!("Interrupting the replay run.");
                    Command::Interrupt { thread_id, run_id }
                }
                _ => continue,
            };
            client.send(command)?;
            sent = true;
        } else if accepted
            && match action {
                Action::Turn => users >= 2 && finished >= 2 && row.status == "completed",
                Action::Changes | Action::Files | Action::Terminal => false,
                Action::Question => thread.questions.is_empty() && row.status == "completed",
                Action::Approval => thread.approvals.is_empty() && row.active_run_id.is_none(),
                Action::Interrupt => {
                    matches!(row.status.as_str(), "interrupted" | "cancelled")
                        && row.active_run_id.is_none()
                }
            }
        {
            println!(
                "Replay verified. {} messages, {} final assistant messages.",
                thread.messages.len(),
                finished
            );
            return Ok(());
        }
    }
}
