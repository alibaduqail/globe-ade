use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use t3_client::direct_origin;

type Addresses = BTreeMap<String, Vec<String>>;

/// Only verified environment IDs and normalized origins reach the profile.
/// The first address is preferred. A preference never grants access.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "Addresses")]
pub(crate) struct SavedRoutes(pub(super) Addresses);

impl From<Addresses> for SavedRoutes {
    fn from(entries: Addresses) -> Self {
        let mut saved = Self::default();
        for (environment, origins) in entries {
            for origin in origins {
                saved.add(&environment, &origin);
            }
        }
        saved
    }
}

impl SavedRoutes {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn owner(&self, origin: &str) -> Option<&str> {
        self.0.iter().find_map(|(id, addresses)| {
            addresses.iter().any(|s| s == origin).then_some(id.as_str())
        })
    }

    pub(super) fn get(&self, environment: &str) -> &[String] {
        self.0.get(environment).map_or(&[], Vec::as_slice)
    }

    pub(super) fn preferred(&self, environment: &str) -> Option<String> {
        self.get(environment).first().cloned()
    }

    pub(super) fn add(&mut self, environment: &str, address: &str) -> bool {
        if environment.is_empty()
            || environment.len() > 160
            || !environment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
            || address.len() > 512
            || self.0.len() >= 64 && !self.0.contains_key(environment)
        {
            return false;
        }
        let Ok(origin) = direct_origin(address) else {
            return false;
        };
        if let Some(owner) = self.owner(&origin) {
            return owner == environment;
        }
        let addresses = self.0.entry(environment.to_owned()).or_default();
        if addresses.len() >= 12 {
            return false;
        }
        addresses.push(origin);
        true
    }

    pub(super) fn prefer(&mut self, environment: &str, origin: &str) {
        if let Some(list) = self.0.get_mut(environment)
            && let Some(index) = list.iter().position(|s| s == origin)
        {
            list[..=index].rotate_right(1);
        }
    }

    pub(super) fn forget(&mut self, environment: &str, origin: &str) {
        if let Some(list) = self.0.get_mut(environment) {
            list.retain(|s| s != origin);
            if list.is_empty() {
                self.0.remove(environment);
            }
        }
    }
}
