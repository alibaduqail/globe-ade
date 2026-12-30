use super::*;
use serde_json::json;

#[test]
fn callers_cannot_supply_a_host_a_job_endpoint_or_another_environment() {
    assert!(serde_json::from_value::<Read>(json!({"url":"https://elsewhere.invalid"})).is_err());
    assert!(serde_json::from_value::<Logs>(json!({"jobId":888})).is_err());
    assert!(serde_json::from_value::<Read>(json!({"include":["merge"]})).is_err());
    assert!(serde_json::from_value::<List>(json!({"environmentId":"peer"})).is_err());
    assert!(
        serde_json::from_value::<Read>(json!({"number":12,"include":["body","checks","diff"]}))
            .is_ok()
    );
    assert!(serde_json::from_value::<Logs>(json!({"check":"test","tailLines":20})).is_ok());
}

#[test]
fn tails_strip_terminal_codes_credentials_and_private_keys_before_limiting_the_response() {
    let log = "start\nAuthorization: Bearer secret\nSECRET_TOKEN=hidden\n-----BEGIN PRIVATE KEY-----\nprivate bytes\n-----END PRIVATE KEY-----\n\x1b[31mfailed\x1b[0m\nhttps://example.invalid/?token=hidden\nlast\n";
    let (preview, truncated) = tail(log, 7);
    assert!(truncated);
    assert!(preview.contains("failed"));
    assert!(preview.contains("last"));
    for hidden in ["start", "secret", "hidden", "private bytes", "\x1b"] {
        assert!(!preview.contains(hidden));
    }
    let (preview, truncated) = tail(&"β".repeat(40_000), 2000);
    assert!(truncated && preview.len() <= LOG_LIMIT);
}

#[test]
fn an_agent_cannot_grant_its_own_consent_or_approve_an_unreviewed_head() {
    use crate::engine::cli::Tool;
    let sha = "a".repeat(40);
    let parse = |name: &str, args: Value| {
        serde_json::from_value::<Tool>(json!({"name":name,"arguments":args}))
    };
    assert!(
        parse(
            "pull_request_create",
            json!({"title":"One","body":"","approved":true})
        )
        .is_err()
    );
    assert!(parse("ci_rerun", json!({"jobId":55})).is_err());
    assert!(parse("pull_request_merge", json!({"method":"squash"})).is_err());
    assert!(
        parse(
            "pull_request_respond",
            json!({"project":"other","body":"x"})
        )
        .is_err()
    );
    assert!(
        parse(
            "pull_request_update",
            json!({"environmentId":"peer","ready":true})
        )
        .is_err()
    );
    let review = |args: Value| serde_json::from_value::<Review>(args).unwrap();
    assert!(
        review(json!({"verdict":"approve"}))
            .check_head(&sha)
            .is_err()
    );
    assert!(
        review(json!({"verdict":"approve","expectedHeadSha":"b".repeat(40)}))
            .check_head(&sha)
            .is_err()
    );
    assert!(
        review(json!({"verdict":"approve","expectedHeadSha":sha}))
            .check_head(&sha)
            .is_ok()
    );
}

#[test]
fn paged_pull_request_data_stays_bound_to_the_returned_head() {
    let head = "a".repeat(40);
    let page = Page::parse(Some(&format!("diff:{head}:10"))).unwrap();
    assert_eq!(page.index(Section::Diff), 10);
    assert_eq!(page.index(Section::Artifacts), 0);
    assert!(page.verify(&head).is_ok());
    assert!(page.verify(&"f".repeat(40)).is_err());
    assert!(Page::parse(Some("diff:head:9999999")).is_err());
    let data = json!({"number":1,"headRefOid":head,"state":"OPEN","isDraft":false,"title":"Hello","commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":[
        {"name":"build","conclusion":"SUCCESS"},{"name":"tests","conclusion":"FAILURE"}
    ]}}}}]}});
    let summary = report::summary("globe/demo", &data, true).unwrap();
    assert_eq!(summary["checks"]["passed"], 1);
    assert_eq!(summary["checks"]["failed"], json!(["tests"]));
    assert_eq!(summary["headSha"], head);
}

#[test]
fn tracker_text_has_a_hard_byte_limit_and_does_not_mask_region_names() {
    assert_eq!(clean_tracker_text("Asia deployment", 64), "Asia deployment");
    for limit in 0..16 {
        let clean = clean_tracker_text("abc\nβγ\nextra text", limit);
        assert!(clean.len() <= limit, "{clean:?} exceeds {limit}");
    }
    assert_eq!(clean_tracker_text("ASIAABCDEFGHIJKLMNOP", 80), "[redacted]");
    assert_eq!(
        clean_tracker_text("Authorization: Bearer test", 80),
        "[redacted]"
    );
}
