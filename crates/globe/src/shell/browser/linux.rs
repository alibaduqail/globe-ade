use std::{env, process::Command};

pub(super) const MISSING: &str = "Globe Browser needs Python 3, GTK 3 and WebKitGTK 4.1 version 2.40 or later. On Debian or Ubuntu, install python3-gi, python3-gi-cairo, gir1.2-gtk-3.0 and gir1.2-webkit2-4.1.";

// One argument must fit Linux's per-string exec limit, even on 4 KiB pages.
const SOURCE: &str = include_str!("../../../../../linux/browser/globe_browser.py");
const _: () = assert!(SOURCE.len() <= 104 * 1024);

pub(super) fn command() -> Command {
    let mut process = Command::new("/usr/bin/python3");
    process.args(["-I", "-B", "-c", SOURCE]).current_dir("/");
    desktop_environment(&mut process);
    process
}

fn desktop_environment(process: &mut Command) {
    process.env_clear().env("PATH", "/usr/bin:/bin");
    for key in [
        "HOME",
        "LANG",
        "DISPLAY",
        "XAUTHORITY",
        "WAYLAND_DISPLAY",
        "XDG_SESSION_TYPE",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = env::var_os(key) {
            process.env(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{command, desktop_environment};
    use std::path::Path;

    #[test]
    fn linux_browser_does_not_load_a_helper_or_python_modules_from_the_project() {
        let mut browser = command();
        assert_eq!(browser.get_program(), "/usr/bin/python3");
        assert_eq!(browser.get_current_dir(), Some(Path::new("/")));
        let mut args = browser.get_args();
        assert_eq!(args.next().unwrap(), "-I");
        assert_eq!(args.next().unwrap(), "-B");
        assert_eq!(args.next().unwrap(), "-c");
        assert!(args.next().unwrap().as_encoded_bytes().contains(&b'\n'));
        assert!(args.next().is_none());
        browser
            .env("PYTHONPATH", "/untrusted")
            .env("LD_PRELOAD", "/untrusted/module.so")
            .env("PROVIDER_TOKEN", "synthetic")
            .env("GLOBE_BROWSER_DATA_DIR", "/personal");
        desktop_environment(&mut browser);
        for (name, _) in browser.get_envs() {
            assert!(matches!(
                name.to_str().unwrap(),
                "PATH"
                    | "HOME"
                    | "LANG"
                    | "DISPLAY"
                    | "XAUTHORITY"
                    | "WAYLAND_DISPLAY"
                    | "XDG_SESSION_TYPE"
                    | "XDG_RUNTIME_DIR"
                    | "DBUS_SESSION_BUS_ADDRESS"
            ));
        }
    }
}
