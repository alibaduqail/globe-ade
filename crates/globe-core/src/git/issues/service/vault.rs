//! Pasted tokens live in the credential store of the user's own session. There is no other
//! place for them: without that store, a connection needs a 1Password reference.
pub(super) use keychain::{delete, read, write};
#[cfg(test)]
pub(super) use keychain::{during, holding};

#[cfg(target_os = "macos")]
pub(super) const NAME: &str = "Mac Keychain";
#[cfg(not(target_os = "macos"))]
pub(super) const NAME: &str = "Secret Service keyring";

#[cfg(not(any(test, feature = "test-support")))]
const SERVICE: &str = "Globe issue tracker";

// Only a missing item means that there is no token. A locked or unavailable
// keychain must never let us report a successful deletion.
#[cfg(all(target_os = "macos", any(test, not(feature = "test-support"))))]
fn mac_item<T>(result: security_framework::base::Result<T>) -> Result<Option<T>, ()> {
    const NOT_FOUND: i32 = -25300; // errSecItemNotFound
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == NOT_FOUND => Ok(None),
        Err(_) => Err(()),
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn only_a_missing_keychain_item_counts_as_absent() {
    use security_framework::base::Error;

    assert_eq!(mac_item(Ok(vec![1, 2])), Ok(Some(vec![1, 2])));
    assert_eq!(mac_item::<()>(Err(Error::from_code(-25300))), Ok(None));
    // errSecInteractionNotAllowed and errSecAuthFailed.
    for code in [-25308, -25293] {
        assert_eq!(mac_item::<()>(Err(Error::from_code(code))), Err(()));
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "test-support"))))]
mod keychain {
    use super::{SERVICE, mac_item};
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use zeroize::Zeroizing;

    pub(in super::super) fn read(
        key: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        if cancelled() {
            return Err(());
        }
        mac_item(get_generic_password(SERVICE, key)).map(|bytes| bytes.map(Zeroizing::new))
    }

    pub(in super::super) fn write(
        key: &str,
        secret: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), ()> {
        if cancelled() {
            return Err(());
        }
        set_generic_password(SERVICE, key, secret).map_err(|_| ())
    }

    pub(in super::super) fn delete(key: &str) -> Result<(), ()> {
        mac_item(delete_generic_password(SERVICE, key)).map(|_| ())
    }
}

#[cfg(not(any(target_os = "macos", test, feature = "test-support")))]
mod keychain {
    use super::{SERVICE, secret_tool};
    use std::path::Path;
    use zeroize::Zeroizing;

    fn tool() -> Result<&'static Path, ()> {
        let tool = Path::new("/usr/bin/secret-tool");
        // Inside Flatpak, libsecret keeps a file of its own instead of using the service.
        (tool.is_file() && !Path::new("/.flatpak-info").exists())
            .then_some(tool)
            .ok_or(())
    }

    pub(in super::super) fn read(
        key: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        secret_tool::read(tool()?, SERVICE, key, cancelled)
    }

    pub(in super::super) fn write(
        key: &str,
        secret: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), ()> {
        secret_tool::write(tool()?, SERVICE, key, secret, cancelled)
    }

    pub(in super::super) fn delete(key: &str) -> Result<(), ()> {
        secret_tool::delete(tool()?, SERVICE, key)
    }
}

/// The user's Secret Service through libsecret's own tool. Secrets travel over pipes. Its
/// arguments hold only the name of this service and a hash.
#[cfg(any(test, not(any(target_os = "macos", feature = "test-support"))))]
pub(super) mod secret_tool {
    use crate::process::{Leftovers, Limit, capture};
    use std::{
        io::Write,
        path::Path,
        process::{Command, Output, Stdio},
        time::Duration,
    };
    use zeroize::Zeroizing;

    /// Long enough for the user to unlock the keyring.
    const TIMEOUT: Duration = Duration::from_secs(45);
    /// secret-tool cuts off a longer secret and still reports success.
    const LONGEST: usize = 8191;

    fn run(
        tool: &Path,
        action: &[&str],
        (service, key): (&str, &str),
        input: Option<&[u8]>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Output, ()> {
        let mut command = Command::new(tool);
        command
            .args(action)
            .args(["service", service, "account", key])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Enough to find the session bus. Others could select a different store.
        for name in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        if let Some(secret) = input {
            let (reader, mut writer) = std::io::pipe().map_err(|_| ())?;
            command.stdin(reader);
            let secret = Zeroizing::new(secret.to_vec());
            std::thread::spawn(move || {
                let _ = writer.write_all(&secret);
            });
        }
        capture(
            &mut command,
            TIMEOUT,
            Limit::Complete(16 * 1024),
            Leftovers::Stop,
            |_| cancelled(),
        )
        .map_err(|_| ())
    }

    pub(in super::super) fn read(
        tool: &Path,
        service: &str,
        key: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        let output = run(tool, &["lookup"], (service, key), None, cancelled)?;
        let secret = Zeroizing::new(output.stdout);
        if output.status.success() {
            return Ok(Some(secret));
        }
        // It says nothing when there is no such item, and explains every other failure.
        (output.status.code() == Some(1) && secret.is_empty() && output.stderr.is_empty())
            .then_some(None)
            .ok_or(())
    }

    pub(in super::super) fn write(
        tool: &Path,
        service: &str,
        key: &str,
        secret: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), ()> {
        if secret.len() > LONGEST {
            return Err(());
        }
        let action = ["store", "--label=Globe issue tracker"];
        let output = run(tool, &action, (service, key), Some(secret), cancelled)?;
        output.status.success().then_some(()).ok_or(())
    }

    /// `clear` skips locked items and reports that as if there were none. Looking the item up
    /// asks the user to unlock it, and looking again proves that it is gone.
    pub(in super::super) fn delete(tool: &Path, service: &str, key: &str) -> Result<(), ()> {
        let gone = || read(tool, service, key, &|| false).map(|found| found.is_none());
        if gone()? {
            return Ok(());
        }
        run(tool, &["clear"], (service, key), None, &|| false)?;
        gone()?.then_some(()).ok_or(())
    }
}

// Integration tests of other crates link this one without cfg(test), so the feature also
// keeps them away from a real keychain.
#[cfg(any(test, feature = "test-support"))]
mod keychain {
    use std::{collections::BTreeMap, sync::Mutex};
    use zeroize::Zeroizing;

    static ITEMS: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());

    #[cfg(test)]
    type Step = Box<dyn FnMut(&str) -> Result<(), ()>>;
    #[cfg(test)]
    thread_local! {
        static STEP: std::cell::RefCell<Option<Step>> = const { std::cell::RefCell::new(None) };
    }

    /// Runs `step` before each read and deletion and after each write on this thread. It can
    /// fail them.
    #[cfg(test)]
    pub(in super::super) fn during<T>(
        step: impl FnMut(&str) -> Result<(), ()> + 'static,
        work: impl FnOnce() -> T,
    ) -> T {
        STEP.set(Some(Box::new(step)));
        let result = work();
        STEP.set(None);
        result
    }

    /// How many items hold this token.
    #[cfg(test)]
    pub(in super::super) fn holding(token: &str) -> usize {
        let items = ITEMS.lock().unwrap();
        items.values().filter(|v| *v == token.as_bytes()).count()
    }

    #[cfg(test)]
    fn step(name: &str) -> Result<(), ()> {
        STEP.with_borrow_mut(|step| step.as_mut().map_or(Ok(()), |step| step(name)))
    }

    #[cfg(not(test))]
    fn step(_: &str) -> Result<(), ()> {
        Ok(())
    }

    pub(in super::super) fn read(
        key: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        if cancelled() {
            return Err(());
        }
        step("read")?;
        let items = ITEMS.lock().map_err(|_| ())?;
        Ok(items.get(key).cloned().map(Zeroizing::new))
    }

    pub(in super::super) fn write(
        key: &str,
        secret: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), ()> {
        if cancelled() {
            return Err(());
        }
        let mut items = ITEMS.lock().map_err(|_| ())?;
        items.insert(key.into(), secret.to_vec());
        drop(items);
        step("write")
    }

    pub(in super::super) fn delete(key: &str) -> Result<(), ()> {
        step("delete")?;
        ITEMS.lock().map_err(|_| ())?.remove(key);
        Ok(())
    }
}
