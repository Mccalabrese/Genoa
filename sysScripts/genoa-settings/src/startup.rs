//! Per-compositor startup-application settings.
//!
//! Startup applications are user-owned preferences, even though Genoa renders
//! their small compositor fragments.  Keep their state separate from idle
//! policy so changing an app never rewrites sleep settings.

use std::{env, fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    idle::IdleProfile,
    secure_storage::{read_private_string, write_private_string},
};

const STARTUP_SETTINGS_VERSION: u32 = 1;
const MAX_STARTUP_SETTINGS_BYTES: usize = 16 * 1024;

/// Startup applications Genoa can manage for one compositor.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartupApps {
    /// Starts Blueman's `StatusNotifier` applet when the session starts.
    pub blueman_applet: bool,
}

impl StartupApps {
    /// Returns the first-run startup-app policy for a compositor.
    #[must_use]
    pub const fn defaults(_profile: IdleProfile) -> Self {
        Self {
            blueman_applet: true,
        }
    }

    /// Loads the selected compositor's startup-app policy.
    ///
    /// # Errors
    ///
    /// Returns an error when saved startup-app state is malformed or unsafe.
    pub fn load_for(profile: IdleProfile) -> Result<Self, String> {
        let (niri, sway) = Self::load_all()?;
        Ok(match profile {
            IdleProfile::Niri => niri,
            IdleProfile::Sway => sway,
        })
    }

    /// Loads both compositor policies with one bounded TOML parse.
    ///
    /// # Errors
    ///
    /// Returns an error when saved startup-app state is malformed or unsafe.
    pub fn load_all() -> Result<(Self, Self), String> {
        let path = config_path()?;
        match read_document(&path)? {
            Some(document) => Ok((document.profiles.niri, document.profiles.sway)),
            None => Ok((
                Self::defaults(IdleProfile::Niri),
                Self::defaults(IdleProfile::Sway),
            )),
        }
    }

    /// Saves one compositor's startup-app policy without changing the other.
    ///
    /// # Errors
    ///
    /// Returns an error when the requested state or existing state is invalid,
    /// unsafe, or cannot be atomically saved.
    pub fn save_for(&self, profile: IdleProfile) -> Result<(), String> {
        let path = config_path()?;
        let mut document = read_document(&path)?.unwrap_or_else(StartupAppsDocument::defaults);
        match profile {
            IdleProfile::Niri => document.profiles.niri = self.clone(),
            IdleProfile::Sway => document.profiles.sway = self.clone(),
        }
        write_document(&path, &document)
    }
}

impl Default for StartupApps {
    fn default() -> Self {
        Self::defaults(IdleProfile::Niri)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StartupAppsDocument {
    version: u32,
    profiles: StartupAppProfiles,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StartupAppProfiles {
    niri: StartupApps,
    sway: StartupApps,
}

impl StartupAppsDocument {
    const fn defaults() -> Self {
        Self {
            version: STARTUP_SETTINGS_VERSION,
            profiles: StartupAppProfiles {
                niri: StartupApps::defaults(IdleProfile::Niri),
                sway: StartupApps::defaults(IdleProfile::Sway),
            },
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != STARTUP_SETTINGS_VERSION {
            return Err(format!(
                "unsupported startup-app settings version {}; expected {STARTUP_SETTINGS_VERSION}",
                self.version
            ));
        }
        Ok(())
    }
}

fn read_document(path: &std::path::Path) -> Result<Option<StartupAppsDocument>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not inspect {}: {error}", path.display())),
    }
    let contents = read_private_string(path, MAX_STARTUP_SETTINGS_BYTES)?;
    let document = toml::from_str::<StartupAppsDocument>(&contents)
        .map_err(|error| format!("could not parse startup-app settings: {error}"))?;
    document.validate()?;
    Ok(Some(document))
}

fn write_document(path: &std::path::Path, document: &StartupAppsDocument) -> Result<(), String> {
    document.validate()?;
    let contents = toml::to_string_pretty(document)
        .map_err(|error| format!("could not encode startup-app settings: {error}"))?;
    write_private_string(path, &contents)
}

fn config_path() -> Result<PathBuf, String> {
    let configuration_home = match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config"))
            .ok_or_else(|| "HOME and XDG_CONFIG_HOME are unavailable".to_string())?,
    };
    Ok(configuration_home.join("genoa/startup.toml"))
}

#[cfg(test)]
mod tests {
    use super::{IdleProfile, StartupApps, StartupAppsDocument};

    #[test]
    fn defaults_start_blueman_for_both_compositors() {
        assert!(StartupApps::defaults(IdleProfile::Niri).blueman_applet);
        assert!(StartupApps::defaults(IdleProfile::Sway).blueman_applet);
    }

    #[test]
    fn document_rejects_unknown_versions() {
        let mut document = StartupAppsDocument::defaults();
        document.version = 2;
        assert!(document.validate().is_err());
    }

    #[test]
    fn changing_niri_does_not_change_sway() {
        let mut document = StartupAppsDocument::defaults();
        document.profiles.niri.blueman_applet = false;

        assert!(!document.profiles.niri.blueman_applet);
        assert!(document.profiles.sway.blueman_applet);
    }
}
