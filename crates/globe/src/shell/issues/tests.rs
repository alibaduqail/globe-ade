use crate::{
    chat::tests::worktrees::{git, project},
    shell::tests::{click, setup},
};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use std::fs;

fn gitlab(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<super::Shell>,
    &mut VisualTestContext,
) {
    cx.executor().allow_parking();
    let scratch = tempfile::tempdir().unwrap();
    let base = scratch.path().canonicalize().unwrap();
    let folder = project(&base);
    git(
        &folder,
        &["remote", "add", "origin", "git@gitlab.com:acme/app.git"],
    );
    let program = base.join("glab");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir=${0%/*}
created() {
    title="Missing result"
    state=opened
    if test -e "$dir/edited"; then title="Missing item"; fi
    if test -e "$dir/closed"; then state=closed; fi
    printf '{"id":81,"iid":18,"title":"%s","description":"","web_url":"https://gitlab.com/acme/app/-/issues/18","state":"%s","created_at":"2026-07-02T08:00:00Z","updated_at":"2026-07-05T08:00:00Z"}' "$title" "$state"
}
issue='{"id":80,"iid":17,"title":"Search results","description":"Check filters","web_url":"https://gitlab.com/acme/app/-/issues/17","state":"opened","created_at":"2026-07-02T08:00:00Z","updated_at":"2026-07-05T08:00:00Z","author":{"username":"octo"},"labels":["bug"],"user_notes_count":0}'
case "$6 $2" in
  "GET projects/acme%2Fapp/issues?state=closed"*) echo '[]' ;;
  "GET projects/acme%2Fapp/issues?"*) echo "[$issue]" ;;
  "GET projects/acme%2Fapp/issues/17") echo "$issue" ;;
  "GET projects/acme%2Fapp/issues/17/closed_by?"*) echo '[{"iid":14,"title":"Correct search","web_url":"https://gitlab.com/acme/app/-/merge_requests/14","state":"opened"}]' ;;
  "GET projects/acme%2Fapp/issues/17/related_merge_requests?"*) echo '[]' ;;
  "GET projects/acme%2Fapp") echo '{"id":120,"path_with_namespace":"acme/app"}' ;;
  "GET user") echo '{"id":13,"username":"mona"}' ;;
  "POST projects/acme%2Fapp/issues/17/notes") cat > "$dir/submitted"; echo '{"id":1,"body":"Check filters again"}' ;;
  "POST projects/acme%2Fapp/issues") cat > "$dir/created"; created ;;
  "GET projects/acme%2Fapp/issues/18") created ;;
  "GET projects/acme%2Fapp/issues/18/"*) echo '[]' ;;
  "PUT projects/acme%2Fapp/issues/18")
      case "$(cat)" in
          '{"title":"Missing item"}') touch "$dir/edited" ;;
          '{"state_event":"close"}') touch "$dir/closed" ;;
          '{"state_event":"reopen"}') rm "$dir/closed" ;;
          *) exit 4 ;;
      esac
      created ;;
  *) exit 5 ;;
esac
"#,
    );
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(920.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.use_storage(base.join("support"), window, cx);
            s.preferences = Some(base.join("support/spaces.json"));
            s.open_folders(vec![folder], window, cx);
            s.issues.program = Some(program);
        });
    });
    w.run_until_parked();
    (scratch, shell, w)
}

#[gpui::test]
fn open_link_and_review_a_comment_without_publishing_the_draft(cx: &mut TestAppContext) {
    let (scratch, shell, w) = gitlab(cx);
    let base = scratch.path();
    let first = w.update(|window, cx| {
        let first = shell.read(cx).focused_chat(window, cx);
        first.update(cx, |chat, cx| chat.receive_partial_reply(window, cx));
        shell.update(cx, |s, cx| s.new_in_project(window, cx));
        first
    });
    w.run_until_parked();
    w.simulate_input("Second draft");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.split_with_current(first.entity_id(), window, cx)
        });
    });
    w.run_until_parked();
    click(w, "split-left");
    w.run_until_parked();
    let thread = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let chat = s.focused_chat(window, cx);
            assert_ne!(chat, first);
            let thread = s.engine.thread(chat.read(cx).id()).unwrap();
            s.show_issues(window, cx);
            thread
        })
    });
    w.run_until_parked();
    click(w, "issue-open-17");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-related-0").is_some());
    assert!(thread.read(|t| t.links().is_empty()));
    click(w, "issue-link");
    w.run_until_parked();
    assert!(thread.read(|t| {
        t.links()
            .iter()
            .any(|i| i.url == "https://gitlab.com/acme/app/-/issues/17")
    }));
    click(w, "issue-unlink");
    w.run_until_parked();
    assert!(thread.read(|t| t.links().is_empty()));
    click(w, "issues-back");
    click(w, "issue-query");
    w.simulate_input("#17");
    click(w, "issue-search");
    w.run_until_parked();
    click(w, "issue-comment");
    w.simulate_input("Check filters again");
    click(w, "issue-review");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-submit").is_some());
    assert!(!base.join("submitted").exists());
    click(w, "issue-back-edit");
    click(w, "issue-review");
    w.run_until_parked();
    assert!(!base.join("submitted").exists());
    click(w, "issue-submit");
    w.run_until_parked();
    assert_eq!(
        fs::read_to_string(base.join("submitted")).unwrap(),
        r#"{"body":"Check filters again"}"#
    );
    assert!(w.debug_bounds("issue-comment").is_some());
    click(w, "issues-back");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-open-17").is_some());
    assert!(w.debug_bounds("issue-comment").is_none());
}

#[gpui::test]
fn saved_filters_and_reviewed_changes_can_be_reversed(cx: &mut TestAppContext) {
    let (scratch, shell, w) = gitlab(cx);
    let base = scratch.path();
    w.simulate_resize(size(px(1320.), px(1080.)));
    w.update(|window, cx| shell.update(cx, |s, cx| s.show_issues(window, cx)));
    w.run_until_parked();
    click(w, "issue-closed");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-open-17").is_none());
    click(w, "issue-views");
    w.simulate_input("Resolved");
    click(w, "issue-save-view");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-view-0").is_some());
    click(w, "issue-reset");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-open-17").is_some());
    click(w, "issue-views");
    click(w, "issue-view-0");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-open-17").is_none());
    click(w, "issue-views");
    click(w, "issue-remove-view-0");
    assert!(w.debug_bounds("issue-keep-view").is_some());
    click(w, "issue-remove-view-0");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-view-0").is_none());

    click(w, "issue-new");
    w.simulate_input("Missing result");
    click(w, "issue-review");
    w.run_until_parked();
    assert!(!base.join("created").exists());
    click(w, "issue-submit");
    w.run_until_parked();
    let sent: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("created")).unwrap()).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"title":"Missing result","description":""})
    );
    click(w, "issue-edit");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Missing item");
    click(w, "issue-review");
    w.run_until_parked();
    assert!(!base.join("edited").exists());
    click(w, "issue-submit");
    w.run_until_parked();
    assert!(base.join("edited").exists());
    for closed in [true, false] {
        click(w, "issue-state");
        w.run_until_parked();
        assert_ne!(base.join("closed").exists(), closed);
        click(w, "issue-submit");
        w.run_until_parked();
        assert_eq!(base.join("closed").exists(), closed);
        assert!(w.debug_bounds("issues-error").is_none());
    }
}

#[gpui::test]
fn a_tracker_is_connected_used_and_removed_from_the_panel(cx: &mut TestAppContext) {
    let (scratch, shell, w) = gitlab(cx);
    let base = scratch.path();
    let program = base.canonicalize().unwrap().join("curl");
    // The same program stands in for the forge's own tool, which answers nothing here.
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir="${0%/*}"
test "$1" = -q
cat > "$dir/config"
issue='{"id":"i","identifier":"ENG-12","number":12,"title":"Search fails","description":"Steps","url":"https://linear.app/acme/issue/ENG-12/x","createdAt":"2026-09-14T14:00:00Z","updatedAt":"2026-09-15T14:00:00Z","state":{"name":"STATE","type":"KIND"},"team":{"key":"ENG"},"creator":null,"assignee":null,"labels":{"nodes":[]}}'
issue() { echo "$issue" | sed "s/STATE/$1/; s/KIND/$2/"; }
now() { if test -e "$dir/moved"; then issue Shipped completed; else issue Todo unstarted; fi; }
case "$(cat "$dir/config")" in
  *issueUpdate*) touch "$dir/moved"; printf '{"data":{"issueUpdate":{"success":true,"issue":%s}}}' "$(now)" ;;
  *"viewer {"*) printf '{"data":{"viewer":{"id":"me","displayName":"ada"},"organization":{"id":"o","urlKey":"acme"},"teams":{"nodes":[{"id":"t","key":"ENG"}]}}}' ;;
  *urlKey*) printf '{"data":{"organization":{"urlKey":"acme"}}}' ;;
  *"issues(first"*) printf '{"data":{"issues":{"nodes":[%s],"pageInfo":{"hasNextPage":false}}}}' "$(now)" ;;
  *"states(first"*) printf '{"data":{"issue":{"state":{"id":"a"},"team":{"states":{"nodes":[{"id":"b","name":"Shipped","type":"completed","position":1}]}}}}}' ;;
  *"comments(first"*) printf '{"data":{"issue":{"identifier":"ENG-12","comments":{"nodes":[],"pageInfo":{"hasNextPage":false}}}}}' ;;
  *"attachments(first"*) printf '{"data":{"issue":{"attachments":{"nodes":[],"pageInfo":{"hasNextPage":false}}}}}' ;;
  *) printf '{"data":{"issue":%s}}' "$(now)" ;;
esac
printf '\n200'
"#,
    );
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.issues.program = Some(program);
            s.show_issues(window, cx);
        });
    });
    w.run_until_parked();
    let saved = base.join("support/issue-trackers.json");
    click(w, "issue-tracker");
    click(w, "linear");
    w.simulate_input("eng");
    click(w, "tracker-token");
    w.simulate_input("example-token-123");
    assert!(!saved.exists());
    click(w, "tracker-connect");
    w.run_until_parked();
    assert!(saved.exists());
    assert!(
        !fs::read_to_string(&saved)
            .unwrap()
            .contains("example-token-123")
    );
    assert!(w.debug_bounds("tracker-form").is_none());
    assert!(w.debug_bounds("issue-open-12").is_some());

    click(w, "issue-query");
    w.simulate_input("ENG-12");
    click(w, "issue-search");
    w.run_until_parked();
    assert!(w.debug_bounds("issue-state").is_none());
    click(w, "issue-link");
    w.run_until_parked();
    let thread = w.update(|window, cx| {
        let s = shell.read(cx);
        let chat = s.focused_chat(window, cx);
        s.engine.thread(chat.read(cx).id()).unwrap()
    });
    assert!(thread.read(|t| {
        t.links()
            .iter()
            .any(|i| i.url == "https://linear.app/acme/issue/ENG-12")
    }));
    click(w, "issue-move-0");
    w.run_until_parked();
    assert!(!base.join("moved").exists());
    click(w, "issue-submit");
    w.run_until_parked();
    assert!(base.join("moved").exists());

    click(w, "issues-back");
    w.run_until_parked();
    click(w, "issue-tracker");
    click(w, "tracker-disconnect");
    assert!(fs::read_to_string(&saved).unwrap().contains("linear"));
    click(w, "tracker-disconnect");
    w.run_until_parked();
    assert!(!fs::read_to_string(&saved).unwrap().contains("linear"));
}

#[gpui::test]
fn a_tracker_on_your_own_server_is_chosen_and_its_address_typed_in(cx: &mut TestAppContext) {
    let (scratch, shell, w) = gitlab(cx);
    let base = scratch.path();
    let program = base.canonicalize().unwrap().join("curl");
    // Answers only at the address that was typed in.
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir="${0%/*}"
test "$1" = -q
cat > "$dir/config"
api='https://jira.example.com/jira/rest/api/2'
issue='{"id":"10012","key":"ENG-12","fields":{"summary":"Search fails","description":"h1. Steps","status":{"name":"To Do","statusCategory":{"key":"new"}},"project":{"key":"ENG"},"reporter":{"name":"erin"},"assignee":null,"labels":[],"created":"2026-09-14T14:00:00.000+0000","updated":"2026-09-15T14:00:00.000+0000"}}'
case "$(cat "$dir/config")" in
  *"url = \"$api/project/ENG\""*) printf '{"id":"1","key":"ENG"}' ;;
  *"url = \"$api/myself\""*) printf '{"key":"JIRAUSER1","name":"ada","displayName":"Ada"}' ;;
  *"url = \"$api/search\""*) printf '{"startAt":0,"total":1,"issues":[%s]}' "$issue" ;;
  *) exit 7 ;;
esac
printf '\n200'
"#,
    );
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.issues.program = Some(program);
            s.show_issues(window, cx);
        });
    });
    w.run_until_parked();
    let saved = base.join("support/issue-trackers.json");
    click(w, "issue-tracker");
    assert!(w.debug_bounds("jira-data-center").is_none());
    click(w, "tracker-servers");
    assert!(w.debug_bounds("bitbucket-data-center").is_some());
    w.simulate_input("https://jira.example.com/jira/");
    click(w, "tracker-scope");
    w.simulate_input("eng");
    click(w, "tracker-token");
    w.simulate_input("example-token-123");
    click(w, "tracker-connect");
    w.run_until_parked();
    let file = fs::read_to_string(&saved).unwrap();
    assert!(file.contains("\"jira-data-center\""), "{file}");
    assert!(file.contains("\"jira.example.com/jira\"") && !file.contains("example-token-123"));
    let config = fs::read_to_string(base.join("config")).unwrap();
    assert!(config.contains("header = \"Authorization: Bearer example-token-123\""));
    assert!(config.contains("noproxy = \"*\""));
    assert!(w.debug_bounds("tracker-form").is_none());
    assert!(w.debug_bounds("issue-open-12").is_some());
}
