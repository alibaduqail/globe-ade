use super::{LOCKED, Result, SIGN_IN, Target};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

#[derive(Serialize, Deserialize)]
pub(super) struct Grant {
    pub resource: String,
    pub issuer: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub client_secret: String,
    pub basic_auth: bool,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Option<i64>,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.client_secret.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

impl Target {
    fn account(&self) -> Result<String> {
        let root = self.root.canonicalize().map_err(|_| LOCKED)?;
        let mut hash = Sha256::new();
        for item in [
            root.as_os_str().as_encoded_bytes(),
            self.project.as_bytes(),
            self.name.as_bytes(),
            self.url.as_bytes(),
            self.reference.as_bytes(),
        ] {
            hash.update((item.len() as u64).to_be_bytes());
            hash.update(item);
        }
        Ok(BASE64_URL_SAFE_NO_PAD.encode(hash.finalize()))
    }

    pub(super) fn load(&self) -> Result<Grant> {
        let bytes = Zeroizing::new(vault::read(&self.account()?).map_err(|_| SIGN_IN)?);
        let credential: Grant = serde_json::from_slice(&bytes).map_err(|_| SIGN_IN)?;
        if credential.resource != self.url || credential.access_token.is_empty() {
            return Err(SIGN_IN.into());
        }
        Ok(credential)
    }

    pub(super) fn store(&self, grant: &Grant) -> Result<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(grant).map_err(|_| LOCKED)?);
        vault::write(&self.account()?, &bytes).map_err(|_| LOCKED.into())
    }

    pub(super) fn forget(&self) -> Result<()> {
        vault::delete(&self.account()?).map_err(|_| LOCKED.into())
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "test-support"))))]
mod vault {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "Globe MCP OAuth";
    pub(super) fn read(key: &str) -> Result<Vec<u8>, ()> {
        get_generic_password(SERVICE, key).map_err(|_| ())
    }
    pub(super) fn write(key: &str, bytes: &[u8]) -> Result<(), ()> {
        set_generic_password(SERVICE, key, bytes).map_err(|_| ())
    }
    pub(super) fn delete(key: &str) -> Result<(), ()> {
        match delete_generic_password(SERVICE, key) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == -25300 => Ok(()), // errSecItemNotFound
            Err(_) => Err(()),
        }
    }
}

#[cfg(not(any(target_os = "macos", test, feature = "test-support")))]
mod vault {
    pub(super) fn read(_: &str) -> Result<Vec<u8>, ()> {
        Err(())
    }
    pub(super) fn write(_: &str, _: &[u8]) -> Result<(), ()> {
        Err(())
    }
    pub(super) fn delete(_: &str) -> Result<(), ()> {
        Err(())
    }
}

// Globe's integration tests link the engine as a dependency, without cfg(test).
#[cfg(any(test, feature = "test-support"))]
mod vault {
    use std::{collections::BTreeMap, sync::Mutex};
    static TEST_ONLY: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());
    pub(super) fn read(key: &str) -> Result<Vec<u8>, ()> {
        TEST_ONLY
            .lock()
            .map_err(|_| ())?
            .get(key)
            .cloned()
            .ok_or(())
    }
    pub(super) fn write(key: &str, bytes: &[u8]) -> Result<(), ()> {
        TEST_ONLY
            .lock()
            .map_err(|_| ())?
            .insert(key.into(), bytes.to_vec());
        Ok(())
    }
    pub(super) fn delete(key: &str) -> Result<(), ()> {
        TEST_ONLY.lock().map_err(|_| ())?.remove(key);
        Ok(())
    }
}
