#[cfg(not(test))]
use globe_core::login_shell;
use globe_core::process::{self, Leftovers, Limit};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use uuid::Uuid;

fn private_capture_dir(folder: &Path) -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    const OWNER_ONLY: u32 = 0o700;
    tempfile::Builder::new()
        .prefix(".globe-capture-")
        .permissions(std::fs::Permissions::from_mode(OWNER_ONLY))
        .tempdir_in(folder)
}

pub(super) fn sdk_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    #[cfg(test)]
    cmd.env("PATH", "/bin:/usr/bin");
    #[cfg(not(test))]
    {
        cmd.env("PATH", login_shell::agent_path());
        for name in [
            "HOME",
            "USER",
            "TMPDIR",
            "LANG",
            "DEVELOPER_DIR",
            "ANDROID_HOME",
            "ANDROID_SDK_ROOT",
            "ANDROID_AVD_HOME",
            "ANDROID_EMULATOR_HOME",
            "ANDROID_USER_HOME",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
    }
    cmd.current_dir("/")
        .env("PWD", "/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

pub(super) fn output(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: u64,
    bytes: usize,
) -> Option<Vec<u8>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let out = process::capture(
        command,
        Duration::from_secs(timeout),
        Limit::Complete(bytes),
        Leftovers::Keep,
        |_| cancel.load(Ordering::Relaxed),
    )
    .ok()?;
    out.status.success().then_some(out.stdout)
}

pub(super) fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 192
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:[]".contains(&b))
}

pub(super) fn shown(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}'|'\u{2066}'..='\u{2069}')
        })
        .take(64)
        .collect()
}

#[derive(Deserialize)]
struct Simulators {
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Simulator {
    udid: String,
    state: String,
    name: String,
    is_available: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Device {
    Simulator(String),
    Android(String),
    Avd(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Running,
    Stopped,
    Unauthorized,
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub device: Device,
    pub name: String,
    pub version: String,
    pub avd_name: Option<String>,
    pub transport_id: Option<u64>,
    pub state: State,
}

impl Target {
    pub fn matches_choice(&self, choice: &Device) -> bool {
        self.device == *choice
            || matches!(choice, Device::Avd(name)
            if matches!(&self.device, Device::Android(id) if is_emulator(id))
                && self.avd_name.as_ref() == Some(name))
    }

    pub fn display_name(&self) -> String {
        match &self.device {
            Device::Android(id) => format!("{} · {id}", self.name),
            Device::Simulator(_) => format!("{} · {}", self.name, self.version),
            Device::Avd(_) => self.name.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Listing {
    pub targets: Vec<Target>,
    pub issues: Vec<&'static str>,
    pub ios_available: bool,
    pub android_available: bool,
}

#[derive(Clone, Default)]
pub(super) struct Service {
    xcrun: Option<PathBuf>,
    adb: Option<PathBuf>,
    emulator: Option<PathBuf>,
}

impl Service {
    #[cfg(not(test))]
    pub fn locate(projects: &[PathBuf]) -> Self {
        login_shell::wait();
        let sdk = std::env::var_os("ANDROID_HOME")
            .or_else(|| std::env::var_os("ANDROID_SDK_ROOT"))
            .map(PathBuf::from)
            .or_else(|| {
                dirs::home_dir().map(|p| {
                    p.join(if cfg!(target_os = "macos") {
                        "Library/Android/sdk"
                    } else {
                        "Android/Sdk"
                    })
                })
            })
            .filter(|p| p.is_absolute());
        let tool = |name, path| {
            login_shell::find(name)
                .or_else(|| sdk.as_ref().map(|p| p.join(path)).filter(|p| p.is_file()))
                .and_then(|p| p.canonicalize().ok())
                .filter(|p| !projects.iter().any(|root| p.starts_with(root)))
        };
        Self {
            xcrun: cfg!(target_os = "macos")
                .then(|| PathBuf::from("/usr/bin/xcrun"))
                .filter(|p| p.is_file()),
            adb: tool("adb", "platform-tools/adb"),
            emulator: tool("emulator", "emulator/emulator"),
        }
    }
    #[cfg(test)]
    pub fn locate(_projects: &[PathBuf]) -> Self {
        Self::default()
    }

    pub fn discover(&self, cancel: &AtomicBool) -> Listing {
        self.scan(None, cancel)
    }

    fn scan(&self, only: Option<&Device>, cancel: &AtomicBool) -> Listing {
        let mut listing = Listing::default();
        if let Some(xcrun) = &self.xcrun
            && matches!(only, None | Some(Device::Simulator(_)))
        {
            let data = output(
                sdk_command(xcrun).args(["simctl", "list", "devices", "available", "--json"]),
                cancel,
                12,
                4 << 20,
            );
            if let Some(sims) = data.and_then(|b| serde_json::from_slice::<Simulators>(&b).ok()) {
                listing.ios_available = true;
                for (runtime, devices) in sims.devices {
                    let Some(version) =
                        runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")
                    else {
                        continue;
                    };
                    for sim in devices {
                        if sim.is_available == Some(false) || Uuid::try_parse(&sim.udid).is_err() {
                            continue;
                        }
                        let state = match sim.state.as_str() {
                            "Booted" => State::Running,
                            "Shutdown" => State::Stopped,
                            _ => State::Offline,
                        };
                        let name = shown(&sim.name);
                        listing.targets.push(Target {
                            device: Device::Simulator(sim.udid),
                            name: if name.trim().is_empty() {
                                "iOS Simulator".into()
                            } else {
                                name
                            },
                            version: format!("iOS {}", shown(&version.replace('-', "."))),
                            avd_name: None,
                            transport_id: None,
                            state,
                        });
                    }
                }
            } else {
                listing.issues.push("Xcode could not list simulators. Install an iOS runtime and check the active developer directory.")
            }
        } else if only.is_none() && cfg!(target_os = "macos") {
            listing
                .issues
                .push("Install Xcode to manage iOS simulators.")
        }
        let mut running = HashSet::new();
        if let Some(adb) = &self.adb
            && matches!(only, None | Some(Device::Android(_)))
        {
            if let Some(data) = output(
                sdk_command(adb).args(["devices", "-l"]),
                cancel,
                12,
                1 << 20,
            ) {
                listing.android_available = true;
                let mut probes = 0;
                for line in String::from_utf8_lossy(&data).lines() {
                    let mut parts = line.split_whitespace();
                    let Some(id) = parts.next().filter(|id| safe_id(id)) else {
                        continue;
                    };
                    if matches!(only, Some(Device::Android(serial)) if id != serial) {
                        continue;
                    }
                    let state = match parts.next() {
                        Some("device") => State::Running,
                        Some("unauthorized") => State::Unauthorized,
                        Some("offline") => State::Offline,
                        _ => continue,
                    };
                    let transport_id = parts
                        .clone()
                        .find_map(|s| s.strip_prefix("transport_id:")?.parse().ok());
                    let model = parts
                        .find_map(|s| s.strip_prefix("model:"))
                        .map(|s| shown(&s.replace('_', " ")))
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| "Android".into());
                    let mut avd_name = None;
                    if self.emulator.is_some()
                        && is_emulator(id)
                        && state == State::Running
                        && probes < 6
                    {
                        probes += 1;
                        if let Some(data) = output(
                            sdk_command(adb).args(["-s", id, "emu", "avd", "name"]),
                            cancel,
                            2,
                            512,
                        ) && let Some(name) = String::from_utf8_lossy(&data)
                            .lines()
                            .next()
                            .map(str::trim)
                            .filter(|n| safe_id(n))
                        {
                            running.insert(name.to_owned());
                            avd_name = Some(name.to_owned());
                        }
                    }
                    listing.targets.push(Target {
                        device: Device::Android(id.into()),
                        name: model,
                        version: String::new(),
                        avd_name,
                        transport_id,
                        state,
                    });
                }
            } else {
                listing
                    .issues
                    .push("ADB could not list Android devices. Check Android SDK Platform-Tools.")
            }
        } else if only.is_none() {
            listing
                .issues
                .push("Install Android SDK Platform-Tools to connect to Android devices.")
        }
        if let Some(emulator) = &self.emulator
            && only.is_none()
        {
            if let Some(data) = output(sdk_command(emulator).arg("-list-avds"), cancel, 10, 1 << 20)
            {
                for id in String::from_utf8_lossy(&data)
                    .lines()
                    .map(str::trim)
                    .filter(|id| safe_id(id) && !running.contains(*id))
                {
                    listing.targets.push(Target {
                        device: Device::Avd(id.into()),
                        name: shown(id),
                        version: String::new(),
                        avd_name: None,
                        transport_id: None,
                        state: State::Stopped,
                    });
                }
            } else {
                listing
                    .issues
                    .push("Android Emulator could not list your virtual devices.")
            }
        }
        listing.targets.sort_by_key(|t| t.state != State::Running);
        listing
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

pub(super) struct Frame {
    pub png: Vec<u8>,
    pub preview: image::DynamicImage,
    pub size: (u32, u32),
}

impl Frame {
    pub fn read(file: &Path) -> Result<Self, &'static str> {
        use std::io::Read;
        let mut png = Vec::new();
        std::fs::File::open(file)
            .and_then(|f| f.take((LIMIT + 1) as u64).read_to_end(&mut png))
            .map_err(|_| FAILED)?;
        let image = decode(&png)?;
        Ok(Self::new(png, image))
    }

    fn new(png: Vec<u8>, image: image::DynamicImage) -> Self {
        let size = (image.width(), image.height());
        let preview = if size.0.max(size.1) > 1024 {
            image.thumbnail(1024, 1024)
        } else {
            image
        };
        Self { png, preview, size }
    }
}

impl Service {
    fn command(&self, id: &Device) -> Result<Command, &'static str> {
        let program = match id {
            Device::Simulator(udid) if Uuid::try_parse(udid).is_ok() => self.xcrun.as_ref(),
            Device::Android(serial) if safe_id(serial) => self.adb.as_ref(),
            Device::Avd(name) if safe_id(name) => self.emulator.as_ref(),
            _ => None,
        }
        .ok_or("Choose a device from a fresh scan.")?;
        let mut command = sdk_command(program);
        match id {
            Device::Simulator(_) => command.arg("simctl"),
            Device::Android(serial) => command.args(["-s", serial]),
            Device::Avd(name) => command.args(["-avd", name]),
        };
        Ok(command)
    }

    pub fn frame(&self, id: &Device, cancel: &AtomicBool) -> Result<Frame, &'static str> {
        let (png, image) = self.capture(id, self.command(id)?, cancel)?;
        Ok(Frame::new(png, image))
    }

    fn verify_target(&self, target: &Target, cancel: &AtomicBool) -> Result<(), &'static str> {
        if target.state != State::Running
            || !self
                .scan(Some(&target.device), cancel)
                .targets
                .contains(target)
        {
            return Err("The selected device changed. Refresh with device_list.");
        }
        Ok(())
    }

    pub fn shareable_frame(
        &self,
        target: &Target,
        cancel: &AtomicBool,
    ) -> Result<Frame, &'static str> {
        use globe_core::session::attachments::MAX_IMAGE_BYTES;
        use image::{DynamicImage, ImageFormat, Rgba, RgbaImage, imageops};
        use std::io::Cursor;

        self.verify_target(target, cancel)?;
        // Android can reuse the same wireless address or emulator port on reconnect.
        let command = if let (Some(adb), Some(transport)) = (&self.adb, target.transport_id) {
            let mut command = sdk_command(adb);
            command.arg("-t").arg(transport.to_string());
            command
        } else {
            self.command(&target.device)?
        };
        let (_, image) = self.capture(&target.device, command, cancel)?;
        // A device may encode private metadata or hidden colors under transparent pixels.
        let pixels = if image.color().has_alpha() {
            let mut page = RgbaImage::from_pixel(image.width(), image.height(), Rgba([255; 4]));
            imageops::overlay(&mut page, &image.into_rgba8(), 0, 0);
            DynamicImage::ImageRgba8(page).into_rgb8()
        } else {
            image.into_rgb8()
        };
        let mut picture = DynamicImage::ImageRgb8(pixels);
        let mut png = Vec::new();
        for side in [2576, 1024] {
            if cancel.load(Ordering::Relaxed) {
                return Err("Capture cancelled.");
            }
            if picture.width().max(picture.height()) > side {
                picture = picture.thumbnail(side, side);
            }
            png.clear();
            picture
                .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
                .map_err(|_| "Could not prepare the screenshot.")?;
            if png.len() <= MAX_IMAGE_BYTES {
                return Ok(Frame::new(png, picture));
            }
        }
        Err("This screenshot is too large to share.")
    }

    fn capture(
        &self,
        id: &Device,
        mut command: Command,
        cancel: &AtomicBool,
    ) -> Result<(Vec<u8>, image::DynamicImage), &'static str> {
        use std::io::Read;
        let png = match id {
            Device::Android(_) => output(
                command.args(["exec-out", "screencap", "-p"]),
                cancel,
                10,
                LIMIT,
            )
            .ok_or(FAILED)?,
            Device::Simulator(udid) => {
                let scratch = private_capture_dir(&std::env::temp_dir()).map_err(|_| FAILED)?;
                let file = scratch.path().join("frame.png");
                command
                    .args(["io", udid, "screenshot", "--type=png"])
                    .arg(&file);
                output(&mut command, cancel, 12, 128 << 10).ok_or(FAILED)?;
                let mut png = Vec::new();
                std::fs::File::open(&file)
                    .and_then(|f| f.take((LIMIT + 1) as u64).read_to_end(&mut png))
                    .map_err(|_| FAILED)?;
                png
            }
            Device::Avd(_) => return Err("Start the emulator and choose the running device."),
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(FAILED);
        }
        let image = decode(&png)?;
        Ok((png, image))
    }
}

const LIMIT: usize = 32 << 20;
const FAILED: &str =
    "Could not capture the screen. Check the device is running and unlocked, then try again.";

/// A screenshot from a device is untrusted, so its size is checked before it is decoded.
fn decode(png: &[u8]) -> Result<image::DynamicImage, &'static str> {
    use image::{ImageDecoder as _, ImageFormat, ImageReader, Limits};
    use std::io::Cursor;
    const LARGE: &str = "This screen is too large to preview safely.";
    if png.len() > LIMIT {
        return Err(LARGE);
    }
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 << 20);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| FAILED)?;
    let size = decoder.dimensions();
    if size.0 == 0
        || size.1 == 0
        || u64::from(size.0) * u64::from(size.1) > 16_000_000
        || decoder.total_bytes() > 64 << 20
    {
        return Err(LARGE);
    }
    image::DynamicImage::from_decoder(decoder).map_err(|_| FAILED)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Key {
    Home,
    Back,
    Recents,
    Enter,
    Delete,
}

#[derive(Debug, Clone)]
pub(super) enum Action {
    Start,
    ShutDown,
    ShowSimulator,
    Dark(bool),
    Contrast(bool),
    Rotation(Option<u8>),
    Key(Key),
    Text(String),
    Gesture {
        size: (u32, u32),
        from: (u32, u32),
        to: (u32, u32),
        millis: u32,
    },
}

impl Service {
    pub fn boot(
        &self,
        chosen: &Device,
        cancel: &AtomicBool,
    ) -> Result<(Listing, Target), &'static str> {
        if matches!(chosen, Device::Avd(_)) && self.adb.is_none() {
            return Err("Install Android SDK Platform-Tools before opening an emulator.");
        }
        self.act(chosen, &Action::Start, cancel)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        for _ in 0..30 {
            if cancel.load(Ordering::Relaxed) || std::time::Instant::now() >= deadline {
                break;
            }
            let listing = self.discover(cancel);
            let mut matching = listing
                .targets
                .iter()
                .filter(|target| target.state == State::Running && target.matches_choice(chosen));
            if let Some(running) = matching.next().cloned() {
                if matching.next().is_some() {
                    return Err(
                        "More than one emulator matches this name. Choose its running id in device_list.",
                    );
                }
                return Ok((listing, running));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Err("Start requested, but the device is not ready. Refresh with device_list.")
    }

    pub fn shutdown(&self, target: &Target, cancel: &AtomicBool) -> Result<(), &'static str> {
        if !matches!(&target.device, Device::Simulator(_))
            && !matches!(&target.device, Device::Android(serial) if is_emulator(serial))
        {
            return Err("Only a simulator or emulator can be shut down.");
        }
        self.verify_target(target, cancel)?;
        self.act(&target.device, &Action::ShutDown, cancel)
    }

    pub fn act(
        &self,
        id: &Device,
        action: &Action,
        cancel: &AtomicBool,
    ) -> Result<(), &'static str> {
        const UNSUPPORTED: &str = "This action is unavailable for the selected device.";
        const FAILED: &str = "The device did not accept the action. Check its state and permissions, then try again.";
        if cancel.load(Ordering::Relaxed) {
            return Err(FAILED);
        }
        let mut command = self.command(id)?;
        let mut timeout = 12;
        match (id, action) {
            (Device::Simulator(udid), Action::Start) => {
                command.args(["boot", udid]);
                timeout = 125;
            }
            (Device::Simulator(udid), Action::ShutDown) => {
                command.args(["shutdown", udid]);
            }
            #[cfg(all(target_os = "macos", not(test)))]
            (Device::Simulator(udid), Action::ShowSimulator) => {
                command = sdk_command(Path::new("/usr/bin/open"));
                command.args(["-a", "Simulator", "--args", "-CurrentDeviceUDID", udid]);
            }
            (Device::Simulator(udid), Action::Dark(on)) => {
                command.args(["ui", udid, "appearance", if *on { "dark" } else { "light" }]);
            }
            (Device::Simulator(udid), Action::Contrast(on)) => {
                command.args([
                    "ui",
                    udid,
                    "increase_contrast",
                    if *on { "enabled" } else { "disabled" },
                ]);
            }
            (Device::Avd(_), Action::Start) => {
                command.stdout(Stdio::null());
                let (started, wait) = std::sync::mpsc::sync_channel(1);
                std::thread::Builder::new()
                    .name("android-emulator".into())
                    .spawn(move || {
                        if let Ok(mut child) = command.spawn() {
                            let _ = started.send(());
                            let _ = child.wait();
                        }
                    })
                    .map_err(|_| FAILED)?;
                return wait
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| "Could not launch Android Emulator.");
            }
            (Device::Android(serial), Action::ShutDown) if is_emulator(serial) => {
                command.args(["emu", "kill"]);
            }
            (Device::Android(_), Action::Dark(on)) => {
                command.args([
                    "shell",
                    "cmd",
                    "uimode",
                    "night",
                    if *on { "yes" } else { "no" },
                ]);
            }
            (Device::Android(_), Action::Rotation(angle)) => {
                command.args(["shell", "wm", "user-rotation"]);
                match angle {
                    None => command.arg("free"),
                    Some(n @ 0..=3) => command.arg("lock").arg(n.to_string()),
                    _ => return Err(UNSUPPORTED),
                };
            }
            (Device::Android(_), Action::Key(key)) => {
                let value = match key {
                    Key::Back => "KEYCODE_BACK",
                    Key::Home => "KEYCODE_HOME",
                    Key::Recents => "KEYCODE_APP_SWITCH",
                    Key::Enter => "KEYCODE_ENTER",
                    Key::Delete => "KEYCODE_DEL",
                };
                command.args(["shell", "input", "keyevent", value]);
            }
            (Device::Android(_), Action::Text(text)) => {
                // adb shell joins its arguments into a command on the device.
                if text.is_empty()
                    || text.len() > 256
                    || !text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" ._@-+,/:".contains(&b))
                {
                    return Err(
                        "Send up to 256 letters, digits, spaces or . _ @ - + , / : using the English keyboard.",
                    );
                }
                command.args(["shell", "input", "text", &text.replace(' ', "%s")]);
            }
            (
                Device::Android(_),
                Action::Gesture {
                    size,
                    from,
                    to,
                    millis,
                },
            ) => {
                if [from, to]
                    .into_iter()
                    .any(|p| p.0 >= size.0 || p.1 >= size.1)
                {
                    return Err(UNSUPPORTED);
                }
                command.args(["shell", "input"]);
                if from == to {
                    command.args(["tap", &from.0.to_string(), &from.1.to_string()]);
                } else {
                    command.args([
                        "swipe",
                        &from.0.to_string(),
                        &from.1.to_string(),
                        &to.0.to_string(),
                        &to.1.to_string(),
                        &(*millis).clamp(100, 1800).to_string(),
                    ]);
                }
            }
            _ => return Err(UNSUPPORTED),
        }
        output(&mut command, cancel, timeout, 128 << 10)
            .map(drop)
            .ok_or(FAILED)
    }
}
pub(super) fn is_emulator(serial: &str) -> bool {
    serial
        .strip_prefix("emulator-")
        .is_some_and(|port| port.parse::<u16>().is_ok())
}
#[path = "recording.rs"]
mod recording;
pub(super) use recording::Recording;
#[cfg(test)]
impl Service {
    pub fn scripted(adb: PathBuf) -> Self {
        Self {
            adb: Some(adb),
            ..Default::default()
        }
    }
}
#[path = "wireless.rs"]
mod wireless;
pub(super) use wireless::Endpoint;
