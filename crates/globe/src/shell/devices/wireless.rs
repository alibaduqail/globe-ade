use super::*;
use std::{
    io::{self, Write},
    net::SocketAddr,
};

pub(crate) struct Endpoint(SocketAddr);

impl Endpoint {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        const INVALID: &str =
            "Use the private IP address and pairing port shown on your Android device.";
        let endpoint = input.parse::<SocketAddr>().map_err(|_| INVALID)?;
        let local = match endpoint {
            SocketAddr::V4(v4) => v4.ip().is_private(),
            SocketAddr::V6(v6) => v6.ip().is_unique_local() && !input.contains('%'),
        };
        if !local || endpoint.port() < 1024 {
            return Err(INVALID);
        }
        Ok(Self(endpoint))
    }
}

impl Service {
    pub fn pair(
        &self,
        endpoint: &Endpoint,
        code: &[u8],
        cancel: &AtomicBool,
    ) -> Result<(), &'static str> {
        const FAILED: &str =
            "Pairing did not complete. Check the network and request a new code to try again.";
        let adb = self
            .adb
            .as_deref()
            .ok_or("Install Android SDK Platform-Tools to pair a device.")?;
        if cancel.load(Ordering::Relaxed) {
            return Err(FAILED);
        }
        if code.len() != 6 || !code.iter().all(u8::is_ascii_digit) {
            return Err(
                "Android requires a six-digit pairing code. Request a new code to try again.",
            );
        }
        // ADB reads the single-use code interactively when no code is on its command line.
        let (input, mut writer) = io::pipe().map_err(|_| FAILED)?;
        writer
            .write_all(code)
            .and_then(|_| writer.write_all(b"\n"))
            .map_err(|_| FAILED)?;
        drop(writer);
        let address = endpoint.0.to_string();
        let mut cmd = sdk_command(adb);
        cmd.args(["pair", &address]).stdin(input);
        let mut reply = output(&mut cmd, cancel, 8, 4096).ok_or(FAILED)?;
        // adb can exit successfully while reporting a protocol failure in its reply.
        let success = std::str::from_utf8(&reply).ok().is_some_and(|response| {
            let line = response.trim();
            let result = line
                .strip_prefix("Enter pairing code:")
                .unwrap_or(line)
                .trim_start();
            result
                .strip_prefix("Successfully paired to ")
                .and_then(|value| value.split_whitespace().next())
                == Some(address.as_str())
        });
        reply.fill(0);
        if success && !cancel.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(FAILED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_testing::script;

    #[test]
    fn pairing_accepts_only_a_literal_private_lan_endpoint_and_sends_the_code_on_stdin() {
        for address in [
            "192.168.4.15:44023",
            "10.1.0.3:41777",
            "172.16.0.1:34567",
            "[fd12:3456::2]:37981",
        ] {
            assert!(Endpoint::parse(address).is_ok(), "{address}");
        }
        for address in [
            "192.168.4.15",
            "192.168.4.15:0",
            "localhost:5555",
            "127.0.0.1:43999",
            "172.32.0.1:45321",
            "172.15.0.1:42412",
            "169.254.1.2:30000",
            "8.8.8.8:54321",
            "192.168.1.4:22",
            "[::1]:40992",
            "[::ffff:192.168.0.6]:40992",
            "[2001:db8::5]:49132",
            "[fd21::1%4]:40555",
            "10.0.0.4:45000;ls",
            "10.0.0.4:45000\n",
            "--help",
            "0.0.0.0:40305",
        ] {
            assert!(Endpoint::parse(address).is_err(), "{address}");
        }
        let scratch = tempfile::tempdir().expect("scratch");
        let adb = scratch.path().join("adb");
        script(
            &adb,
            r#"#!/bin/sh
[ "$#" = 2 ] && [ "$*" = 'pair 192.168.4.15:44023' ] || exit 2
IFS= read -r pin || exit 3
[ "$pin" = '135792' ] || exit 4
printf 'Enter pairing code: Successfully paired to 192.168.4.15:44023 [guid=not-shared]\n'
"#,
        );
        let sdk = Service::scripted(adb.clone());
        let endpoint = Endpoint::parse("192.168.4.15:44023").expect("local address");
        let cancel = AtomicBool::new(false);
        sdk.pair(&endpoint, b"135792", &cancel).expect("pair");
        assert!(
            sdk.pair(&endpoint, b"135792", &AtomicBool::new(true))
                .is_err()
        );
        script(
            &adb,
            r#"#!/bin/sh
IFS= read -r pin
printf "Error at %s with %s" "$2" "$pin"
printf "private error: %s" "$pin" >&2
"#,
        );
        let message = sdk.pair(&endpoint, b"135792", &cancel).expect_err("failed");
        assert!(!message.contains("135792"));
        assert!(!message.contains("192.168."));
        script(
            &adb,
            "#!/bin/sh\necho 'Successfully paired to 192.168.4.15:44023'\n",
        );
        assert!(sdk.pair(&endpoint, b"12a456", &cancel).is_err());
        assert!(sdk.pair(&endpoint, b"123456\n", &cancel).is_err());
    }
}
