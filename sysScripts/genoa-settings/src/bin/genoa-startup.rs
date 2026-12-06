//! Small session-start helpers owned by Genoa Settings.
//!
//! These helpers deliberately accept only fixed actions. They are launched by
//! compositor configuration, never with elevated privileges, and avoid a
//! shell so startup arguments cannot become shell syntax.

use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const BUSCTL: &str = "/usr/bin/busctl";
const BLUEMAN_APPLET: &str = "/usr/bin/blueman-applet";
const STATUS_NOTIFIER_WATCHER: &str = "org.kde.StatusNotifierWatcher";
const BLUEMAN_APPLET_BUS_NAME: &str = "org.blueman.Applet";
const WATCHER_WAIT_ATTEMPTS: u8 = 50;
const WATCHER_WAIT_INTERVAL: Duration = Duration::from_millis(100);

fn main() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() != Some("blueman-after-tray") || arguments.next().is_some() {
        eprintln!("usage: genoa-startup blueman-after-tray");
        std::process::exit(2);
    }
    if let Err(error) = start_blueman_after_tray() {
        eprintln!("genoa-startup: {error}");
        std::process::exit(1);
    }
}

fn start_blueman_after_tray() -> Result<(), String> {
    if is_bus_name_owned(BLUEMAN_APPLET_BUS_NAME) {
        return Ok(());
    }

    if wait_for_bus_name(STATUS_NOTIFIER_WATCHER) {
        // The watcher owns its name before it is ready to receive items. Give
        // its event loop one brief turn before Blueman registers with it.
        thread::sleep(WATCHER_WAIT_INTERVAL);
    }

    // A missing watcher should not prevent the Bluetooth applet itself from
    // starting; it remains available through the normal application launcher.
    let error = Command::new(BLUEMAN_APPLET)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .exec();
    Err(format!("could not start {BLUEMAN_APPLET}: {error}"))
}

fn wait_for_bus_name(name: &str) -> bool {
    (0..WATCHER_WAIT_ATTEMPTS).any(|_| {
        if is_bus_name_owned(name) {
            true
        } else {
            thread::sleep(WATCHER_WAIT_INTERVAL);
            false
        }
    })
}

fn is_bus_name_owned(name: &str) -> bool {
    Command::new(BUSCTL)
        .args(["--user", "--quiet", "status", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::{BLUEMAN_APPLET_BUS_NAME, STATUS_NOTIFIER_WATCHER};

    #[test]
    fn bus_names_are_well_known_session_names() {
        assert!(STATUS_NOTIFIER_WATCHER.starts_with("org.kde."));
        assert!(BLUEMAN_APPLET_BUS_NAME.starts_with("org.blueman."));
    }
}
