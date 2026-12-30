//! Public ACP registry metadata. The desktop supplies no URL, headers or account.
use globe_core::policy::{self, Capability, Driver, Policy};
use std::{io::Read, time::Duration};
use ureq::{Agent, config::ConfigBuilder, typestate::AgentScope};

const URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const MAX_BYTES: u64 = 1024 * 1024;
const FAILED: &str = "Couldn’t refresh the ACP registry. Try again or open a local file.";

fn config() -> ConfigBuilder<AgentScope> {
    Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .max_response_header_size(16 * 1024)
        .timeout_global(Some(Duration::from_secs(20)))
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_per_read(Some(Duration::from_secs(5)))
}

pub fn check_policy(policy: &Policy) -> Result<(), &'static str> {
    if !policy.allows(Capability::Desktop)
        || policy.driver(Driver::AcpRegistry).is_err()
        || policy.launch_locked(Driver::AcpRegistry)
    {
        return Err("Managed policy disables online ACP registry access.");
    }
    Ok(())
}

pub fn fetch(cancelled: impl Fn() -> bool) -> Result<Vec<u8>, &'static str> {
    request(policy::current(), cancelled, || {
        Some(
            config()
                .tls_config(crate::http::native_tls()?)
                .build()
                .into(),
        )
    })
}

fn request(
    policy: &Policy,
    cancelled: impl Fn() -> bool,
    client: impl FnOnce() -> Option<Agent>,
) -> Result<Vec<u8>, &'static str> {
    check_policy(policy)?;
    let active = || {
        if cancelled() {
            Err("Registry refresh stopped.")
        } else {
            Ok(())
        }
    };
    active()?;
    let agent = client().ok_or(FAILED)?;
    active()?;
    let mut response = agent
        .get(URL)
        .header("accept", "application/json")
        .header("accept-encoding", "identity")
        .call()
        .map_err(|_| FAILED)?;
    if response.status() != 200 {
        return Err(FAILED);
    }
    let mut body = response.body_mut().with_config().limit(MAX_BYTES).reader();
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        active()?;
        let count = body.read(&mut buffer).map_err(|_| FAILED)?;
        if count == 0 {
            active()?;
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::{
        Body, SendBody,
        http::{Request, Response},
        middleware::MiddlewareNext,
    };

    fn fixture(status: u16, size: usize) -> Agent {
        let config = config()
            .middleware(move |request: Request<SendBody>, _: MiddlewareNext<'_>| {
                assert_eq!(request.method(), "GET");
                assert_eq!(
                    request.uri().to_string(),
                    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json"
                );
                for header in ["authorization", "proxy-authorization", "cookie", "referer"] {
                    assert!(!request.headers().contains_key(header));
                }
                Ok(Response::builder()
                    .status(status)
                    .header("location", "https://other.test/private")
                    .body(Body::builder().reader(std::io::repeat(b' ').take(size as u64)))
                    .unwrap())
            })
            .build();
        assert!(config.https_only());
        assert!(config.proxy().is_none());
        assert_eq!(config.max_redirects(), 0);
        assert!(
            config
                .timeouts()
                .global
                .is_some_and(|t| t <= Duration::from_secs(30))
        );
        config.into()
    }

    #[test]
    fn fetches_only_the_anonymous_public_index_and_bounds_streamed_replies() {
        let read =
            |status, size| request(&Policy::default(), || false, || Some(fixture(status, size)));
        let limit = 1024 * 1024;
        assert_eq!(read(200, limit).unwrap().len(), limit);
        assert!(read(200, limit + 1).is_err());
        for status in [206, 302, 503] {
            let error = read(status, 32).unwrap_err();
            assert!(!error.contains("private"));
        }
    }

    #[test]
    fn disabled_or_cancelled_refresh_never_opens_a_connection() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.json");
        for limits in [
            serde_json::json!({"providers":{"allowedDrivers":["codex"]}}),
            serde_json::json!({"maxRuntimeMode":"approval-required"}),
            serde_json::json!({"clients":["remote"]}),
        ] {
            let policy = serde_json::json!({
                "schemaVersion":1, "organization":"Example", "limits":limits
            });
            std::fs::write(&file, policy.to_string()).unwrap();
            let policy = Policy::check_file(&file).unwrap();
            assert!(request(&policy, || false, || panic!("unexpected connection")).is_err());
        }
        assert!(
            request(
                &Policy::default(),
                || true,
                || panic!("unexpected connection")
            )
            .is_err()
        );
    }

    #[test]
    fn cancellation_discards_a_reply_already_in_flight() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = stopped.clone();
        let config = config()
            .middleware(move |_: Request<SendBody>, _: MiddlewareNext<'_>| {
                cancel.store(true, Ordering::Relaxed);
                Ok(Response::new(Body::builder().data("registry data")))
            })
            .build();
        let result = request(
            &Policy::default(),
            || stopped.load(Ordering::Relaxed),
            || Some(config.into()),
        );
        assert!(result.is_err());
        assert!(stopped.load(Ordering::Relaxed));
    }
}
