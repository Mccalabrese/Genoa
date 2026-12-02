//! Rfkill Manager (rfkill-manager)
//! Zero-Config Version
//!
//! Responsibilities:
//! 1. Check/Toggle Airplane Mode via `rfkill`.
//! 2. Output simple JSON for bars (class: "on"/"off").
//! 3. Send system notification on toggle.
//! 4. Signal Waybar (SIGRTMIN+10) to update immediately.

use anyhow::{Context, Result, bail};
use notify_rust::Notification;
use serde::{Deserialize, Serialize};
use std::env;
use std::process::Command;

// --- HARDCODED DEFAULTS ---
// No need to configure these. They are standard.
const WAYBAR_SIGNAL: i32 = 10;
const NOTIFICATION_ICON: &str = "airplane-mode-symbolic"; // Uses system theme icon
const RFKILL_PATH: &str = "/usr/bin/rfkill";

#[derive(Debug, Deserialize)]
struct RfkillResponse {
    #[serde(default)]
    rfkilldevices: Vec<RfkillDevice>,
}

#[derive(Debug, Deserialize)]
struct RfkillDevice {
    soft: String,
}

#[derive(Debug, Serialize)]
struct StatusOutput {
    text: &'static str,
    class: &'static str,
    tooltip: &'static str,
}

// --- System Logic ---

/// Queries rfkill's stable JSON output. Airplane Mode means every detected
/// radio is soft-blocked; an intentionally disabled Bluetooth device alone
/// must not masquerade as a system-wide radio shutdown.
fn is_airplane_mode_active() -> Result<bool> {
    let output = Command::new(RFKILL_PATH)
        .args(["--json", "--output", "TYPE,SOFT"])
        .output()
        .context("Failed to run rfkill")?;

    if !output.status.success() {
        bail!(
            "rfkill failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if !output.stderr.is_empty() {
        bail!(
            "rfkill reported an error: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    airplane_mode_from_json(&output.stdout)
}

fn airplane_mode_from_json(stdout: &[u8]) -> Result<bool> {
    let response: RfkillResponse =
        serde_json::from_slice(stdout).context("rfkill returned invalid JSON")?;
    Ok(!response.rfkilldevices.is_empty()
        && response
            .rfkilldevices
            .iter()
            .all(|device| device.soft.eq_ignore_ascii_case("blocked")))
}

fn status_output(blocked: bool) -> StatusOutput {
    if blocked {
        StatusOutput {
            text: "✈",
            class: "on",
            tooltip: "Airplane Mode: Active",
        }
    } else {
        StatusOutput {
            text: "",
            class: "off",
            tooltip: "Airplane Mode: Inactive",
        }
    }
}

fn print_status(blocked: bool) -> Result<()> {
    println!("{}", serde_json::to_string(&status_output(blocked))?);
    Ok(())
}

// --- Modes ---

fn run_status() -> Result<()> {
    print_status(is_airplane_mode_active()?)
}

fn run_toggle() -> Result<bool> {
    let airplane_mode_active = is_airplane_mode_active().context("Failed to check state")?;
    let (action, expected_active, body) = if airplane_mode_active {
        ("unblock", false, "Airplane Mode: OFF")
    } else {
        ("block", true, "Airplane Mode: ON")
    };

    let status = Command::new(RFKILL_PATH)
        .args([action, "all"])
        .status()
        .with_context(|| format!("Failed to run rfkill {action} all"))?;
    if !status.success() {
        bail!("rfkill {action} all failed with {status}");
    }

    let observed_active =
        is_airplane_mode_active().context("Failed to verify rfkill state after toggle")?;
    if observed_active != expected_active {
        bail!(
            "rfkill {action} all completed, but Airplane Mode is still {}",
            if observed_active {
                "active"
            } else {
                "inactive"
            }
        );
    }

    // Notify only after the command's resulting state has been verified.
    let _ = Notification::new()
        .summary("Network Manager")
        .body(body)
        .icon(NOTIFICATION_ICON)
        .show();

    // Signal Waybar (harmless if Waybar is not running).
    // Refreshes the icon instantly without waiting for poll interval
    let sig_rtmin = 34;
    let signal = sig_rtmin + WAYBAR_SIGNAL;
    let _ = Command::new("pkill")
        .arg(format!("-{}", signal))
        .arg("-x")
        .arg("waybar")
        .status();

    Ok(observed_active)
}

// --- Main ---

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("--status") => run_status(),
        Some("--toggle") | None => {
            let blocked = match run_toggle() {
                Ok(blocked) => blocked,
                Err(error) => {
                    let _ = Notification::new()
                        .summary("Airplane Mode Error")
                        .body(&error.to_string())
                        .show();
                    return Err(error);
                }
            };
            print_status(blocked)
        }
        _ => {
            println!("Usage: rfkill-manager [--status | --toggle]");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_status_ignores_a_single_disabled_radio() {
        let json = br#"{"rfkilldevices":[{"type":"wlan","soft":"unblocked"},{"type":"bluetooth","soft":"blocked"}]}"#;
        assert!(!airplane_mode_from_json(json).unwrap());
    }

    #[test]
    fn json_status_detects_all_radios_soft_blocked() {
        let json = br#"{"rfkilldevices":[{"type":"wlan","soft":"blocked"},{"type":"bluetooth","soft":"blocked"}]}"#;
        assert!(airplane_mode_from_json(json).unwrap());
    }

    #[test]
    fn json_status_handles_an_empty_device_list() {
        assert!(!airplane_mode_from_json(br#"{"rfkilldevices":[]}"#).unwrap());
    }

    #[test]
    fn malformed_json_is_an_error_not_an_inactive_state() {
        assert!(airplane_mode_from_json(b"not json").is_err());
    }
}
