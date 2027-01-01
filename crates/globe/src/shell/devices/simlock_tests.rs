//! The client against a stand-in `curl` and `agent-device`. No gateway, device
//! or credential is real.
use super::{Client, GONE, Gateway, Offer, Platform, Renewal, lease_unknown};
use globe_testing::script;
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

pub(in crate::shell::devices) const TOKEN: &str = "synthetic-token";

const CATALOG: &str = r#"{"platforms":[{"platform":"ios","modelRuntimes":{"iPhone 17":["26.0","27.0"],"Apple TV":["27.0"],"iPhone 12":[],"-rf":["27.0"]},"modelClasses":{"Apple TV":"tv"}},{"platform":"android","modelRuntimes":{"Pixel 9":["36"]},"modelWorkers":{"Pixel 9":[]}}]}"#;
const STATUS: &str = r#"{"workers":[{"id":"a","connection":"connected","drained":false},{"id":"b","connection":"connected","drained":true}],"devices":[{"spec":{"platform":"android","model":"Pixel 8","osVersion":"16"},"state":"ready","physical":true,"class":"phone","workerId":"a"},{"spec":{"platform":"android","model":"Pixel 7","osVersion":"16"},"state":"ready","physical":true,"workerId":"b"}]}"#;

pub(in crate::shell::devices) struct Fake {
    pub folder: tempfile::TempDir,
    pub client: Client,
}

impl Fake {
    pub fn new() -> Self {
        Self::at("https://pool.test:4700/v1/agent-device")
    }

    /// A gateway on this computer, for tests that open its input socket.
    pub fn local(port: u16) -> Self {
        Self::at(&format!("http://127.0.0.1:{port}/v1/agent-device"))
    }

    fn at(url: &str) -> Self {
        let folder = tempfile::tempdir().expect("fixture");
        let root = folder.path().display().to_string();
        let path = |name: &str| -> PathBuf { folder.path().join(name) };
        image::DynamicImage::new_rgb8(18, 32)
            .save(path("screen.png"))
            .expect("png");
        put(folder.path(), "catalog", CATALOG);
        put(folder.path(), "status", STATUS);
        // `code-<method>` changes what a POST or DELETE answers. `stream` holds
        // the screen stream's head and body, which then stays open.
        script(
            &path("curl"),
            &format!(
                r#"#!/bin/sh
printf 'curl %s\n' "$(printf '%s ' "$@" | tr '\n' ' ')" >> '{root}/calls'
IFS= read -r config
[ "$config" = 'header = "Authorization: Bearer {TOKEN}"' ] || {{ printf '\n401'; exit 0; }}
case "$*" in
*'--request GET'*/v1/catalog) cat '{root}/catalog'; printf '\n200';;
*'--request GET'*/v1/status) cat '{root}/status'; printf '\n200';;
*'--request GET'*/stream) printf '%s\n' "$$" >> '{root}/streams'; cat '{root}/stream'; exec /bin/sleep 600;;
*'--request POST'*) printf '\n'; cat '{root}/code-POST' 2>/dev/null || printf 200;;
*'--request DELETE'*) printf '\n'; cat '{root}/code-DELETE' 2>/dev/null || printf 202;;
*) exit 2;;
esac
"#
            ),
        );
        // `fail-<command>` makes that command fail.
        script(
            &path("agent-device"),
            &format!(
                r#"#!/bin/sh
printf 'agent %s\n' "$*" >> '{root}/calls'
[ "$AGENT_DEVICE_DAEMON_AUTH_TOKEN" = '{TOKEN}' ] || exit 3
[ -e '{root}/fail-'"$1" ] && exit 1
case "$1" in
open) /bin/mkdir -p "$AGENT_DEVICE_STATE_DIR/remote-connections" &&
  printf '{{"leaseId":"lease-1"}}' > "$AGENT_DEVICE_STATE_DIR/remote-connections/$AGENT_DEVICE_SESSION.json";;
screenshot) cat '{root}/screen.png' > "$2";;
esac
echo '{{}}'
"#
            ),
        );
        let gateway = Gateway::parse(url, TOKEN).expect("synthetic gateway");
        let client = Client::scripted(path("curl"), path("agent-device"), None, gateway);
        Self { folder, client }
    }

    /// Accept the complete Annex B header and first picture before producing
    /// output. The reader owns the child and reaps it on EOF, so closing
    /// stdout while the stream is active would race the next input write.
    pub fn decoding(mut self, picture: &[u8]) -> Self {
        let root = self.folder.path().display().to_string();
        let executable = self.folder.path().join("ffmpeg");
        let bytes = picture.len();
        std::fs::write(self.folder.path().join("expected.h264"), picture).expect("expected video");
        script(
            &executable,
            &format!(
                r#"#!/bin/sh
set -eu
printf 'ffmpeg %s\n' "$*" >> '{root}/calls'
printf '%s\n' "$$" >> '{root}/streams'
head -c {bytes} > '{root}/received.h264'
cmp '{root}/expected.h264' '{root}/received.h264'
[ ! -e '{root}/fail-decoder' ] || exit 1
cat '{root}/picture.ppm'
exec /bin/sleep 600
"#
            ),
        );
        let mut ppm = b"P6\n4 6\n255\n".to_vec();
        ppm.extend([200; 4 * 6 * 3]);
        std::fs::write(self.folder.path().join("picture.ppm"), ppm).expect("ppm");
        self.client.ffmpeg = Some(executable);
        self
    }

    /// What the stream route answers: a head, then frames.
    pub fn stream(&self, head: &str, body: &[u8]) {
        let mut bytes = head.as_bytes().to_vec();
        bytes.extend_from_slice(body);
        std::fs::write(self.folder.path().join("stream"), bytes).expect("stream");
    }

    /// The process ids of the stream and its optional decoder, oldest first.
    pub fn streams(&self) -> Vec<u32> {
        std::fs::read_to_string(self.folder.path().join("streams"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }

    pub fn set(&self, name: &str, value: &str) {
        put(self.folder.path(), name, value);
    }

    pub fn calls(&self) -> String {
        std::fs::read_to_string(self.folder.path().join("calls")).unwrap_or_default()
    }

    pub fn count(&self, part: &str) -> usize {
        self.calls().lines().filter(|l| l.contains(part)).count()
    }
}

fn put(folder: &Path, name: &str, value: &str) {
    let path = folder.join(name);
    std::fs::write(path, value).expect("fixture file");
}

fn go() -> AtomicBool {
    AtomicBool::new(false)
}

fn iphone() -> Offer {
    Offer {
        platform: Platform::Ios,
        model: "iPhone 17".into(),
        version: "27.0".into(),
        physical: false,
    }
}

#[test]
fn only_a_private_gateway_address_and_a_plain_token_are_accepted() {
    let ok = |url, token| Gateway::parse(url, token).is_ok();
    assert!(ok("https://pool.test/v1/agent-device/", TOKEN));
    assert!(ok("http://127.0.0.1:4700/v1/agent-device", TOKEN));
    assert!(!ok("http://pool.test/v1/agent-device", TOKEN));
    assert!(!ok("https://user:pass@pool.test/v1/agent-device", TOKEN));
    assert!(!ok("https://pool.test/v1/agent-device?x=1", TOKEN));
    assert!(!ok("https://pool.test/elsewhere", TOKEN));
    assert!(!ok("https://pool.test/v1/agent-device", "a\"\nurl = x"));
}

#[test]
fn lists_leases_renews_and_returns_without_putting_the_token_on_a_command_line() {
    let fake = Fake::new();
    let listing = fake.client.list(&go()).expect("pool");
    let names: Vec<_> = listing.offers.iter().map(|o| o.model.as_str()).collect();
    assert_eq!(names, ["iPhone 17", "Pixel 8"]);

    let phone = listing.offers[1].clone();
    let lease = fake.client.lease(&phone, &go()).expect("lease");
    assert_eq!(
        fake.count("agent open --platform android --device Pixel 8 --physical --os 16"),
        1
    );
    assert_eq!(lease.screenshot(&go()).expect("shot").size, (18, 32));
    assert_eq!(lease.renew(), Ok(Renewal::Kept));
    fake.set("code-POST", "404");
    assert_eq!(lease.renew(), Ok(Renewal::Ended));
    lease.release().expect("closed");
    assert_eq!(fake.count("agent close"), 1);
    assert_eq!(fake.count("--request DELETE"), 0);
    assert!(!fake.calls().contains(TOKEN));
}

#[test]
fn a_device_the_pool_stopped_offering_is_never_opened() {
    let fake = Fake::new();
    fake.set("catalog", r#"{"platforms":[]}"#);
    assert_eq!(fake.client.lease(&iphone(), &go()).err(), Some(GONE));
    assert_eq!(fake.count("agent "), 0);
}

#[test]
fn a_failed_open_closes_its_session_and_a_failed_return_says_so() {
    let fake = Fake::new();
    fake.set("fail-open", "");
    assert!(fake.client.lease(&iphone(), &go()).is_err());
    assert_eq!(fake.count("agent close"), 1);

    std::fs::remove_file(fake.folder.path().join("fail-open")).expect("reset");
    let lease = fake.client.lease(&iphone(), &go()).expect("lease");
    fake.set("fail-close", "");
    fake.set("code-DELETE", "500");
    assert!(lease.release().is_err());
    fake.set("code-DELETE", "404");
    assert!(lease.release().is_ok());
    assert_eq!(fake.count("https://pool.test:4700/v1/leases/lease-1"), 2);
}

#[test]
fn only_an_unknown_lease_code_says_the_gateway_lost_the_lease() {
    assert!(lease_unknown(
        br#"{"error":{"code":"UNKNOWN_LEASE","message":"Unknown lease: lease-1"}}"#
    ));
    // A daemon with streaming off answers any path as an unknown device.
    assert!(!lease_unknown(
        br#"{"error":{"code":"UNKNOWN_DEVICE","message":"This path names no stream"}}"#
    ));
    assert!(!lease_unknown(br#"{"code":"UNKNOWN_LEASE"}"#));
    assert!(!lease_unknown(b"Not Found"));
    assert!(!lease_unknown(b""));
}
