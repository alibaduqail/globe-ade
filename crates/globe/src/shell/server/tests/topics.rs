use super::super::fixture::{Fixture, config, listing};
use globe_core::thread_group::{GroupIcon, ThreadGroup};
use gpui::{Modifiers, MouseButton, TestAppContext};
use std::sync::Arc;
use t3_client::{Command, Event, ThreadChange};

fn with_topic(group: &ThreadGroup) -> t3_client::Shell {
    let mut shell = listing("main");
    for id in ["one", "two"] {
        let mut member = (*shell.threads[0]).clone();
        member.id = id.into();
        member.title = format!("Member {id}");
        member.placement.group = Some(group.clone());
        shell.threads.push(Arc::new(member));
    }
    shell
}

#[gpui::test]
fn connected_topics_require_current_access_and_unchanged_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.threads.rename = true;
    f.event(Event::Config(access.clone()));
    f.click("remote-thread-actions");
    f.assert_visible("remote-rename");
    assert!(f.w.debug_bounds("remote-create-topic").is_none());
    f.click("remote-thread-cancel");

    access.threads.show_groups = true;
    access.threads.grouping = true;
    f.event(Event::Config(access.clone()));
    f.click("remote-thread-actions");
    f.click("remote-topic-name");
    f.replace("Release");
    access.threads.grouping = false;
    f.event(Event::Config(access.clone()));
    assert!(f.w.debug_bounds("remote-create-topic").is_none());
    f.w.simulate_keystrokes("enter");
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    f.click("remote-thread-cancel");

    access.threads.grouping = true;
    f.event(Event::Config(access.clone()));
    f.click("remote-thread-actions");
    f.assert_visible("remote-create-topic");
    let mut shell = listing("main");
    Arc::make_mut(&mut shell.threads[0]).placement.group = Some(ThreadGroup {
        id: "current".into(),
        name: "Design review".into(),
        icon: None,
    });
    f.event(Event::Shell(shell.clone()));
    assert!(f.w.debug_bounds("remote-create-topic").is_none());
    assert!(f.w.debug_bounds("remote-leave-topic").is_none());
    f.click("remote-thread-cancel");
    f.click("remote-thread-actions");
    f.assert_visible("remote-leave-topic");
    access.can_operate = false;
    access.threads.grouping = false;
    f.event(Event::Config(access.clone()));
    assert!(f.w.debug_bounds("remote-leave-topic").is_none());
    f.click("remote-thread-cancel");
    assert!(f.w.debug_bounds("remote-thread-actions").is_none());
    f.assert_visible("connected-topic-0");
    f.replace("DESIGN");
    f.assert_visible("connected-thread-0");
    f.event(Event::Shell(listing("main")));
    assert!(f.w.debug_bounds("connected-thread-0").is_none());
    f.replace("main");
    f.assert_visible("connected-thread-0");
    assert!(f.w.debug_bounds("connected-topic-0").is_none());
    f.event(Event::Shell(shell));
    f.assert_visible("connected-topic-0");
    f.replace("DESIGN");
    // The server keeps memberships while the preference is off. The same
    // shell snapshot should reappear when the preference comes back.
    access.threads.show_groups = false;
    f.event(Event::Config(access.clone()));
    assert!(f.w.debug_bounds("connected-thread-0").is_none());
    f.replace("Thread");
    f.assert_visible("connected-thread-0");
    assert!(f.w.debug_bounds("connected-topic-0").is_none());
    access.threads.show_groups = true;
    f.event(Event::Config(access));
    f.assert_visible("connected-topic-0");
    f.replace("missing");
    assert!(f.w.debug_bounds("connected-thread-0").is_none());
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn connected_topics_join_only_the_visible_choice_and_preserve_its_icon(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.threads.show_groups = true;
    access.threads.grouping = true;
    access.threads.rename = true;
    f.event(Event::Config(access));
    let mut group = ThreadGroup {
        id: "release".into(),
        name: "Release".into(),
        icon: Some(GroupIcon::Emoji {
            emoji: "🚀".into()
        }),
    };
    let mut shell = with_topic(&group);
    let mut archived = (*shell.threads[1]).clone();
    archived.id = "archived".into();
    archived.placement.archived_at = Some("2026-07-08T20:00:00Z".into());
    archived.placement.group = Some(ThreadGroup {
        id: "archived-topic".into(),
        name: "Archive only".into(),
        icon: None,
    });
    shell.threads.push(Arc::new(archived));
    f.event(Event::Shell(shell));
    f.click("remote-thread-actions");
    f.assert_visible("remote-join-topic-0");
    assert!(f.w.debug_bounds("remote-join-topic-1").is_none());

    let at = f.w.debug_bounds("remote-join-topic-0").unwrap().center();
    f.w.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    group.id = "another-release".into();
    f.event(Event::Shell(with_topic(&group)));
    f.w.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    f.event(Event::Shell(listing("main")));
    assert!(f.w.debug_bounds("remote-join-topic-0").is_none());
    f.event(Event::Shell(with_topic(&group)));
    f.click("remote-join-topic-0");
    assert!(matches!(f.commands.try_recv(),
        Ok(Command::Manage { thread, change: ThreadChange::SetGroup(Some(chosen)) })
            if thread.id == "thread" && thread.placement.group.is_none() && chosen == group));
    f.click("remote-join-topic-0");
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn paired_topic_snooze_tracks_the_selected_project_and_reverses(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.threads.show_groups = true;
    access.threads.grouping = true;
    access.threads.snooze = true;
    let group = ThreadGroup {
        id: "qa".into(),
        name: "QA".into(),
        icon: None,
    };
    let mut shell = with_topic(&group);
    Arc::make_mut(&mut shell.threads[0]).placement.group = Some(group);
    Arc::make_mut(&mut shell.threads[2]).project_id = "elsewhere".into();
    f.event(Event::Config(access.clone()));
    f.event(Event::Shell(shell.clone()));
    f.click("remote-thread-actions");
    assert!(f.w.debug_bounds("remote-snooze-topic").is_none());
    f.click("remote-thread-cancel");
    access.threads.topic_snooze = true;
    f.event(Event::Config(access));
    f.click("remote-thread-actions");
    f.click("remote-snooze-topic");
    let Ok(Command::Manage {
        change:
            ThreadChange::SnoozeTopic {
                until: Some(until),
                members,
            },
        ..
    }) = f.commands.try_recv()
    else {
        panic!("expected a timed topic snooze")
    };
    assert_eq!(members, ["one", "thread"]);
    for t in &mut shell.threads[..2] {
        Arc::make_mut(t).placement.snoozed_until = Some(until.clone());
    }
    f.event(Event::Shell(shell));
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    f.click("remote-thread-actions");
    f.click("remote-snooze-topic");
    assert!(matches!(f.commands.try_recv(),Ok(Command::Manage {
        change:ThreadChange::SnoozeTopic {until:None,members:again}, ..
    }) if again==members));
}

#[gpui::test]
fn connected_topics_create_and_leave_using_the_reviewed_membership(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.threads.show_groups = true;
    access.threads.grouping = true;
    f.event(Event::Config(access));
    f.click("remote-thread-actions");
    f.replace(&"x".repeat(81));
    f.click("remote-create-topic");
    assert!(f.commands.is_empty());
    f.replace("  Release notes  ");
    f.w.simulate_keystrokes("enter");
    f.w.run_until_parked();
    let Ok(Command::Manage {
        thread,
        change: ThreadChange::SetGroup(Some(group)),
    }) = f.commands.try_recv()
    else {
        panic!("expected a new topic");
    };
    assert_eq!(thread.id, "thread");
    assert!(thread.placement.group.is_none());
    assert_eq!(group.name, "Release notes");
    assert!(uuid::Uuid::parse_str(&group.id).is_ok());
    assert!(group.icon.is_none());
    let mut shell = listing("main");
    Arc::make_mut(&mut shell.threads[0]).placement.group = Some(group.clone());
    f.event(Event::Shell(shell));
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });

    f.assert_visible("connected-topic-0");
    f.click("remote-thread-actions");
    assert!(f.w.debug_bounds("remote-create-topic").is_none());
    f.click("remote-leave-topic");
    assert!(matches!(f.commands.try_recv(),
        Ok(Command::Manage { thread, change: ThreadChange::SetGroup(None) })
            if thread.id == "thread" && thread.placement.group.as_ref() == Some(&group)));
    f.event(Event::Shell(listing("main")));
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    assert!(f.w.debug_bounds("connected-topic-0").is_none());
    assert!(f.commands.is_empty());
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
    });
}
