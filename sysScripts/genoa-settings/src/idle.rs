use std::{env, fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::secure_storage::{ensure_private_directory, read_private_string, write_private_string};

pub const MIN_TIMEOUT_SECONDS: u32 = 30;
pub const MAX_TIMEOUT_SECONDS: u32 = 86_400;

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
#[serde(default)]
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

impl IdleSettings {
    fn load_saved() -> Result<Option<Self>, String> {
        let path = config_path()?;
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("could not inspect {}: {error}", path.display())),
        }
        let contents = read_private_string(&path, 64 * 1024)?;
        let settings = toml::from_str::<Self>(&contents)
            .map_err(|error| format!("could not parse {}: {error}", path.display()))?;
        settings.validate()?;
        Ok(Some(settings))
    }

    /// Loads the saved policy, preserving `defaults` until its first save.
    ///
    /// An unreadable, malformed, or unsafe saved policy is replaced in memory
    /// with `defaults`; the accompanying warning is safe to show to the user.
    #[must_use]
    pub fn load_or_default(defaults: Self) -> (Self, Option<String>) {
        match Self::load_saved() {
            Ok(Some(settings)) => (settings, None),
            Ok(None) => (defaults, None),
            Err(error) => (defaults, Some(error)),
        }
    }

    /// Atomically persists a validated idle policy for the active user.
    ///
    /// # Errors
    ///
    /// Returns an error when validation, directory preparation, or atomic file
    /// replacement fails.
    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let path = config_path()?;
        let contents = toml::to_string_pretty(self)
            .map_err(|error| format!("could not encode idle settings: {error}"))?;
        write_private_string(&path, &contents)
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
    use super::{IdleProfile, IdleSettings};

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
}
