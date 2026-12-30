use super::*;
use crate::{history::Record, models::Model};

fn thread() -> Thread {
    Thread::new(Record::new("/native".into()), None, Model::default())
}

#[test]
fn linking_a_stack_groups_by_repo_and_respects_explicit_removal() {
    let mut t = thread();
    let urls = vec![
        "https://github.com/acme/widget/pull/7".to_owned(),
        "https://github.com/acme/widget/pull/8".to_owned(),
        "https://github.com/acme/widget/pull/8/files".to_owned(),
        "not a pull request".to_owned(),
    ];
    let i = Input {
        urls: Some(urls),
        ..Default::default()
    };
    let result = i.batch(&mut t).unwrap();
    assert_eq!(result["linkedCount"], 2);
    assert_eq!(result["linked"][0]["numbers"], json!([7, 8]));
    assert_eq!(result["invalidUrls"], json!(["not a pull request"]));
    let result = i.batch(&mut t).unwrap();
    assert_eq!(result["linkedCount"], 0);
    assert_eq!(result["alreadyLinked"][0]["numbers"], json!([7, 8]));
    let response = Input::default().list(t.links(), Kind::Pull, "p").unwrap();
    assert_eq!(response["pullRequests"].as_array().unwrap().len(), 2);
    let unknown = Input {
        states: Some(vec!["merged".into()]),
        ..Default::default()
    };
    assert_eq!(unknown.remove_states(&mut t).unwrap()["remaining"], 2);
    let target = t.links()[0].clone();
    let removed = Input::default()
        .one(&mut t, Op::UnlinkPullRequest, &target, "p", None)
        .unwrap();
    assert_eq!(removed["wasLinked"], true);
    assert_eq!(t.links()[0].number, 8);
}

#[test]
fn url_cannot_override_a_different_identity_or_act_for_a_different_thread() {
    let mut i = Input {
        url: Some("https://github.com/acme/widget/issues/29".into()),
        key: Some("17".into()),
        ..Default::default()
    };
    assert!(i.target(Kind::Issue, None, None).is_err());
    i.key = Some("29".into());
    assert_eq!(i.target(Kind::Issue, None, None).unwrap().number, 29);
    i.thread_id = Some("other".into());
    assert!(i.authorize("current", "p").is_err());
    i.thread_id = None;
    i.environment_id = Some("remote".into());
    assert!(i.authorize("current", "p").is_err());
    let number = Input {
        number: Some(42),
        ..Default::default()
    };
    assert_eq!(
        number
            .target(Kind::Pull, Some("org/repo"), None)
            .unwrap()
            .url,
        "https://github.com/org/repo/pull/42"
    );
    assert!(number.target(Kind::Pull, None, None).is_err());
}
