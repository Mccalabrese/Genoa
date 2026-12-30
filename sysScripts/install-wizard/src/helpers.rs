use crate::traits::*;
use colored::*;
use serde_json::Value;
use std::collections::HashSet;
#[cfg(test)]
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const NEW_REPO_DIR: &str = "Genoa";
const LEGACY_REPO_DIR: &str = "rust-wayland-power";

// Match whole GitHub paths so a fork like Genoa-dev-fork or a mirror stays untouched.
fn migrated_genoa_origin(origin: &str) -> Option<String> {
    for prefix in [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ] {
        if let Some(path) = origin.strip_prefix(prefix) {
            let repo = path.strip_suffix(".git").unwrap_or(path);
            if matches!(repo, "Mccalabrese/rust-wayland-power" | "Mccalabrese/Genoa") {
                return Some(format!("{prefix}genoa-linux/Genoa.git"));
            }
        }
    }
    None
}

/// Silently transitions existing users from the legacy hardcoded paths
/// to the new dynamic, config-driven architecture.
pub fn migrate_legacy_users(sys: &(impl SystemProbe + UserConfig + UserCommands), home: &Path) {
    let old_repo = home.join(LEGACY_REPO_DIR);
    let new_repo = home.join(NEW_REPO_DIR);

    // If the old repo exists, we have a legacy user who needs rescuing
    if sys.path_exists(&old_repo) {
        println!(
            "\n{}",
            "🔄 Legacy installation detected. Silently migrating system...".magenta()
        );

        // 1. Move the physical folder to the new name
        // (This is safe because this binary is currently running from ~/.cargo/bin/)
        if !sys.path_exists(&new_repo)
            && let Err(e) = sys.rename_path(&old_repo, &new_repo)
        {
            eprintln!("   ⚠️ Failed to rename repository folder: {}", e);
            return; // Abort migration, let them safely remain on the old folder for now
        }

        let active_repo = if sys.path_exists(&new_repo) {
            &new_repo
        } else {
            &old_repo
        };

        // 2. Preserve transport (SSH vs HTTPS) and only swap repo path.
        if let Ok(output) =
            sys.command_output_in_dir(active_repo, "git", &["remote", "get-url", "origin"])
        {
            let current_origin = output.trim();
            let migrated_origin = current_origin
                .replace(
                    "Mccalabrese/rust-wayland-power.git",
                    "Mccalabrese/Genoa.git",
                )
                .replace("Mccalabrese/rust-wayland-power", "Mccalabrese/Genoa");

            if migrated_origin != current_origin {
                let _ = sys.run_cmd_in_dir(
                    active_repo,
                    "git",
                    &["remote", "set-url", "origin", &migrated_origin],
                );
            }
        } else {
            eprintln!("   ⚠️ Failed to read current Git origin URL.");
        }
        // 3. Generate the new config.toml and burn the new path into it
        let _ = write_repo_root(sys, home, active_repo);

        println!("   ✅ Migration complete. Welcome to the new architecture.");
    }
}

/// Writes the repository root path to the user's config file for dynamic access by other tools.
pub fn write_repo_root(
    sys: &(impl SystemProbe + UserConfig),
    home: &Path,
    repo_root: &Path,
) -> Result<(), std::io::Error> {
    let config_path = home.join(".config/rust-dotfiles/config.toml");
    let repo_root_str = repo_root
        .to_str()
        .ok_or_else(|| std::io::Error::other("Invalid repo root path"))?;
    let config_str = sys.read_file_to_string(&config_path)?;
    let updated_toml = upsert_repo_root_in_config(&config_str, repo_root_str)?;
    if updated_toml != config_str {
        sys.write_private_string_to_file(&config_path, &updated_toml)?;
    }
    Ok(())
}

/// will insert or update the `root = "path"` line in the [repo] section of the config.toml content
/// using toml_edit.
pub fn upsert_repo_root_in_config(
    content: &str,
    repo_root: &str,
) -> Result<String, std::io::Error> {
    let mut doc = match content.parse::<toml_edit::DocumentMut>() {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!(
                "   ❌  Failed to parse config.toml. Please check your config syntax. Error: {}",
                e
            );
            return Err(std::io::Error::other("Failed to parse config.toml"));
        }
    };
    doc.entry("repo").or_insert(toml_edit::table())["root"] = toml_edit::value(repo_root);
    Ok(doc.to_string())
}

/// Reads a package list from a text file (one package per line).
/// Ignores empty lines and comments starting with '#'.
pub fn load_packages_from_file(
    sys: &impl SystemProbe,
    filename: &str,
    repo_root: &Path,
) -> std::io::Result<Vec<String>> {
    let path = repo_root.join(filename);

    let content = sys.read_file_to_string(&path)?;
    println!("   ✅ Loaded package list from '{}'.", filename);
    Ok(parse_package_list(&content))
}

/// Combines release-owned defaults with the user's never-overwritten package
/// additions. The local file is deliberately outside the Genoa checkout so a
/// release update can never discard it.
pub fn load_effective_packages(
    sys: &impl SystemProbe,
    repo_root: &Path,
    home: &Path,
) -> std::io::Result<Vec<String>> {
    let mut packages = load_packages_from_file(sys, "pkglist.txt", repo_root)?;
    let local_path = home.join(".config/genoa/pkglist.local");
    match sys.read_file_to_string(&local_path) {
        Ok(content) => {
            let local_packages = parse_package_list(&content);
            println!(
                "   ✅ Loaded {} local package override(s) from {}.",
                local_packages.len(),
                local_path.display()
            );
            packages.extend(local_packages);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut seen = HashSet::new();
    packages.retain(|package| seen.insert(package.clone()));
    Ok(packages)
}

fn parse_package_list(content: &str) -> Vec<String> {
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(String::from)
        .collect()
}

pub fn resolve_repo_root(sys: &impl SystemProbe, home: &Path) -> Result<PathBuf, std::io::Error> {
    if let Some(env_path) = sys.get_env_var("REPO_ROOT") {
        let path = PathBuf::from(env_path);
        if sys.path_exists(&path) {
            return Ok(path);
        }
    }

    if let Some(path) = read_repo_root_from_config(sys, home)
        && sys.path_exists(&path)
    {
        return Ok(path);
    }

    if let Ok(path) = get_repo_root(sys)
        && sys.path_exists(&path)
    {
        return Ok(path);
    }

    let preferred = home.join(NEW_REPO_DIR);
    if sys.path_exists(&preferred) {
        return Ok(preferred);
    }

    let legacy = home.join(LEGACY_REPO_DIR);
    if sys.path_exists(&legacy) {
        return Ok(legacy);
    }

    Err(std::io::Error::other(
        "Repository root could not be resolved",
    ))
}

pub fn read_repo_root_from_config(sys: &impl SystemProbe, home: &Path) -> Option<PathBuf> {
    let config_path = home.join(".config/rust-dotfiles/config.toml");
    let contents = sys.read_file_to_string(&config_path).ok()?;
    parse_repo_root_from_config(&contents, home)
}

fn parse_repo_root_from_config(contents: &str, home: &Path) -> Option<PathBuf> {
    let mut in_repo_section = false;
    for line in contents.lines() {
        let trimmed = line.trim();

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_repo_section = trimmed == "[repo]";
            continue;
        }

        if !in_repo_section {
            continue;
        }

        let normalized = trimmed.trim_start_matches('#').trim_start();
        if !normalized.starts_with("root") {
            continue;
        }

        let (_, rhs) = normalized.split_once('=')?;
        let value = rhs.trim().trim_matches('"').trim_matches('\'');
        if value.is_empty() {
            return None;
        }

        if let Some(stripped) = value.strip_prefix("~/") {
            return Some(home.join(stripped));
        }

        return Some(PathBuf::from(value));
    }

    None
}

/// Reliably finds the root of the dotfiles repository regardless of where the binary is executed.
pub fn get_repo_root(sys: &impl SystemProbe) -> Result<PathBuf, std::io::Error> {
    // Prefer deriving the repo from the current working directory so this works for
    // both `cargo run` and installed binaries invoked from the repo.
    let cwd = sys.current_dir()?;

    for ancestor in cwd.ancestors() {
        if sys.path_exists(&ancestor.join("sysScripts/install-wizard/Cargo.toml")) {
            return Ok(ancestor.to_path_buf());
        }

        if ancestor.file_name().and_then(|n| n.to_str()) == Some("install-wizard")
            && sys.path_exists(&ancestor.join("Cargo.toml"))
            && let Some(sys_scripts) = ancestor.parent()
            && sys_scripts.file_name().and_then(|n| n.to_str()) == Some("sysScripts")
            && let Some(repo_root) = sys_scripts.parent()
        {
            return Ok(repo_root.to_path_buf());
        }
    }

    Err(std::io::Error::other(
        "Could not determine repository root from current directory",
    ))
}

/// During updates, only repair symlinks that were previously managed by this repo.
/// Never rewrite regular files/directories in the user's config.
pub fn repair_repo_symlink_targets(
    sys: &(impl SystemProbe + UserConfig),
    home: &Path,
    previous_repo_root: Option<&Path>,
    active_repo_root: &Path,
) {
    let managed_links = [
        (".tmux.conf", ".tmux.conf"),
        (".profile", ".profile"),
        (".zshrc", ".zshrc"),
        (".config/waybar", ".config/waybar"),
        (".config/sway", ".config/sway"),
        (".config/niri", ".config/niri"),
        (".config/rofi", ".config/rofi"),
        (".config/ghostty", ".config/ghostty"),
        (".config/fastfetch", ".config/fastfetch"),
        (".config/gtk-3.0", ".config/gtk-3.0"),
        (".config/gtk-4.0", ".config/gtk-4.0"),
        (".config/environment.d", ".config/environment.d"),
        (".config/mako", ".config/mako"),
        (".config/nvim", ".config/nvim"),
    ];

    for (src_rel, dest_rel) in managed_links {
        let expected_target = active_repo_root.join(src_rel);
        let dest = home.join(dest_rel);
        maybe_repair_symlink(
            sys,
            home,
            &dest,
            src_rel,
            previous_repo_root,
            &expected_target,
        );
    }
}

pub fn maybe_repair_symlink(
    sys: &(impl SystemProbe + UserConfig),
    home: &Path,
    dest: &Path,
    src_rel: &str,
    previous_repo_root: Option<&Path>,
    expected_target: &Path,
) {
    let Ok(link_target_raw) = sys.read_link(dest) else {
        return;
    };

    let resolved_target = if link_target_raw.is_absolute() {
        link_target_raw
    } else {
        match dest.parent() {
            Some(parent) => parent.join(link_target_raw),
            None => return,
        }
    };

    if resolved_target == expected_target {
        return;
    }

    let src_rel_path = Path::new(src_rel);
    let from_previous_root = previous_repo_root
        .map(|root| root.join(src_rel_path) == resolved_target)
        .unwrap_or(false);
    let from_legacy_root = home.join(LEGACY_REPO_DIR).join(src_rel_path) == resolved_target;

    if !from_previous_root && !from_legacy_root {
        return;
    }

    if !sys.path_exists(expected_target) {
        return;
    }

    if sys.remove_user_file(dest).is_ok() && sys.create_user_link(expected_target, dest).is_ok() {
        println!(
            "   ✅ Repaired symlink: {} -> {}",
            dest.display(),
            expected_target.display()
        );
    }
}

/// Creates a symlink without discarding an existing destination.
///
/// Any existing file, directory, or foreign symlink is moved into a unique,
/// private sibling backup directory first. If creating the new link fails, the
/// original destination is restored before the error reaches the caller.
pub fn create_symlink(
    sys: &(impl SystemProbe + UserConfig),
    src: &Path,
    dest: &Path,
) -> Result<(), std::io::Error> {
    if !sys.path_exists(src) {
        return Err(std::io::Error::new(
            ErrorKind::NotFound,
            format!("could not read symlink source {}", src.display()),
        ));
    }
    if let Some(parent) = dest.parent() {
        sys.create_dir_all(parent)?;
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("symlink destination has no parent: {}", dest.display()),
        ));
    }

    if existing_symlink_points_to(sys, dest, src) {
        return Ok(());
    }

    let backup = sys.backup_if_present(dest)?;
    if let Err(link_error) = sys.create_user_link(src, dest) {
        if let Some(backup) = backup {
            return match sys.rename_path(&backup, dest) {
                Ok(()) => Err(std::io::Error::other(format!(
                    "failed to link {} to {}; the original destination was restored from {}: {link_error}",
                    dest.display(),
                    src.display(),
                    backup.display()
                ))),
                Err(restore_error) => Err(std::io::Error::other(format!(
                    "failed to link {} to {}: {link_error}; original destination remains at {}, but restoring it failed: {restore_error}",
                    dest.display(),
                    src.display(),
                    backup.display()
                ))),
            };
        }
        return Err(std::io::Error::other(format!(
            "failed to link {} to {}: {link_error}",
            dest.display(),
            src.display()
        )));
    }

    if let Some(backup) = backup {
        println!("   📦 Backed up {} to {}", dest.display(), backup.display());
    }
    Ok(())
}

fn existing_symlink_points_to(sys: &impl SystemProbe, dest: &Path, src: &Path) -> bool {
    let Ok(target) = sys.read_link(dest) else {
        return false;
    };
    if target == src {
        return true;
    }
    !target.is_absolute()
        && dest
            .parent()
            .is_some_and(|parent| parent.join(target) == src)
}

/// Helper to parse `cargo metadata` and extract the expected binary names for a given app.
/// Parses the JSON in a way that explicitly returns the app name if the parsing fails or the
/// expected fields are missing
pub fn expected_binary_names(
    sys: &impl UserCommands,
    app_path: &Path,
    app_name: &str,
) -> HashSet<String> {
    let mut expected = HashSet::new();
    let err_closure = |detail: &str| {
        eprintln!(
            "   ⚠️  Warning: {} for {}. Falling back to single binary assumption.",
            detail, app_name
        );
        HashSet::from([app_name.to_string()])
    };
    let Ok(metadata) = sys.command_output_in_dir(
        app_path,
        "rustup",
        &[
            "run",
            "stable",
            "cargo",
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
        ],
    ) else {
        return err_closure("Failed to run cargo metadata");
    };
    let json: Value = match serde_json::from_str(&metadata) {
        Ok(json) => json,
        Err(_) => return err_closure("Failed to parse cargo metadata JSON"),
    };
    let packages = match json.get("packages").and_then(|v| v.as_array()) {
        Some(packages) => packages,
        None => {
            return err_closure("Failed to find 'packages' array in cargo metadata");
        }
    };
    for package in packages {
        if let Some(targets) = package.get("targets").and_then(|v| v.as_array()) {
            for target in targets {
                let is_bin = target
                    .get("kind")
                    .and_then(|v| v.as_array())
                    .map(|kinds| kinds.iter().any(|k| k.as_str() == Some("bin")))
                    .unwrap_or(false);

                if is_bin && let Some(name) = target.get("name").and_then(|v| v.as_str()) {
                    expected.insert(name.to_string());
                }
            }
        }
    }
    // Safe fallback so single-bin crates still update even if metadata fails.
    if expected.is_empty() {
        expected.insert(app_name.to_string());
    }

    expected
}

/// Only compare regular files in trusted system directories.
pub fn regular_file_matches(
    sys: &impl SystemProbe,
    path: &Path,
    expected: &str,
) -> Result<bool, std::io::Error> {
    if !sys.is_regular_file(path)? {
        return Ok(false);
    }
    let content = match sys.read_file_to_string(path) {
        Ok(content) => content,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    Ok(content.trim() == expected.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;
    use tempfile::tempdir;

    #[test]
    fn legacy_origin_migration_only_rewrites_official_github_urls() {
        for prefix in [
            "https://github.com/",
            "git@github.com:",
            "ssh://git@github.com/",
        ] {
            for name in ["rust-wayland-power", "Genoa"] {
                for suffix in ["", ".git"] {
                    assert_eq!(
                        migrated_genoa_origin(&format!("{prefix}Mccalabrese/{name}{suffix}")),
                        Some(format!("{prefix}genoa-linux/Genoa.git"))
                    );
                }
            }
        }
        for other in [
            "git@github.com:Mccalabrese/Genoa-dev-fork.git",
            "https://github.com/Mccalabrese/rust-wayland-power-fork.git",
            "https://github.com/genoa-linux/Genoa.git",
            "https://mirror.example/Mccalabrese/Genoa.git",
        ] {
            assert_eq!(migrated_genoa_origin(other), None);
        }
    }

    #[test]
    fn create_symlink_keeps_existing_destination_in_a_unique_backup() {
        let temp = tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("config/destination");
        fs::write(&source, "managed config").unwrap();
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(&destination, "user config").unwrap();

        // Proves a historical fixed-name backup is neither reused nor replaced.
        let old_backup = PathBuf::from(format!("{}.backup", destination.display()));
        fs::write(&old_backup, "older backup").unwrap();

        create_symlink(&crate::live_env::LiveEnv, &source, &destination).unwrap();

        assert_eq!(fs::read_link(&destination).unwrap(), source);
        assert_eq!(fs::read_to_string(&old_backup).unwrap(), "older backup");
        let backup_dirs = fs::read_dir(destination.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".genoa-backup-")
            })
            .collect::<Vec<_>>();
        assert_eq!(backup_dirs.len(), 1);
        assert_eq!(
            fs::read_to_string(backup_dirs[0].path().join("destination")).unwrap(),
            "user config"
        );
    }

    #[test]
    fn create_symlink_is_a_noop_when_the_expected_link_already_exists() {
        let temp = tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::write(&source, "managed config").unwrap();
        std::os::unix::fs::symlink(&source, &destination).unwrap();

        create_symlink(&crate::live_env::LiveEnv, &source, &destination).unwrap();

        assert_eq!(fs::read_link(&destination).unwrap(), source);
        assert!(fs::read_dir(temp.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".genoa-backup-")
        }));
    }

    #[test]
    fn create_symlink_does_not_move_a_destination_when_its_source_is_missing() {
        let temp = tempdir().unwrap();
        let source = temp.path().join("missing-source");
        let destination = temp.path().join("destination");
        fs::write(&destination, "user config").unwrap();

        assert!(create_symlink(&crate::live_env::LiveEnv, &source, &destination).is_err());
        assert_eq!(fs::read_to_string(&destination).unwrap(), "user config");
    }

    #[test]
    fn test_upsert_repo_root_in_config_inserts_section() {
        let original = "title = 'genoa'\n";
        let updated =
            upsert_repo_root_in_config(original, "/home/testuser/Genoa").expect("upsert failed");
        assert!(updated.contains("[repo]"));
        assert!(updated.contains("root = \"/home/testuser/Genoa\""));
    }

    #[test]
    fn test_parse_repo_root_from_config_with_tilde() {
        let contents = "[repo]\nroot = \"~/Genoa\"\n";
        let home = Path::new("/home/testuser");
        let parsed = parse_repo_root_from_config(contents, home).expect("missing root");
        assert_eq!(parsed, PathBuf::from("/home/testuser/Genoa"));
    }

    #[test]
    fn test_parse_repo_root_from_config_missing_section() {
        let contents = "[other]\nroot = \"/tmp/ignore\"\n";
        let home = Path::new("/home/testuser");
        let parsed = parse_repo_root_from_config(contents, home);
        assert!(parsed.is_none());
    }

    #[test]
    fn package_parser_ignores_comments_and_empty_lines() {
        assert_eq!(
            parse_package_list("base-devel\n# optional\n\n  git  \n"),
            vec!["base-devel", "git"]
        );
    }

    #[test]
    fn regular_file_matches_ignores_surrounding_whitespace() {
        let env = MockEnv::default();
        let path = Path::new("/etc/modprobe.d/99-nvidia-uvm-blacklist.conf");
        env.fs.borrow_mut().insert(
            path.display().to_string(),
            "blacklist nvidia_uvm\n\n".to_string(),
        );

        assert!(regular_file_matches(&env, path, "blacklist nvidia_uvm\n").unwrap());
        assert!(!regular_file_matches(&env, Path::new("/missing"), "").unwrap());
    }

    #[test]
    fn regular_file_matches_rejects_custom_files_symlinks_and_dirs() {
        let env = MockEnv::default();

        let custom = Path::new("/etc/modprobe.d/custom.conf");
        env.fs.borrow_mut().insert(
            custom.display().to_string(),
            "blacklist nvidia_uvm\noptions nvidia NVreg_Temp=1\n".to_string(),
        );
        assert!(!regular_file_matches(&env, custom, "blacklist nvidia_uvm\n").unwrap());
        assert!(env.path_exists(custom));

        let link = Path::new("/etc/modprobe.d/link.conf");
        env.fs.borrow_mut().insert(
            link.display().to_string(),
            "blacklist nvidia_uvm\n".to_string(),
        );
        env.fs.borrow_mut().link(
            link.display().to_string(),
            "/etc/custom-target.conf".to_string(),
        );
        assert!(!regular_file_matches(&env, link, "blacklist nvidia_uvm\n").unwrap());
        assert!(env.is_symlink(link));

        let dir = Path::new("/etc/modprobe.d/dir.conf");
        env.fs.borrow_mut().dir(dir.display().to_string());
        assert!(!regular_file_matches(&env, dir, "blacklist nvidia_uvm\n").unwrap());
        assert!(env.operations.borrow().is_empty());
    }
}
