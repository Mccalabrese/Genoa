//! Generated compositor fragments owned by Genoa Settings.
//!
//! A user's Niri and Sway configuration remains their own.  Each compositor
//! imports one small fragment for the pieces Genoa needs to keep coherent:
//! startup applications, locking, and idle-service activation.  Keeping that
//! boundary in a separate file lets updates repair those integrations without
//! rewriting layout, input, output, rules, or personal keybindings.

use std::{env, fs, path::PathBuf};

use crate::secure_storage::{ensure_private_directory, read_private_string, write_private_string};

const MAX_MANAGED_CONFIG_BYTES: usize = 64 * 1024;
const NIRI_MANAGED_CONFIG: &str = include_str!("../data/niri-managed.kdl");
const SWAY_MANAGED_CONFIG: &str = include_str!("../data/sway-managed.conf");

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
    render_managed_compositor_config_in(&directory)
}

fn render_managed_compositor_config_in(directory: &std::path::Path) -> Result<(), String> {
    ensure_private_directory(directory)?;
    write_if_changed(&directory.join("niri-managed.kdl"), NIRI_MANAGED_CONFIG)?;
    write_if_changed(&directory.join("sway-managed.conf"), SWAY_MANAGED_CONFIG)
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

    use super::{NIRI_MANAGED_CONFIG, SWAY_MANAGED_CONFIG, render_managed_compositor_config_in};

    #[test]
    fn niri_fragment_contains_only_the_managed_integration() {
        assert!(NIRI_MANAGED_CONFIG.contains("genoa-idle activate niri"));
        assert!(NIRI_MANAGED_CONFIG.contains("/usr/local/bin/genoa-lock"));
        assert!(!NIRI_MANAGED_CONFIG.contains("window-rule"));
        assert!(!NIRI_MANAGED_CONFIG.contains("output \""));
    }

    #[test]
    fn sway_fragment_contains_only_the_managed_integration() {
        assert!(SWAY_MANAGED_CONFIG.contains("genoa-idle\" activate sway"));
        assert!(SWAY_MANAGED_CONFIG.contains("/usr/local/bin/genoa-lock"));
        assert!(!SWAY_MANAGED_CONFIG.contains("input type:"));
        assert!(!SWAY_MANAGED_CONFIG.contains("output "));
    }

    #[test]
    fn renderer_creates_both_private_fragments() -> Result<(), Box<dyn std::error::Error>> {
        let temporary = tempdir()?;
        let directory = temporary.path().join("genoa");

        render_managed_compositor_config_in(&directory)?;

        assert_eq!(
            read_private_string(&directory.join("niri-managed.kdl"), 64 * 1024)?,
            NIRI_MANAGED_CONFIG
        );
        assert_eq!(
            read_private_string(&directory.join("sway-managed.conf"), 64 * 1024)?,
            SWAY_MANAGED_CONFIG
        );
        Ok(())
    }
}
