use std::{
    collections::{BTreeMap, HashSet},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uzers::{get_current_uid, get_user_by_uid, os::unix::UserExt};

use crate::secure_storage::{read_private_string, write_private_string};

const SETTINGS_VERSION: u32 = 2;
const SETTINGS_FILE: &str = "drawer.toml";
const WAYBAR_FRAGMENT_FILE: &str = "waybar-drawer.jsonc";
const MAX_SETTINGS_BYTES: usize = 8 * 1024;
const MAX_DESKTOP_FILE_BYTES: u64 = 64 * 1024;
const MAX_DRAWER_ENTRIES: usize = 12;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopApplication {
    pub desktop_id: String,
    pub name: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DrawerDocument {
    version: u32,
    #[serde(default)]
    desktop_ids: Vec<String>,
    #[serde(default)]
    enabled_apps: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DrawerSettings {
    desktop_ids: Vec<String>,
}

impl DrawerSettings {
    /// # Errors
    ///
    /// Returns an error when saved drawer state is unreadable, unsafe, or malformed.
    pub fn load() -> Result<Self, String> {
        let path = settings_path()?;
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("could not inspect {}: {error}", path.display())),
            Ok(_) => {
                let contents = read_private_string(&path, MAX_SETTINGS_BYTES)?;
                let document = toml::from_str::<DrawerDocument>(&contents)
                    .map_err(|error| format!("could not parse {}: {error}", path.display()))?;
                let desktop_ids = match document.version {
                    SETTINGS_VERSION => document.desktop_ids,
                    1 => document
                        .enabled_apps
                        .into_iter()
                        .filter_map(|id| legacy_desktop_id(&id).map(str::to_string))
                        .collect(),
                    version => {
                        return Err(format!(
                            "unsupported app drawer settings version {version}; expected {SETTINGS_VERSION}"
                        ));
                    }
                };
                let settings = Self { desktop_ids };
                settings.validate()?;
                Ok(settings)
            }
        }
    }

    /// # Errors
    ///
    /// Returns an error when an application identifier is invalid or duplicated.
    pub fn from_desktop_ids<I, S>(desktop_ids: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let settings = Self {
            desktop_ids: desktop_ids.into_iter().map(Into::into).collect(),
        };
        settings.validate()?;
        Ok(settings)
    }

    #[must_use]
    pub fn desktop_ids(&self) -> &[String] {
        &self.desktop_ids
    }

    /// # Errors
    ///
    /// Returns an error when the selected applications are invalid or the private
    /// settings and Waybar fragment cannot be atomically written.
    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let document = DrawerDocument {
            version: SETTINGS_VERSION,
            desktop_ids: self.desktop_ids.clone(),
            enabled_apps: Vec::new(),
        };
        let contents = toml::to_string_pretty(&document)
            .map_err(|error| format!("could not encode app drawer settings: {error}"))?;
        write_private_string(&settings_path()?, &contents)?;
        write_private_string(&waybar_fragment_path()?, &render_waybar_fragment(self)?)
    }

    fn validate(&self) -> Result<(), String> {
        if self.desktop_ids.len() > MAX_DRAWER_ENTRIES {
            return Err(format!(
                "an app drawer can have at most {MAX_DRAWER_ENTRIES} shortcuts"
            ));
        }
        let mut seen = HashSet::new();
        for desktop_id in &self.desktop_ids {
            if !is_safe_desktop_id(desktop_id) {
                return Err(format!(
                    "invalid desktop application identifier: {desktop_id}"
                ));
            }
            if !seen.insert(desktop_id) {
                return Err(format!("duplicate app drawer entry: {desktop_id}"));
            }
        }
        Ok(())
    }
}

#[must_use]
pub const fn max_drawer_entries() -> usize {
    MAX_DRAWER_ENTRIES
}

/// Lists visible applications registered with the current desktop session.
#[must_use]
pub fn desktop_applications() -> Vec<DesktopApplication> {
    let mut applications = BTreeMap::new();
    for directory in desktop_application_directories() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(desktop_id) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".desktop"))
                .filter(|id| is_safe_desktop_id(id))
            else {
                continue;
            };
            if applications.contains_key(desktop_id) {
                continue;
            }
            if let Some(application) = read_desktop_application(&path, desktop_id) {
                applications.insert(desktop_id.to_string(), application);
            }
        }
    }
    let mut applications = applications.into_values().collect::<Vec<_>>();
    applications.sort_unstable_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.desktop_id.cmp(&right.desktop_id))
    });
    applications
}

/// # Errors
///
/// Returns an error when the saved drawer state is invalid or its fragment cannot
/// be written beneath Genoa's private configuration directory.
pub fn ensure_waybar_fragment() -> Result<(), String> {
    DrawerSettings::load()?.save()
}

fn settings_path() -> Result<PathBuf, String> {
    Ok(genoa_directory()?.join(SETTINGS_FILE))
}

fn waybar_fragment_path() -> Result<PathBuf, String> {
    Ok(genoa_directory()?.join(WAYBAR_FRAGMENT_FILE))
}

fn genoa_directory() -> Result<PathBuf, String> {
    match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => Ok(PathBuf::from(path).join("genoa")),
        _ => get_user_by_uid(get_current_uid())
            .map(|user| user.home_dir().join(".config/genoa"))
            .ok_or_else(|| "could not determine the current user's home directory".to_string()),
    }
}

fn desktop_application_directories() -> Vec<PathBuf> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            get_user_by_uid(get_current_uid()).map(|user| user.home_dir().join(".local/share"))
        });
    let mut directories = data_home
        .into_iter()
        .map(|path| path.join("applications"))
        .collect::<Vec<_>>();
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|paths| !paths.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    directories.extend(
        data_dirs
            .to_string_lossy()
            .split(':')
            .filter(|path| !path.is_empty())
            .map(|path| Path::new(path).join("applications")),
    );
    directories
}

fn read_desktop_application(path: &Path, desktop_id: &str) -> Option<DesktopApplication> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    let contents = fs::read_to_string(path).ok()?;
    parse_desktop_application(&contents, desktop_id)
}

fn parse_desktop_application(contents: &str, desktop_id: &str) -> Option<DesktopApplication> {
    let mut in_desktop_entry = false;
    let mut name = None;
    let mut application = false;
    let mut hidden = false;
    let mut no_display = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "Name" if !value.trim().is_empty() => name = Some(value.trim().to_string()),
            "Type" => application = value == "Application",
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    (!hidden && !no_display && application).then(|| DesktopApplication {
        desktop_id: desktop_id.to_string(),
        name: name.unwrap_or_else(|| desktop_id.to_string()),
    })
}

fn render_waybar_fragment(settings: &DrawerSettings) -> Result<String, String> {
    let names = desktop_applications()
        .into_iter()
        .map(|application| (application.desktop_id, application.name))
        .collect::<BTreeMap<_, _>>();
    let mut modules = vec![
        "custom/menu".to_string(),
        "custom/browser".to_string(),
        "custom/file_manager".to_string(),
        "custom/tty".to_string(),
    ];
    modules.extend(
        settings
            .desktop_ids
            .iter()
            .enumerate()
            .map(|(index, _)| format!("custom/genoa-app-{index}")),
    );
    let modules = modules
        .iter()
        .map(|module| Ok(format!("    {}", json_string(module)?)))
        .collect::<Result<Vec<_>, String>>()?
        .join(",\n");
    let mut fragment = format!(
        "{{\n\"group/genoa-apps\": {{\n  \"orientation\": \"horizontal\",\n  \"drawer\": {{\n    \"transition-duration\": 500,\n    \"children-class\": \"app-drawer-child\",\n    \"transition-left-to-right\": true\n  }},\n  \"modules\": [\n{modules}\n  ]\n}}"
    );
    for (index, desktop_id) in settings.desktop_ids.iter().enumerate() {
        let name = names
            .get(desktop_id)
            .cloned()
            .unwrap_or_else(|| desktop_id.clone());
        let launch = format!("gtk4-launch {}", shell_quote(desktop_id));
        write!(
            &mut fragment,
            ",\n\"custom/genoa-app-{index}\": {{\n  \"format\": {},\n  \"on-click\": {},\n  \"tooltip\": true,\n  \"tooltip-format\": {}\n}}",
            json_string(&short_label(&name))?,
            json_string(&launch)?,
            json_string(&name)?,
        )
        .map_err(|_| "could not build Waybar config".to_string())?;
    }
    fragment.push_str("\n}\n");
    Ok(fragment)
}

fn json_string(value: &str) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| format!("could not encode Waybar config: {error}"))
}

fn short_label(name: &str) -> String {
    let label = name.chars().take(16).collect::<String>();
    if name.chars().count() > label.chars().count() {
        format!(" {label}… ")
    } else {
        format!(" {label} ")
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn is_safe_desktop_id(desktop_id: &str) -> bool {
    !desktop_id.is_empty()
        && desktop_id.len() <= 128
        && desktop_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn legacy_desktop_id(id: &str) -> Option<&'static str> {
    match id {
        "discord" => Some("discord"),
        "zoom" => Some("zoom"),
        "slack" => Some("slack"),
        "ledger-live" => Some("ledger-live"),
        "vscode" => Some("visual-studio-code"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{DrawerSettings, parse_desktop_application, render_waybar_fragment};

    #[test]
    fn fragment_keeps_base_launchers_and_selected_desktop_apps() -> Result<(), String> {
        let settings = DrawerSettings::from_desktop_ids(["chatgpt", "discord"])?;
        let fragment = render_waybar_fragment(&settings)?;
        assert!(fragment.contains("\"group/genoa-apps\""));
        assert!(fragment.contains("custom/menu"));
        assert!(fragment.contains("custom/tty"));
        assert!(fragment.contains("custom/genoa-app-0"));
        assert!(fragment.contains("gtk4-launch 'chatgpt'"));
        Ok(())
    }

    #[test]
    fn settings_reject_invalid_or_duplicate_desktop_ids() {
        assert!(DrawerSettings::from_desktop_ids(["unknown app"]).is_err());
        assert!(DrawerSettings::from_desktop_ids(["discord", "discord"]).is_err());
    }

    #[test]
    fn desktop_parser_hides_internal_entries() {
        let visible = parse_desktop_application(
            "[Desktop Entry]\nType=Application\nName=Example\n",
            "example",
        );
        assert_eq!(
            visible.map(|application| application.name),
            Some("Example".to_string())
        );
        assert!(
            parse_desktop_application(
                "[Desktop Entry]\nType=Application\nName=Internal\nNoDisplay=true\n",
                "internal",
            )
            .is_none()
        );
    }
}
