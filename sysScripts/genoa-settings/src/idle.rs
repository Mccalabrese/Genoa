use std::{env, fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::secure_storage::{ensure_private_directory, read_private_string, write_private_string};

pub const MIN_TIMEOUT_SECONDS: u32 = 30;
pub const MAX_TIMEOUT_SECONDS: u32 = 86_400;
const IDLE_SETTINGS_VERSION: u32 = 1;
const MAX_IDLE_SETTINGS_BYTES: usize = 64 * 1024;

/// The compositor whose first-run idle behavior should be preserved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdleProfile {
    /// Niri's managed idle-service defaults.
    Niri,
    /// Sway's managed idle-service defaults.
    Sway,
}

impl IdleProfile {
    /// Returns the former managed-service policy for this compositor.
    #[must_use]
    pub const fn defaults(self) -> IdleSettings {
        match self {
            Self::Niri => IdleSettings {
                dim_after_seconds: 180,
                lock_after_seconds: 600,
                display_off_after_seconds: 660,
                suspend_after_seconds: 1_200,
                inhibit_suspend_while_building: true,
                inhibit_suspend_while_updating: true,
            },
            Self::Sway => IdleSettings {
                dim_after_seconds: 60,
                lock_after_seconds: 240,
                display_off_after_seconds: 300,
                suspend_after_seconds: 600,
                inhibit_suspend_while_building: true,
                inhibit_suspend_while_updating: true,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdleSettings {
    pub dim_after_seconds: u32,
    pub lock_after_seconds: u32,
    pub display_off_after_seconds: u32,
    pub suspend_after_seconds: u32,
    pub inhibit_suspend_while_building: bool,
    pub inhibit_suspend_while_updating: bool,
}

impl Default for IdleSettings {
    fn default() -> Self {
        IdleProfile::Niri.defaults()
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IdleSettingsDocument {
    version: u32,
    profiles: IdleProfiles,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IdleProfiles {
    niri: IdleSettings,
    sway: IdleSettings,
}

impl IdleSettingsDocument {
    const fn defaults() -> Self {
        Self {
            version: IDLE_SETTINGS_VERSION,
            profiles: IdleProfiles {
                niri: IdleProfile::Niri.defaults(),
                sway: IdleProfile::Sway.defaults(),
            },
        }
    }

    fn from_legacy(settings: IdleSettings) -> Self {
        Self {
            version: IDLE_SETTINGS_VERSION,
            profiles: IdleProfiles {
                niri: settings.clone(),
                sway: settings,
            },
        }
    }

    const fn settings(&self, profile: IdleProfile) -> &IdleSettings {
        match profile {
            IdleProfile::Niri => &self.profiles.niri,
            IdleProfile::Sway => &self.profiles.sway,
        }
    }

    const fn settings_mut(&mut self, profile: IdleProfile) -> &mut IdleSettings {
        match profile {
            IdleProfile::Niri => &mut self.profiles.niri,
            IdleProfile::Sway => &mut self.profiles.sway,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != IDLE_SETTINGS_VERSION {
            return Err(format!(
                "unsupported idle settings version {}; expected {IDLE_SETTINGS_VERSION}",
                self.version
            ));
        }
        self.profiles.niri.validate()?;
        self.profiles.sway.validate()
    }
}

enum StoredIdleSettings {
    Versioned(IdleSettingsDocument),
    Legacy(IdleSettings),
}

impl IdleSettings {
    /// Loads this compositor's policy. A valid legacy shared policy is copied
    /// into both compositor profiles using an atomic private-file replacement.
    ///
    /// If migration cannot be saved, the legacy settings remain usable for the
    /// current process and the returned warning explains what needs attention.
    #[must_use]
    pub fn load_for(profile: IdleProfile) -> (Self, Option<String>) {
        let defaults = profile.defaults();
        let path = match config_path() {
            Ok(path) => path,
            Err(error) => return (defaults, Some(error)),
        };
        match read_stored_settings(&path) {
            Ok(None) => (defaults, None),
            Ok(Some(StoredIdleSettings::Versioned(document))) => {
                (document.settings(profile).clone(), None)
            }
            Ok(Some(StoredIdleSettings::Legacy(settings))) => {
                let document = IdleSettingsDocument::from_legacy(settings.clone());
                match write_settings_document(&path, &document) {
                    Ok(()) => (settings, None),
                    Err(error) => (
                        settings,
                        Some(format!(
                            "could not migrate shared idle settings to compositor profiles: {error}"
                        )),
                    ),
                }
            }
            Err(error) => (defaults, Some(error)),
        }
    }

    /// Atomically saves this compositor's policy without modifying the other
    /// compositor profile.
    ///
    /// # Errors
    ///
    /// Returns an error when validation fails, the current state is malformed
    /// or unsafe, or the private atomic replacement cannot be completed.
    pub fn save_for(&self, profile: IdleProfile) -> Result<(), String> {
        self.validate()?;
        let path = config_path()?;
        let mut document = match read_stored_settings(&path)? {
            Some(StoredIdleSettings::Versioned(document)) => document,
            Some(StoredIdleSettings::Legacy(settings)) => {
                IdleSettingsDocument::from_legacy(settings)
            }
            None => IdleSettingsDocument::defaults(),
        };
        *document.settings_mut(profile) = self.clone();
        write_settings_document(&path, &document)
    }

    /// Verifies that every timeout is bounded and the lock sequence is ordered.
    ///
    /// # Errors
    ///
    /// Returns an error when a timeout is out of range or a later action could
    /// occur before its required predecessor.
    pub fn validate(&self) -> Result<(), String> {
        for (name, seconds) in [
            ("Dim display", self.dim_after_seconds),
            ("Lock session", self.lock_after_seconds),
            ("Turn displays off", self.display_off_after_seconds),
            ("Suspend", self.suspend_after_seconds),
        ] {
            if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&seconds) {
                return Err(format!(
                    "{name} must be between {MIN_TIMEOUT_SECONDS} seconds and {MAX_TIMEOUT_SECONDS} seconds"
                ));
            }
        }
        if self.dim_after_seconds >= self.lock_after_seconds {
            return Err("Display dimming must happen before locking".to_string());
        }
        if self.lock_after_seconds >= self.display_off_after_seconds {
            return Err("The session must lock before displays turn off".to_string());
        }
        if self.display_off_after_seconds >= self.suspend_after_seconds {
            return Err("Displays must turn off before the system suspends".to_string());
        }
        Ok(())
    }
}

fn read_stored_settings(path: &std::path::Path) -> Result<Option<StoredIdleSettings>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not inspect {}: {error}", path.display())),
    }
    let contents = read_private_string(path, MAX_IDLE_SETTINGS_BYTES)?;
    parse_stored_settings(&contents).map(Some)
}

fn parse_stored_settings(contents: &str) -> Result<StoredIdleSettings, String> {
    let value = toml::from_str::<toml::Value>(contents)
        .map_err(|error| format!("could not parse idle settings: {error}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| "idle settings must be a TOML table".to_string())?;

    if table.contains_key("version") || table.contains_key("profiles") {
        let document = toml::from_str::<IdleSettingsDocument>(contents)
            .map_err(|error| format!("could not parse versioned idle settings: {error}"))?;
        document.validate()?;
        return Ok(StoredIdleSettings::Versioned(document));
    }

    let legacy_keys = [
        "dim_after_seconds",
        "lock_after_seconds",
        "display_off_after_seconds",
        "suspend_after_seconds",
        "inhibit_suspend_while_building",
        "inhibit_suspend_while_updating",
    ];
    if !legacy_keys.iter().any(|key| table.contains_key(*key)) {
        return Err("idle settings have no version or recognized legacy fields".to_string());
    }
    let settings = toml::from_str::<IdleSettings>(contents)
        .map_err(|error| format!("could not parse legacy idle settings: {error}"))?;
    settings.validate()?;
    Ok(StoredIdleSettings::Legacy(settings))
}

fn write_settings_document(
    path: &std::path::Path,
    document: &IdleSettingsDocument,
) -> Result<(), String> {
    document.validate()?;
    let contents = toml::to_string_pretty(document)
        .map_err(|error| format!("could not encode idle settings: {error}"))?;
    write_private_string(path, &contents)
}

/// Returns the active user's Genoa idle-policy path.
///
/// # Errors
///
/// Returns an error when neither `XDG_CONFIG_HOME` nor `HOME` is available.
pub fn config_path() -> Result<PathBuf, String> {
    let configuration_home = match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config"))
            .ok_or_else(|| "HOME and XDG_CONFIG_HOME are unavailable".to_string())?,
    };
    Ok(configuration_home.join("genoa/idle.toml"))
}

/// Returns a private per-session path inside the user's runtime directory.
///
/// # Errors
///
/// Returns an error when the runtime directory cannot be created or secured.
pub fn runtime_path(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || PathBuf::from(name).components().count() != 1 {
        return Err("the runtime file name must be a single file name".to_string());
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| "XDG_RUNTIME_DIR is unavailable".to_string())?;
    let directory = runtime.join("genoa");
    ensure_private_directory(&directory)?;
    Ok(directory.join(name))
}

/// Stores a small helper value in the private session runtime directory.
///
/// # Errors
///
/// Returns an error when the runtime file cannot be opened, written, or synced.
pub fn write_runtime_value(name: &str, value: &str) -> Result<(), String> {
    let path = runtime_path(name)?;
    write_private_string(&path, value)
}

/// Reads a small private runtime value without following links.
///
/// # Errors
///
/// Returns an error when the named value is missing, unsafe, oversized, or
/// cannot be read.
pub fn read_runtime_value(name: &str) -> Result<String, String> {
    let path = runtime_path(name)?;
    read_private_string(&path, 128)
}

#[cfg(test)]
mod tests {
    use super::{
        IdleProfile, IdleSettings, IdleSettingsDocument, StoredIdleSettings, parse_stored_settings,
    };

    #[test]
    fn defaults_are_safe_and_ordered() {
        assert!(IdleSettings::default().validate().is_ok());
        assert!(IdleProfile::Sway.defaults().validate().is_ok());
    }

    #[test]
    fn rejects_out_of_order_timeouts() {
        let settings = IdleSettings {
            lock_after_seconds: 200,
            dim_after_seconds: 600,
            ..IdleSettings::default()
        };
        assert!(settings.validate().is_err());
    }

    #[test]
    fn legacy_shared_settings_are_copied_to_both_profiles() {
        let legacy = IdleSettings {
            dim_after_seconds: 90,
            lock_after_seconds: 180,
            display_off_after_seconds: 240,
            suspend_after_seconds: 300,
            inhibit_suspend_while_building: false,
            inhibit_suspend_while_updating: false,
        };

        let document = IdleSettingsDocument::from_legacy(legacy.clone());

        assert_eq!(document.settings(IdleProfile::Niri), &legacy);
        assert_eq!(document.settings(IdleProfile::Sway), &legacy);
        assert!(document.validate().is_ok());
    }

    #[test]
    fn saving_one_profile_does_not_change_the_other() {
        let mut document = IdleSettingsDocument::defaults();
        let sway_before = document.settings(IdleProfile::Sway).clone();
        document.settings_mut(IdleProfile::Niri).lock_after_seconds = 720;
        document
            .settings_mut(IdleProfile::Niri)
            .display_off_after_seconds = 780;
        document
            .settings_mut(IdleProfile::Niri)
            .suspend_after_seconds = 900;

        assert_eq!(document.settings(IdleProfile::Sway), &sway_before);
        assert!(document.validate().is_ok());
    }

    #[test]
    fn legacy_and_versioned_documents_are_distinguished() {
        let legacy = r"
            dim_after_seconds = 90
            lock_after_seconds = 180
            display_off_after_seconds = 240
            suspend_after_seconds = 300
        ";
        assert!(matches!(
            parse_stored_settings(legacy),
            Ok(StoredIdleSettings::Legacy(_))
        ));

        let versioned = r"
            version = 1

            [profiles.niri]
            dim_after_seconds = 180
            lock_after_seconds = 600
            display_off_after_seconds = 660
            suspend_after_seconds = 1200

            [profiles.sway]
            dim_after_seconds = 60
            lock_after_seconds = 240
            display_off_after_seconds = 300
            suspend_after_seconds = 600
        ";
        assert!(matches!(
            parse_stored_settings(versioned),
            Ok(StoredIdleSettings::Versioned(_))
        ));
    }

    #[test]
    fn an_unknown_version_is_rejected_without_legacy_fallback() {
        let unsupported = r"
            version = 2

            [profiles.niri]
            dim_after_seconds = 180
            lock_after_seconds = 600
            display_off_after_seconds = 660
            suspend_after_seconds = 1200

            [profiles.sway]
            dim_after_seconds = 60
            lock_after_seconds = 240
            display_off_after_seconds = 300
            suspend_after_seconds = 600
        ";

        assert!(parse_stored_settings(unsupported).is_err());
    }
}
