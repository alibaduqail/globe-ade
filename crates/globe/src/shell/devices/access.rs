//! Only explicit choices made for this agent turn appear in its open set.
use super::{Device, Listing, State, Target, service::is_emulator};
use globe_engine::engine::cli::devices::{Open, Owner, Platform};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) const NOT_OPEN: &str = "That device is not open for this turn. Call device_open first.";

pub(super) struct Access {
    pub owner: Owner,
    salt: Uuid,
    pub opened: Vec<Opened>,
}

#[derive(Clone)]
pub(super) struct Opened {
    pub id: String,
    pub target: Target,
    session: String,
    opened_as: Option<String>,
}

impl Device {
    fn platform(&self) -> Platform {
        match self {
            Self::Simulator(_) => Platform::Ios,
            Self::Android(_) | Self::Avd(_) => Platform::Android,
        }
    }

    pub(super) fn physical(&self) -> bool {
        matches!(self, Self::Android(serial) if !is_emulator(serial))
    }
}

impl Opened {
    pub fn display_name(&self) -> String {
        let name = self.target.display_name();
        match &self.target.device {
            Device::Simulator(udid) => format!("{name} · {udid}"),
            _ => name,
        }
    }

    fn matches(&self, id: &str) -> bool {
        self.id == id || self.opened_as.as_deref() == Some(id)
    }
}

impl Access {
    pub fn new(owner: Owner) -> Self {
        Self {
            owner,
            salt: Uuid::new_v4(),
            opened: Vec::new(),
        }
    }

    pub fn id(&self, device: &Device) -> String {
        match device {
            Device::Simulator(udid) => udid.clone(),
            Device::Android(id) if is_emulator(id) => id.clone(),
            // An adb serial can be an address and port, including for wireless pairing.
            Device::Android(id) => format!("android:{}", Uuid::new_v5(&self.salt, id.as_bytes())),
            Device::Avd(name) => format!("avd:{name}"),
        }
    }

    pub fn summary(&self, target: &Target) -> Value {
        json!({
            "hostId":"local", "id":self.id(&target.device), "name":target.name,
            "version":target.version, "platform":target.device.platform(),
            "booted":target.state == State::Running, "physical":target.device.physical()
        })
    }

    pub fn inventory(&self, listing: &Listing) -> Value {
        let mut status = json!({"status":if listing.ios_available || listing.android_available {"ready"} else {"failed"}});
        if !listing.issues.is_empty() {
            status["detail"] = json!(listing.issues.join(" "));
        }
        let devices: Vec<_> = listing
            .targets
            .iter()
            .filter(|t| matches!(t.state, State::Running | State::Stopped))
            .map(|target| self.summary(target))
            .collect();
        let open: Vec<_> = self
            .opened
            .iter()
            .map(|d| json!({"hostId":"local","deviceId":d.id}))
            .collect();
        json!({
            "hostStatuses":{"local":status},
            "hosts":[{"id":"local","label":"This machine","kind":"local",
                "platforms":[{"platform":"ios","available":listing.ios_available},
                    {"platform":"android","available":listing.android_available}],
                "hubInstalled":false,"agentDeviceInstalled":false}],
            "devices":devices,"open":open
        })
    }

    pub fn matches(&self, target: &Target, input: &Open) -> bool {
        matches!(target.state, State::Running | State::Stopped)
            && input.platform.is_none_or(|p| p == target.device.platform())
            && input.device_id.as_deref().is_none_or(|id| {
                self.id(&target.device) == id
                    || self
                        .opened
                        .iter()
                        .any(|d| d.target == *target && d.matches(id))
            })
    }

    pub fn open(&mut self, choice: &Device, target: &Target) -> Result<Value, &'static str> {
        if target.state != State::Running || !target.matches_choice(choice) {
            return Err("The selected device is not running. Refresh with device_list.");
        }
        let id = self.id(&target.device);
        let previous = self
            .opened
            .iter()
            .position(|d| d.id == id)
            .map(|i| self.opened.remove(i))
            .filter(|d| d.target == *target);
        let opened_as = if choice != &target.device {
            Some(self.id(choice))
        } else {
            previous.as_ref().and_then(|d| d.opened_as.clone())
        };
        let session = previous
            .map(|d| d.session)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let result = json!({
            "device":self.summary(target),
            "agentDevice":{"command":"","targetArgs":[],"session":session},
            "quickStart":"This native Globe session has no shell launcher. Use device_screenshot to request one image for review. The user controls input in Devices. Call device_close to release the device. Closing Devices or ending this turn also ends access."
        });
        self.opened.push(Opened {
            id,
            target: target.clone(),
            session,
            opened_as,
        });
        Ok(result)
    }

    pub fn capture(&self, device_id: Option<&str>) -> Result<Opened, &'static str> {
        self.opened
            .iter()
            .rev()
            .find(|item| device_id.is_none_or(|id| item.matches(id)))
            .cloned()
            .ok_or(NOT_OPEN)
    }

    pub fn closing(
        &self,
        device_id: Option<&str>,
        shutdown: bool,
    ) -> Result<Vec<Opened>, &'static str> {
        let targets = match device_id {
            Some(id) => vec![self.capture(Some(id))?],
            None => self.opened.clone(),
        };
        if shutdown && (targets.len() != 1 || targets[0].target.device.physical()) {
            return Err("Choose one open simulator or emulator to shut down.");
        }
        Ok(targets)
    }

    pub fn refresh(&mut self, listing: &Listing) {
        self.opened
            .retain(|item| listing.targets.contains(&item.target));
    }

    pub fn remove(&mut self, id: &str) {
        self.opened.retain(|item| item.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> Owner {
        Owner {
            project: "project".into(),
            thread: "thread".into(),
            agent: 2,
            turn: 3,
        }
    }

    fn target(serial: &str) -> Target {
        Target {
            device: Device::Android(serial.into()),
            name: "Pixel".into(),
            version: String::new(),
            avd_name: None,
            transport_id: None,
            state: State::Running,
        }
    }

    #[test]
    fn inventory_never_grants_capture_and_hides_a_wireless_phones_address() {
        let phone = target("192.168.1.50:32141");
        let list = Listing {
            targets: vec![phone.clone(), target("emulator-5554")],
            android_available: true,
            ..Default::default()
        };
        let mut access = Access::new(owner());
        let before = access.inventory(&list);
        assert_eq!(before["open"], json!([]));
        assert!(!before.to_string().contains("192.168.1.50"));
        let id = before["devices"][0]["id"]
            .as_str()
            .expect("private phone id");
        assert_eq!(before["devices"][0]["physical"], true);
        assert_eq!(before["devices"][1]["id"], "emulator-5554");
        assert!(access.capture(None).is_err());
        let request: Open =
            serde_json::from_value(json!({"platform":"android","deviceId":id})).expect("open");
        assert!(access.matches(&phone, &request));
        assert!(!access.matches(&list.targets[1], &request));
        let ios: Open =
            serde_json::from_value(json!({"platform":"ios","deviceId":id})).expect("open");
        assert!(!access.matches(&phone, &ios));
        let reply = access.open(&phone.device, &phone).expect("confirmed");
        assert_eq!(reply["device"], before["devices"][0]);
        assert!(!reply.to_string().contains("192.168.1.50"));
        assert_eq!(
            access.inventory(&list)["open"],
            json!([{"hostId":"local","deviceId":id}])
        );
        assert_eq!(access.capture(Some(id)).expect("open").target, phone);
        assert!(access.closing(Some(id), true).is_err());
        let next = Access::new(Owner { turn: 4, ..owner() });
        assert!(next.capture(Some(id)).is_err());
        assert_ne!(next.inventory(&list)["devices"][0]["id"], id);
    }

    #[test]
    fn a_booted_avd_keeps_the_original_selector_and_never_follows_a_reused_port() {
        let mut access = Access::new(owner());
        let chosen = Device::Avd("Demo_35".into());
        let mut screen = target("emulator-5554");
        let other = target("emulator-5556");
        assert!(access.open(&chosen, &other).is_err());
        screen.avd_name = Some("Demo_35".into());
        let opened = access.open(&chosen, &screen).expect("confirmed emulator");
        let original: Open =
            serde_json::from_value(json!({"deviceId":"avd:Demo_35"})).expect("open");
        assert!(access.matches(&screen, &original));
        assert!(!access.matches(&other, &original));
        let again = access.open(&screen.device, &screen).expect("reopen");
        assert_eq!(
            opened["agentDevice"]["session"],
            again["agentDevice"]["session"]
        );
        access.open(&other.device, &other).expect("second");
        assert_eq!(access.capture(None).expect("last").target, other);
        assert_eq!(
            access
                .capture(Some("avd:Demo_35"))
                .expect("original id")
                .target,
            screen
        );
        assert!(access.closing(None, true).is_err());
        assert_eq!(access.closing(None, false).expect("all").len(), 2);
        assert_eq!(
            access
                .closing(Some("emulator-5554"), true)
                .expect("one")
                .len(),
            1
        );
        assert!(access.closing(Some("unknown"), true).is_err());
        screen.avd_name = Some("Different".into());
        assert!(!access.matches(&screen, &original));
        access.refresh(&Listing {
            targets: vec![screen, other],
            ..Default::default()
        });
        assert!(access.capture(Some("emulator-5554")).is_err());
        access.remove("emulator-5556");
        assert!(access.capture(None).is_err());
    }
}
