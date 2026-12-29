use std::{
    collections::{BTreeMap, HashSet},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uzers::{get_current_uid, get_user_by_uid, os::unix::UserExt};

use crate::{
    drawer_icons::{self, icon_path},
    secure_storage::{read_private_string, write_private_string},
};

const SETTINGS_VERSION: u32 = 6;
const SETTINGS_FILE: &str = "drawer.toml";
const WAYBAR_FRAGMENT_FILE: &str = "waybar-drawer.jsonc";
const MAX_SETTINGS_BYTES: usize = 8 * 1024;
const MAX_DESKTOP_FILE_BYTES: u64 = 64 * 1024;
const MAX_DRAWER_ENTRIES: usize = 12;
const BASE_DRAWER_MODULES: &[&str] = &[
    "custom/menu",
    "custom/browser",
    "custom/file_manager",
    "custom/tty",
    "custom/vnc",
];
pub const AUTOMATIC_WIDGET_ID: &str = "automatic";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopApplication {
    pub desktop_id: String,
    pub name: String,
    icon_name: Option<String>,
    drawer_eligible: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct DrawerItem {
    pub widget_id: String,
    pub desktop_id: String,
}

struct DrawerWidget {
    id: &'static str,
    bundled_equivalent: Option<&'static str>,
    icon_name: &'static str,
}

#[derive(Clone, Copy)]
struct AutomaticDrawerApplication {
    desktop_ids: &'static [&'static str],
    module: Option<&'static str>,
}

const DRAWER_WIDGETS: &[DrawerWidget] = &[
    DrawerWidget {
        id: "application",
        bundled_equivalent: None,
        icon_name: "applications-system-symbolic",
    },
    DrawerWidget {
        id: "terminal",
        bundled_equivalent: Some("bundled:utilities_terminal"),
        icon_name: "utilities-terminal-symbolic",
    },
    DrawerWidget {
        id: "tools",
        bundled_equivalent: None,
        icon_name: "applications-engineering-symbolic",
    },
    DrawerWidget {
        id: "media",
        bundled_equivalent: None,
        icon_name: "multimedia-player-symbolic",
    },
    DrawerWidget {
        id: "games",
        bundled_equivalent: Some("bundled:games"),
        icon_name: "input-gaming-symbolic",
    },
];

const AUTOMATIC_DRAWER_APPLICATIONS: &[AutomaticDrawerApplication] = &[
    AutomaticDrawerApplication {
        desktop_ids: &["discord"],
        module: Some("custom/discord"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["com.github.th-ch.youtube-music", "youtube-music"],
        module: Some("custom/ytm"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["ledger-live", "ledger-live-desktop"],
        module: Some("custom/ledger"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["slack"],
        module: Some("custom/slack"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["visual-studio-code", "code"],
        module: Some("custom/vscode"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["zoom", "Zoom"],
        module: Some("custom/zoom"),
    },
    AutomaticDrawerApplication {
        desktop_ids: &["sparrow", "com.sparrowwallet.Sparrow"],
        module: None,
    },
];

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DrawerDocument {
    version: u32,
    #[serde(default)]
    items: Vec<DrawerItem>,
    #[serde(default)]
    desktop_ids: Vec<String>,
    #[serde(default)]
    enabled_apps: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DrawerSettings {
    items: Vec<DrawerItem>,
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
                let items = match document.version {
                    SETTINGS_VERSION => document.items,
                    5 => with_automatic_apps(
                        document
                            .items
                            .into_iter()
                            .filter(|item| !is_seeded_sparrow_item(item)),
                    ),
                    4 | 3 => with_automatic_apps(document.items.into_iter().map(migrate_v3_item)),
                    2 => with_automatic_apps(
                        document.desktop_ids.into_iter().map(generic_drawer_item),
                    ),
                    1 => with_automatic_apps(
                        document
                            .enabled_apps
                            .into_iter()
                            .filter_map(|id| legacy_desktop_id(&id).map(str::to_string))
                            .map(generic_drawer_item),
                    ),
                    version => {
                        return Err(format!(
                            "unsupported app drawer settings version {version}; expected {SETTINGS_VERSION}"
                        ));
                    }
                };
                let settings = Self { items };
                settings.validate()?;
                Ok(settings)
            }
        }
    }

    /// # Errors
    ///
    /// Returns an error when an application identifier is invalid or duplicated.
    pub fn from_items<I>(items: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = DrawerItem>,
    {
        let settings = Self {
            items: items.into_iter().collect(),
        };
        settings.validate()?;
        Ok(settings)
    }

    #[must_use]
    pub fn items(&self) -> &[DrawerItem] {
        &self.items
    }

    /// # Errors
    ///
    /// Returns an error when the selected applications are invalid or the private
    /// settings and Waybar fragment cannot be atomically written.
    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let document = DrawerDocument {
            version: SETTINGS_VERSION,
            items: self.items.clone(),
            desktop_ids: Vec::new(),
            enabled_apps: Vec::new(),
        };
        let contents = toml::to_string_pretty(&document)
            .map_err(|error| format!("could not encode app drawer settings: {error}"))?;
        write_private_string(&settings_path()?, &contents)?;
        write_private_string(&waybar_fragment_path()?, &render_waybar_fragment(self)?)
    }

    fn validate(&self) -> Result<(), String> {
        if self.items.len() > MAX_DRAWER_ENTRIES {
            return Err(format!(
                "an app drawer can have at most {MAX_DRAWER_ENTRIES} shortcuts"
            ));
        }
        let mut seen = HashSet::new();
        for item in &self.items {
            if !is_safe_desktop_id(&item.desktop_id) {
                return Err(format!(
                    "invalid desktop application identifier: {}",
                    item.desktop_id
                ));
            }
            if item.widget_id == AUTOMATIC_WIDGET_ID {
                if automatic_drawer_application(&item.desktop_id).is_none() {
                    return Err(format!(
                        "{} does not have an automatic drawer icon",
                        item.desktop_id
                    ));
                }
            } else if drawer_widget(&item.widget_id).is_none()
                && icon_path(&item.widget_id).is_none()
            {
                return Err(format!("unknown app drawer widget: {}", item.widget_id));
            }
            if !seen.insert((&item.widget_id, &item.desktop_id)) {
                return Err(format!("duplicate app drawer entry: {}", item.widget_id));
            }
        }
        Ok(())
    }
}

impl Default for DrawerSettings {
    fn default() -> Self {
        Self {
            items: automatic_drawer_items(),
        }
    }
}

#[must_use]
pub const fn max_drawer_entries() -> usize {
    MAX_DRAWER_ENTRIES
}

#[must_use]
pub fn selectable_icons() -> Vec<String> {
    let mut icons = drawer_icons::available_icons();
    for widget in DRAWER_WIDGETS {
        if !widget
            .bundled_equivalent
            .is_some_and(|id| icons.iter().any(|icon| icon == id))
        {
            icons.push(widget.id.to_string());
        }
    }
    icons
}

fn drawer_widget(widget_id: &str) -> Option<&'static DrawerWidget> {
    DRAWER_WIDGETS.iter().find(|widget| widget.id == widget_id)
}

#[must_use]
pub fn automatic_drawer_application_id(desktop_id: &str) -> Option<&'static str> {
    automatic_drawer_application(desktop_id)
        .and_then(|application| application.desktop_ids.first().copied())
}

#[must_use]
pub fn drawer_icon(widget_id: &str, application: Option<&DesktopApplication>) -> String {
    const FALLBACK: &str = "application-x-executable-symbolic";
    if widget_id == AUTOMATIC_WIDGET_ID
        || application.is_some_and(|app| automatic_drawer_application(&app.desktop_id).is_some())
    {
        return application
            .and_then(|app| app.icon_name.clone())
            .unwrap_or_else(|| FALLBACK.to_string());
    }
    if let Some(widget) = drawer_widget(widget_id) {
        return widget.icon_name.to_string();
    }
    drawer_icons::existing_icon(widget_id)
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| FALLBACK.to_string())
}

fn automatic_drawer_application(desktop_id: &str) -> Option<AutomaticDrawerApplication> {
    AUTOMATIC_DRAWER_APPLICATIONS
        .iter()
        .copied()
        .find(|application| application.desktop_ids.contains(&desktop_id))
}

fn automatic_drawer_items() -> Vec<DrawerItem> {
    AUTOMATIC_DRAWER_APPLICATIONS
        .iter()
        .filter(|application| application.module.is_some())
        .filter_map(|application| application.desktop_ids.first())
        .map(|desktop_id| DrawerItem {
            widget_id: AUTOMATIC_WIDGET_ID.to_string(),
            desktop_id: (*desktop_id).to_string(),
        })
        .collect()
}

fn is_seeded_sparrow_item(item: &DrawerItem) -> bool {
    item.widget_id == AUTOMATIC_WIDGET_ID
        && automatic_drawer_application(&item.desktop_id)
            .is_some_and(|application| application.module.is_none())
}

fn with_automatic_apps<I>(items: I) -> Vec<DrawerItem>
where
    I: IntoIterator<Item = DrawerItem>,
{
    let mut items = items.into_iter().collect::<Vec<_>>();
    for automatic in automatic_drawer_items() {
        let missing = !items.iter().any(|item| {
            automatic_drawer_application(&item.desktop_id)
                .zip(automatic_drawer_application(&automatic.desktop_id))
                .is_some_and(|(left, right)| left.desktop_ids == right.desktop_ids)
        });
        if missing {
            items.push(automatic);
        }
    }
    items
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

/// Lists user-facing desktop applications suitable for personal drawer shortcuts.
#[must_use]
pub fn drawer_applications() -> Vec<DesktopApplication> {
    desktop_applications()
        .into_iter()
        .filter(|application| application.drawer_eligible)
        .collect()
}

/// # Errors
///
/// Returns an error when the saved drawer state is invalid or its fragment cannot
/// be written beneath Genoa's private configuration directory.
pub fn ensure_waybar_fragment() -> Result<(), String> {
    if let Err(error) = drawer_icons::install() {
        eprintln!("genoa-settings: could not install app drawer icons: {error}");
    }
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
    let mut settings = false;
    let mut only_show_in = None;
    let mut icon_name = None;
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
            "Categories" => {
                settings = value
                    .split(';')
                    .any(|category| matches!(category, "Settings" | "HardwareSettings"));
            }
            "OnlyShowIn" => only_show_in = Some(value),
            "Icon" if !value.trim().is_empty() => icon_name = Some(value.trim().to_string()),
            _ => {}
        }
    }
    (!hidden && !no_display && application).then(|| DesktopApplication {
        desktop_id: desktop_id.to_string(),
        name: name.unwrap_or_else(|| desktop_id.to_string()),
        icon_name,
        drawer_eligible: !settings && desktop_entry_matches_session(only_show_in),
    })
}

fn desktop_entry_matches_session(only_show_in: Option<&str>) -> bool {
    let Some(desktops) = only_show_in else {
        return true;
    };
    let current_desktops = env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .into_iter()
        .flat_map(|value| value.split(':').map(str::to_owned).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    desktops
        .split(';')
        .filter(|desktop| !desktop.is_empty())
        .any(|desktop| {
            current_desktops
                .iter()
                .any(|current| desktop.eq_ignore_ascii_case(current))
        })
}

fn render_waybar_fragment(settings: &DrawerSettings) -> Result<String, String> {
    let applications = desktop_applications()
        .into_iter()
        .map(|application| (application.desktop_id.clone(), application))
        .collect::<BTreeMap<_, _>>();
    let mut modules = BASE_DRAWER_MODULES
        .iter()
        .map(|module| (*module).to_string())
        .collect::<Vec<_>>();
    for (index, item) in settings.items.iter().enumerate() {
        let automatic = automatic_drawer_application(&item.desktop_id);
        if let Some(module) = automatic.and_then(|application| application.module) {
            modules.push(module.to_string());
        } else {
            modules.push(format!("custom/genoa-app-{index}"));
        }
    }
    let modules = modules
        .iter()
        .map(|module| Ok(format!("    {}", json_string(module)?)))
        .collect::<Result<Vec<_>, String>>()?
        .join(",\n");
    let mut fragment = format!(
        "{{\n\"group/genoa-apps\": {{\n  \"orientation\": \"horizontal\",\n  \"drawer\": {{\n    \"transition-duration\": 500,\n    \"children-class\": \"app-drawer-child\",\n    \"transition-left-to-right\": true\n  }},\n  \"modules\": [\n{modules}\n  ]\n}}"
    );
    for (index, item) in settings.items.iter().enumerate() {
        if automatic_drawer_application(&item.desktop_id)
            .and_then(|application| application.module)
            .is_some()
        {
            continue;
        }
        let application = applications.get(&item.desktop_id);
        let name = application.map_or_else(
            || item.desktop_id.clone(),
            |application| application.name.clone(),
        );
        let icon = drawer_icon(&item.widget_id, application);
        let image_key = if Path::new(&icon).is_absolute() {
            "image-path"
        } else {
            "image-name"
        };
        let launch = format!("gtk4-launch {}", shell_quote(&item.desktop_id));
        write!(
            &mut fragment,
            ",\n\"custom/genoa-app-{index}\": {{\n  \"format\": \" \",\n  \"{image_key}\": {},\n  \"icon-size\": 18,\n  \"on-click\": {},\n  \"tooltip\": true,\n  \"tooltip-format\": {}\n}}",
            json_string(&icon)?,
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

fn generic_drawer_item(desktop_id: String) -> DrawerItem {
    DrawerItem {
        widget_id: "application".to_string(),
        desktop_id,
    }
}

fn migrate_v3_item(mut item: DrawerItem) -> DrawerItem {
    if drawer_widget(&item.widget_id).is_none() {
        item.widget_id = "application".to_string();
    }
    item
}

#[cfg(test)]
mod tests {
    use super::{
        AUTOMATIC_WIDGET_ID, DrawerItem, DrawerSettings, parse_desktop_application,
        render_waybar_fragment,
    };

    #[test]
    fn fragment_keeps_base_launchers_and_selected_desktop_apps() -> Result<(), String> {
        let settings = DrawerSettings::from_items([
            DrawerItem {
                widget_id: "tools".to_string(),
                desktop_id: "chatgpt".to_string(),
            },
            DrawerItem {
                widget_id: AUTOMATIC_WIDGET_ID.to_string(),
                desktop_id: "discord".to_string(),
            },
            DrawerItem {
                widget_id: AUTOMATIC_WIDGET_ID.to_string(),
                desktop_id: "ledger-live".to_string(),
            },
        ])?;
        let fragment = render_waybar_fragment(&settings)?;
        assert!(fragment.contains("\"group/genoa-apps\""));
        assert!(fragment.contains("custom/menu"));
        assert!(fragment.contains("custom/tty"));
        assert!(fragment.contains("custom/ledger"));
        assert!(fragment.contains("custom/discord"));
        assert!(fragment.contains("custom/genoa-app-0"));
        assert!(fragment.contains("gtk4-launch 'chatgpt'"));
        assert!(fragment.contains("\"image-name\": \"applications-engineering-symbolic\""));
        assert!(fragment.contains("custom/discord"));
        Ok(())
    }

    #[test]
    fn settings_reject_invalid_items() {
        assert!(
            DrawerSettings::from_items([DrawerItem {
                widget_id: "application".to_string(),
                desktop_id: "unknown app".to_string(),
            }])
            .is_err()
        );
        assert!(
            DrawerSettings::from_items([DrawerItem {
                widget_id: "unknown".to_string(),
                desktop_id: "chatgpt".to_string(),
            }])
            .is_err()
        );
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
