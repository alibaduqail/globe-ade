use super::super::fixture::{Fixture, config, listing};
use globe_core::git::issues::{
    State,
    browse::{Items, Page, Request as Read, Summary},
    remote::{Edit, Reply, Request},
};
use gpui::{Modifiers, MouseButton, TestAppContext};
use std::sync::Arc;
use t3_client::{Command, Config, Error, Event};
use uuid::Uuid;

const REVIEW: &str = "e28fc060-6556-45e7-b96a-78c3ed9ecf01";

fn access(edit: bool) -> Config {
    let mut grant = config(false);
    grant.can_operate = false;
    grant.can_read_issues = true;
    grant.can_edit_issues = edit;
    grant
}

fn read(f: &Fixture<'_>) -> (Uuid, Read) {
    let Command::Issues { request_id, query } = f.commands.try_recv().unwrap() else {
        panic!("expected an issue read")
    };
    assert_eq!(query.project_id, "project");
    assert_eq!(query.page, 1);
    (request_id, query.request)
}

fn loaded(request_id: Uuid, items: Items) -> Event {
    Event::Issues {
        request_id,
        result: Ok(Arc::new(Page {
            project_id: "project".into(),
            page: 1,
            items,
            more: false,
        })),
    }
}

fn row(state: State) -> Summary {
    Summary {
        number: 7,
        title: "Lost draft".into(),
        state,
        author: None,
        comment_count: 0,
    }
}

fn detail(state: State) -> Items {
    Items::Read {
        issue: row(state),
        body: String::new(),
        comments_unavailable: false,
        comments: vec![],
    }
}

fn open(cx: &mut TestAppContext) -> Fixture<'_> {
    let mut f = Fixture::new(cx, false);
    f.w.simulate_accessibility_activation();
    f.event(Event::Config(access(true)));
    f.click("remote-issues");
    let (list, _) = read(&f);
    f.event(loaded(list, Items::List(vec![row(State::Open)])));
    f.click("remote-issue-0");
    let (id, _) = read(&f);
    f.event(loaded(id, detail(State::Open)));
    f
}

fn sent(f: &Fixture<'_>, expected: Request) -> Uuid {
    let Command::IssueChange {
        request_id,
        request,
    } = f.commands.try_recv().unwrap()
    else {
        panic!("expected an issue change")
    };
    assert_eq!(request, expected);
    assert!(f.commands.is_empty());
    request_id
}

fn review(f: &Fixture<'_>, change: &Edit) -> Uuid {
    sent(
        f,
        Request::Review {
            project_id: "project".into(),
            change: change.clone(),
        },
    )
}

fn reviewed(request_id: Uuid, change: Edit) -> Event {
    Event::IssueChange {
        request_id,
        result: Ok(Arc::new(Reply::Review {
            review_id: REVIEW.into(),
            repository: "github.com/example/project".into(),
            viewer: "reviewer".into(),
            current_title: (!matches!(change, Edit::Create { .. })).then(|| "Lost draft".into()),
            change,
        })),
    }
}

fn publish(f: &mut Fixture<'_>) -> Uuid {
    let at = f.w.debug_bounds("remote-issue-publish").unwrap().center();
    f.click("remote-issue-publish");
    f.w.simulate_click(at, Modifiers::default());
    f.w.run_until_parked();
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    sent(
        f,
        Request::Publish {
            project_id: "project".into(),
            review_id: REVIEW.into(),
        },
    )
}

#[gpui::test]
fn connected_issues_publish_only_the_change_reviewed_by_the_user(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.click("remote-issue-retitle");
    f.replace("Restore draft on resume");
    f.click("remote-issue-review");
    let change = Edit::Retitle {
        number: 7,
        title: "Restore draft on resume".into(),
    };
    let id = review(&f, &change);
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    f.event(reviewed(id, change));
    let tree = f.w.update(|w, _| w.debug_a11y_tree_json().unwrap());
    for value in [
        "github.com/example/project",
        "reviewer",
        "#7",
        "Lost draft",
        "Restore draft on resume",
    ] {
        assert!(tree.contains(value), "missing {value}");
    }
    f.w.simulate_keystrokes("enter");
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    let request_id = publish(&mut f);
    f.event(Event::IssueChange {
        request_id,
        result: Ok(Arc::new(Reply::Published { number: 7 })),
    });
    let (_, query) = read(&f);
    assert!(matches!(query, Read::Read { number: 7 }));
    f.click("remote-issues-back");
    let (_, query) = read(&f);
    assert!(matches!(
        query,
        Read::List {
            state: Some(State::Open),
            ..
        }
    ));
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn connected_issues_discard_a_cancelled_or_mismatched_review(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.click("remote-issue-comment");
    f.click("remote-issue-review");
    assert!(f.commands.is_empty());
    let comment = Edit::Comment {
        number: 7,
        body: "Has this shipped?".into(),
    };
    f.replace("Has this shipped?");
    f.click("remote-issue-review");
    let cancelled = review(&f, &comment);
    f.click("remote-issue-cancel");
    f.click("remote-issues-back");
    f.click("remote-issue-new");
    f.replace("Save a copy");
    f.click("remote-issue-body");
    f.replace("Keep the original too.");
    f.click("remote-issue-review");
    let create = Edit::Create {
        title: "Save a copy".into(),
        body: "Keep the original too.".into(),
    };
    let id = review(&f, &create);
    f.event(reviewed(cancelled, comment));
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    f.event(reviewed(
        id,
        Edit::Create {
            title: "Wrong title".into(),
            body: "Keep the original too.".into(),
        },
    ));
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    f.click("remote-issue-review");
    let id = review(&f, &create);
    f.event(reviewed(id, create));
    let tree = f.w.update(|w, _| w.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("Save a copy") && tree.contains("Keep the original too."));
    f.click("remote-issue-back-edit");
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    f.click("remote-issue-cancel");
    assert!(f.commands.is_empty());
}

fn close_issue(f: &mut Fixture<'_>) {
    f.click("remote-issue-state");
    let close = Edit::SetState {
        number: 7,
        state: State::Closed,
    };
    let id = review(f, &close);
    f.event(reviewed(id, close));
    f.assert_visible("remote-issue-publish");
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn connected_issues_reopen_requires_a_fresh_review_of_the_closed_issue(cx: &mut TestAppContext) {
    let mut f = open(cx);
    close_issue(&mut f);
    let request_id = publish(&mut f);
    f.event(Event::IssueChange {
        request_id,
        result: Ok(Arc::new(Reply::Published { number: 7 })),
    });
    let (id, _) = read(&f);
    f.event(loaded(id, detail(State::Closed)));
    f.click("remote-issue-state");
    let reopen = Edit::SetState {
        number: 7,
        state: State::Open,
    };
    let id = review(&f, &reopen);
    f.event(reviewed(id, reopen));
    let tree = f.w.update(|w, _| w.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("Reopen issue #7"));
    f.click("remote-issue-cancel");
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn connected_issues_revoke_confirmation_on_navigation_or_loss_of_edit_access(
    cx: &mut TestAppContext,
) {
    let mut f = open(cx);
    close_issue(&mut f);
    f.click("server-picker");
    f.click("server-picker-close");
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    close_issue(&mut f);
    let at = f.w.debug_bounds("remote-issue-publish").unwrap().center();
    f.w.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    f.event(Event::Config(access(false)));
    f.w.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    f.w.run_until_parked();
    f.assert_visible("remote-issue-description");
    for id in [
        "remote-issue-publish",
        "remote-issue-retitle",
        "remote-issue-comment",
        "remote-issue-state",
    ] {
        assert!(f.w.debug_bounds(id).is_none());
    }
    f.event(Event::Config(access(true)));
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    close_issue(&mut f);
    f.click("back-to-local");
    f.w.simulate_keystrokes("secondary-shift-h");
    f.w.run_until_parked();
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    f.assert_visible("remote-issue-description");
    assert!(matches!(f.commands.try_recv(), Ok(Command::Close)));
    assert!(matches!(f.commands.try_recv(), Ok(Command::Open(_))));
    close_issue(&mut f);
    let mut shell = listing("main");
    Arc::make_mut(&mut shell.projects[0]).workspace_root = "/server/other".into();
    f.event(Event::Shell(shell));
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn connected_issues_warn_on_unknown_delivery_without_replaying(cx: &mut TestAppContext) {
    let mut f = open(cx);
    close_issue(&mut f);
    let request_id = publish(&mut f);
    f.event(Event::IssueChange {
        request_id,
        result: Err(Error::Uncertain),
    });
    f.assert_visible("server-delivery-uncertain");
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    assert!(f.commands.is_empty());
    f.click("dismiss-delivery-warning");
    close_issue(&mut f);
    let request_id = publish(&mut f);
    f.event(Event::Disconnected(Error::Closed));
    f.assert_visible("server-delivery-uncertain");
    f.event(Event::IssueChange {
        request_id,
        result: Ok(Arc::new(Reply::Published { number: 7 })),
    });
    assert!(f.w.debug_bounds("remote-issue-publish").is_none());
    assert!(f.commands.is_empty());
}
