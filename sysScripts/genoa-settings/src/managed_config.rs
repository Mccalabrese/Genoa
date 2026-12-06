//! Generated compositor fragments owned by Genoa Settings.
//!
//! A user's Niri and Sway configuration remains their own.  Each compositor
//! imports one small fragment for the pieces Genoa needs to keep coherent:
//! startup applications, locking, and idle-service activation.  Keeping that
//! boundary in a separate file lets updates repair those integrations without
//! rewriting layout, input, output, rules, or personal keybindings.

use std::{env, fs, path::PathBuf};

use crate::{
    secure_storage::{ensure_private_directory, read_private_string, write_private_string},
    startup::StartupApps,
};

const MAX_MANAGED_CONFIG_BYTES: usize = 64 * 1024;
const NIRI_BLUEMAN_APPLET_PLACEHOLDER: &str = "{{blueman-applet-after-tray}}";
const SWAY_BLUEMAN_APPLET_PLACEHOLDER: &str = "{{blueman-applet}}";
const NIRI_MANAGED_TEMPLATE: &str = include_str!("../data/niri-managed.kdl");
const SWAY_MANAGED_TEMPLATE: &str = include_str!("../data/sway-managed.conf");
const NIRI_BLUEMAN_APPLET: &str =
    "spawn-sh-at-startup \"exec \\\"$HOME/.cargo/bin/genoa-startup\\\" blueman-after-tray\"\n";
const SWAY_BLUEMAN_APPLET: &str = "exec /usr/bin/blueman-applet\n";

/// Renders the current Genoa-owned Niri and Sway config fragments.
///
/// The fragments are private, regular files inside `~/.config/genoa`. Their
/// contents are fully defined by Genoa, so a changed safe file is replaced on
/// refresh. Links, special files, foreign ownership, and oversized files are
/// refused rather than followed or silently overwritten.
///
/// # Errors
///
/// Returns an error when the active user's config directory is unavailable or
/// either generated file cannot be validated and written safely.
pub fn render_managed_compositor_config() -> Result<(), String> {
    let directory = managed_config_directory()?;
    let (niri_startup, sway_startup) = StartupApps::load_all()?;
    render_managed_compositor_config_in(&directory, &niri_startup, &sway_startup)
}

fn render_managed_compositor_config_in(
    directory: &std::path::Path,
    niri_startup: &StartupApps,
    sway_startup: &StartupApps,
) -> Result<(), String> {
    ensure_private_directory(directory)?;
    write_if_changed(
        &directory.join("niri-managed.kdl"),
        &render_niri_managed_config(niri_startup)?,
    )?;
    write_if_changed(
        &directory.join("sway-managed.conf"),
        &render_sway_managed_config(sway_startup)?,
    )
}

fn render_niri_managed_config(startup: &StartupApps) -> Result<String, String> {
    render_startup_template(
        NIRI_MANAGED_TEMPLATE,
        NIRI_BLUEMAN_APPLET_PLACEHOLDER,
        if startup.blueman_applet {
            NIRI_BLUEMAN_APPLET
        } else {
            ""
        },
        "Niri",
    )
}

fn render_sway_managed_config(startup: &StartupApps) -> Result<String, String> {
    render_startup_template(
        SWAY_MANAGED_TEMPLATE,
        SWAY_BLUEMAN_APPLET_PLACEHOLDER,
        if startup.blueman_applet {
            SWAY_BLUEMAN_APPLET
        } else {
            ""
        },
        "Sway",
    )
}

fn render_startup_template(
    template: &str,
    placeholder: &str,
    blueman_applet: &str,
    compositor: &str,
) -> Result<String, String> {
    if template.matches(placeholder).count() != 1 {
        return Err(format!(
            "the {compositor} managed-config template has an invalid Blueman placeholder"
        ));
    }
    Ok(template.replace(placeholder, blueman_applet))
}

fn managed_config_directory() -> Result<PathBuf, String> {
    let config_home = match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config"))
            .ok_or_else(|| "HOME and XDG_CONFIG_HOME are unavailable".to_string())?,
    };
    Ok(config_home.join("genoa"))
}

fn write_if_changed(path: &std::path::Path, contents: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            let existing = read_private_string(path, MAX_MANAGED_CONFIG_BYTES)?;
            if existing == contents {
                return Ok(());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("could not inspect {}: {error}", path.display())),
    }
    write_private_string(path, contents)
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use crate::secure_storage::read_private_string;

    use crate::{idle::IdleProfile, startup::StartupApps};

    use super::{
        render_managed_compositor_config_in, render_niri_managed_config, render_sway_managed_config,
    };

    #[test]
    fn niri_fragment_contains_only_the_managed_integration() -> Result<(), String> {
        let config = render_niri_managed_config(&StartupApps::defaults(IdleProfile::Niri))?;
        assert!(config.contains("genoa-idle activate niri"));
        assert!(config.contains("/usr/local/bin/genoa-lock"));
        assert!(config.contains("exec \\\"$HOME/.cargo/bin/genoa-startup\\\" blueman-after-tray"));
        assert!(!config.contains("window-rule"));
        assert!(!config.contains("output \""));
        Ok(())
    }

    #[test]
    fn sway_fragment_contains_only_the_managed_integration() -> Result<(), String> {
        let config = render_sway_managed_config(&StartupApps::defaults(IdleProfile::Sway))?;
        assert!(config.contains("genoa-idle\" activate sway"));
        assert!(config.contains("/usr/local/bin/genoa-lock"));
        assert!(config.contains("/usr/bin/blueman-applet"));
        assert!(!config.contains("input type:"));
        assert!(!config.contains("output "));
        Ok(())
    }

    #[test]
    fn disabled_blueman_is_not_rendered() -> Result<(), String> {
        let startup = StartupApps {
            blueman_applet: false,
        };
        assert!(!render_niri_managed_config(&startup)?.contains("blueman-applet"));
        assert!(!render_sway_managed_config(&startup)?.contains("blueman-applet"));
        Ok(())
    }

    #[test]
    fn renderer_creates_both_private_fragments() -> Result<(), Box<dyn std::error::Error>> {
        let temporary = tempdir()?;
        let directory = temporary.path().join("genoa");

        let niri = StartupApps::defaults(IdleProfile::Niri);
        let sway = StartupApps::defaults(IdleProfile::Sway);
        render_managed_compositor_config_in(&directory, &niri, &sway)?;

        let niri = read_private_string(&directory.join("niri-managed.kdl"), 64 * 1024)?;
        let sway = read_private_string(&directory.join("sway-managed.conf"), 64 * 1024)?;
        assert!(niri.contains("exec \\\"$HOME/.cargo/bin/genoa-startup\\\" blueman-after-tray"));
        assert!(sway.contains("/usr/bin/blueman-applet"));
        Ok(())
    }
}
