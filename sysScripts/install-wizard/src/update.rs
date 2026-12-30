use crate::traits::*;
use colored::*;
use genoa_package_manager::{LEGACY_NVIDIA_AUR_PACKAGES, ensure_pinned_yay, install_aur_packages};
use std::path::Path;

const CLEPSYDRE_PACKAGE_NAME: &str = "clepsydre-git-r.head-2-x86_64.pkg.tar.zst";
const CLEPSYDRE_PACKAGE_ID: &str = "clepsydre-git";
const CLEPSYDRE_PACKAGE_VERSION: &str = "r.head-2";
const CLEPSYDRE_PACKAGE_URL: &str = "https://github.com/Mccalabrese/Genoa/releases/download/v0.2.0/clepsydre-git-r.head-2-x86_64.pkg.tar.zst";
const CLEPSYDRE_PACKAGE_SHA256: &str =
    "3676fbf63c049f0989486ac586c803907682d2cd5f7141c93ce5a81e2d4fec4f";
const JACK2_PACKAGE: &str = "jack2";
const PIPEWIRE_JACK_PACKAGE: &str = "pipewire-jack";

/// Ensures that every requested repository package is installed.
///
/// The updater performs the system-wide package upgrade before invoking the
/// installer, so this phase only needs to install missing release dependencies.
/// Filtering installed targets prevents pacman from emitting one warning per
/// already-current package during ordinary refreshes.
pub fn install_pacman_packages(
    sys: &(impl UserCommands + PackageManager),
    packages: &[&str],
) -> Result<(), std::io::Error> {
    let mut missing_packages = Vec::new();
    for &package in packages {
        if !sys.is_package_installed(package)? {
            missing_packages.push(package)
        }
    }
    if missing_packages.is_empty() {
        return Ok(());
    }

    transition_jack2_to_pipewire_if_needed(sys, &mut missing_packages)?;
    if missing_packages.is_empty() {
        return Ok(());
    }

    let mut args = vec!["pacman", "-S", "--needed", "--noconfirm"];
    args.extend(&missing_packages);
    if let Err(e) = sys.run_cmd("sudo", &args) {
        eprintln!(
            "{}",
            format!(
                "❌ Failed to install packages: {}",
                missing_packages.join(", ")
            )
            .red()
        );
        return Err(e);
    }
    println!("   ✅ Installed packages: {}", missing_packages.join(", "));
    Ok(())
}

/// Installs PipeWire's JACK compatibility layer in the same transaction that
/// removes `jack2`. A separate forced removal would briefly leave dependent
/// packages without their `jack` provider and could break the transaction.
///
/// Pacman's `--ask=4` changes only its conflict-package question to yes. It is
/// deliberately restricted to this one fixed package transition; the regular
/// package batch never accepts arbitrary conflict removals.
fn transition_jack2_to_pipewire_if_needed(
    sys: &(impl UserCommands + PackageManager),
    missing_packages: &mut Vec<&str>,
) -> Result<(), std::io::Error> {
    if !missing_packages.contains(&PIPEWIRE_JACK_PACKAGE)
        || !sys.is_package_installed(JACK2_PACKAGE)?
    {
        return Ok(());
    }

    println!("   🔊 Replacing jack2 with PipeWire's JACK compatibility layer...");
    sys.run_cmd(
        "sudo",
        &[
            "pacman",
            "-S",
            "--needed",
            "--noconfirm",
            "--ask=4",
            PIPEWIRE_JACK_PACKAGE,
        ],
    )
    .map_err(|error| {
        std::io::Error::other(format!(
            "could not replace {JACK2_PACKAGE} with {PIPEWIRE_JACK_PACKAGE}: {error}"
        ))
    })?;
    missing_packages.retain(|package| *package != PIPEWIRE_JACK_PACKAGE);
    println!("   ✅ PipeWire JACK compatibility ready.");
    Ok(())
}

/// Downloads and installs the packaged clepsydre dependency required by the sidebar.
///
/// The package is kept outside the repository because it is a locally built, WIP
/// dependency rather than a package currently available in the configured repos.
pub fn install_clepsydre_package(
    sys: &(impl UserConfig + UserCommands + PackageManager),
    home: &Path,
) -> Result<(), std::io::Error> {
    let required_package = format!("{CLEPSYDRE_PACKAGE_ID}>={CLEPSYDRE_PACKAGE_VERSION}");
    if sys.dependency_satisfied(&required_package)? {
        return Ok(());
    }

    let cache_dir = home.join(".cache/genoa");
    sys.create_dir_all(&cache_dir)?;

    let package_path = cache_dir.join(CLEPSYDRE_PACKAGE_NAME);
    let checksum_path = cache_dir.join("clepsydre-git-r.head-2-x86_64.pkg.tar.zst.sha256");
    let package_path_str = package_path
        .to_str()
        .ok_or_else(|| std::io::Error::other("Invalid clepsydre package path"))?;
    let checksum_path_str = checksum_path
        .to_str()
        .ok_or_else(|| std::io::Error::other("Invalid clepsydre checksum path"))?;

    println!("   ⬇️  Downloading clepsydre dependency...");
    sys.run_cmd(
        "curl",
        &[
            "--fail",
            "--location",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--output",
            package_path_str,
            CLEPSYDRE_PACKAGE_URL,
        ],
    )?;

    sys.write_string_to_file(
        checksum_path_str,
        &format!("{}  {}\n", CLEPSYDRE_PACKAGE_SHA256, package_path_str),
    )?;
    sys.run_cmd("sha256sum", &["--check", checksum_path_str])?;

    println!("   📦 Installing clepsydre dependency...");
    let install_result = sys.run_cmd(
        "sudo",
        &["pacman", "-U", "--needed", "--noconfirm", package_path_str],
    );

    if install_result.is_ok() {
        let _ = sys.run_cmd_ignore_err("rm", &["-f", package_path_str, checksum_path_str]);
        println!("   ✅ Installed clepsydre dependency.");
    }

    install_result
}

/// Ensures the explicitly requested legacy NVIDIA flow has a reviewed, pinned
/// Yay helper available before it changes any installed driver packages.
///
/// Ordinary Genoa installation never reaches this function. Building an AUR
/// package executes its PKGBUILD as the current user and may subsequently
/// request sudo for installation, so this path is deliberately opt-in.
pub fn ensure_pinned_yay_for_legacy_nvidia() -> Result<(), std::io::Error> {
    ensure_pinned_yay("legacy NVIDIA support")
}

/// Installs the legacy NVIDIA packages after the caller has explicitly
/// approved and prepared the optional AUR helper.
pub fn install_legacy_nvidia_aur_packages() -> Result<(), std::io::Error> {
    install_aur_packages(LEGACY_NVIDIA_AUR_PACKAGES)?;
    let _ = install_aur_packages(&["lib32-nvidia-580xx-utils"]);
    Ok(())
}

/// Gleans pacman.conf to remove unwanted sessions and prevent future installs.
/// Gnome installs a lot of sessions we don't need, this keeps the list clean.
pub fn optimize_pacman_config(
    sys: &(impl SystemProbe + UserCommands + RootFiles),
) -> Result<(), std::io::Error> {
    println!("   🔧 Optimizing pacman.conf & Cleaning Sessions...");

    let sessions_to_remove = vec![
        "/usr/share/wayland-sessions/gnome-classic.desktop",
        "/usr/share/wayland-sessions/gnome-classic-wayland.desktop",
    ];

    for session in sessions_to_remove {
        let _ = sys.run_cmd_ignore_err("sudo", &["rm", "-f", session]);
    }

    let pacman_conf = Path::new("/etc/pacman.conf");
    let content = sys.read_file_to_string(pacman_conf)?;

    if let Some(updated) = remove_noextract_sessions(&content) {
        //println!("   👉 Injecting NoExtract rules into [options]...");
        println!("   👉 Removing old NoExtract rules to allow session updates...");
        sys.install_string_to_root_file(pacman_conf, &updated, "644")?;
    }
    Ok(())
}

/// Reads /etc/pacman.conf and extracts any packages listed in IgnorePkg.
pub fn get_ignored_packages(sys: &impl SystemProbe) -> Vec<String> {
    let content = match sys.read_file_to_string(Path::new("/etc/pacman.conf")) {
        Ok(content) => content,
        Err(_) => return Vec::new(),
    };
    parse_ignored_packages(&content)
}

fn remove_noextract_sessions(content: &str) -> Option<String> {
    if !content.contains("NoExtract = usr/share/wayland-sessions/") {
        return None;
    }
    let updated = content
        .lines()
        .filter(|line| {
            !line
                .trim_start()
                .starts_with("NoExtract = usr/share/wayland-sessions/")
        })
        .collect::<Vec<&str>>()
        .join("\n");
    Some(updated.trim_end().to_string() + "\n")
}

fn parse_ignored_packages(content: &str) -> Vec<String> {
    let mut ignored = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("IgnorePkg") {
            // Splits "IgnorePkg = pkg1 pkg2" and grabs the right side
            if let Some(pkgs) = trimmed.split('=').nth(1) {
                for pkg in pkgs.split_whitespace() {
                    ignored.push(pkg.to_string());
                }
            }
        }
    }
    ignored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;
    use std::path::Path;

    #[test]
    fn package_query_errors_stop_before_installing() {
        let env = MockEnv::default();
        env.failing_commands.borrow_mut().insert((
            "pacman".into(),
            vec!["-Q".into(), "--".into(), "foo".into()],
        ));
        assert!(install_pacman_packages(&env, &["foo"]).is_err());
        assert!(env.cmd_log.borrow().is_empty());
    }
    #[test]
    fn test_install_pacman_packages_empty() {
        let env = MockEnv::default();
        let result = install_pacman_packages(&env, &[]);
        assert!(result.is_ok());
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn test_install_pacman_packages_runs_command() {
        let env = MockEnv::default();
        let result = install_pacman_packages(&env, &["foo", "bar"]);
        assert!(result.is_ok());
        let log = env.cmd_log.borrow();
        assert_eq!(log.len(), 1);
        assert_eq!(
            log[0],
            (
                "sudo".to_string(),
                vec![
                    "pacman".to_string(),
                    "-S".to_string(),
                    "--needed".to_string(),
                    "--noconfirm".to_string(),
                    "foo".to_string(),
                    "bar".to_string(),
                ]
            )
        );
    }

    #[test]
    fn test_install_pacman_packages_skips_installed_targets() {
        let mut env = MockEnv::default();
        env.installed_packages.insert("foo".to_string());
        env.installed_packages.insert("bar".to_string());

        install_pacman_packages(&env, &["foo", "bar"]).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn pipewire_jack_replaces_installed_jack2_in_its_own_transaction() {
        let mut env = MockEnv::default();
        env.installed_packages.insert(JACK2_PACKAGE.to_string());

        install_pacman_packages(&env, &["foo", PIPEWIRE_JACK_PACKAGE]).unwrap();

        assert_eq!(
            env.cmd_log.borrow().as_slice(),
            &[
                (
                    "sudo".to_string(),
                    vec![
                        "pacman".to_string(),
                        "-S".to_string(),
                        "--needed".to_string(),
                        "--noconfirm".to_string(),
                        "--ask=4".to_string(),
                        PIPEWIRE_JACK_PACKAGE.to_string(),
                    ],
                ),
                (
                    "sudo".to_string(),
                    vec![
                        "pacman".to_string(),
                        "-S".to_string(),
                        "--needed".to_string(),
                        "--noconfirm".to_string(),
                        "foo".to_string(),
                    ],
                ),
            ]
        );
    }

    #[test]
    fn test_install_clepsydre_package_downloads_verifies_and_installs() {
        let env = MockEnv::default();
        let home = Path::new("/home/testuser");

        let result = install_clepsydre_package(&env, home);

        assert!(result.is_ok());
        let log = env.cmd_log.borrow();
        assert_eq!(log.len(), 4);
        assert_eq!(log[0].0, "curl");
        assert!(log[0].1.contains(&CLEPSYDRE_PACKAGE_URL.to_string()));
        assert_eq!(log[1].0, "sha256sum");
        assert_eq!(log[1].1[0], "--check");
        assert_eq!(log[2].0, "sudo");
        assert_eq!(
            log[2].1[0..4],
            [
                "pacman".to_string(),
                "-U".to_string(),
                "--needed".to_string(),
                "--noconfirm".to_string(),
            ]
        );
        assert_eq!(log[3].0, "rm");
    }

    #[test]
    fn test_install_clepsydre_package_skips_download_when_required_version_is_installed() {
        let mut env = MockEnv::default();
        env.installed_packages.insert(format!(
            "{CLEPSYDRE_PACKAGE_ID}>={CLEPSYDRE_PACKAGE_VERSION}"
        ));
        let result = install_clepsydre_package(&env, Path::new("/home/testuser"));

        assert!(result.is_ok());
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn test_get_ignored_packages_parses_values() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/pacman.conf".to_string(),
            "IgnorePkg = foo bar\n#IgnorePkg = baz\nIgnorePkg=qux\n".to_string(),
        );
        let ignored = get_ignored_packages(&env);
        assert_eq!(ignored, vec!["foo", "bar", "qux"]);
    }

    #[test]
    fn test_optimize_pacman_config_removes_noextract() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/pacman.conf".to_string(),
            "[options]\nNoExtract = usr/share/wayland-sessions/niri.desktop\nHoldPkg = pacman\n"
                .to_string(),
        );
        let result = optimize_pacman_config(&env);
        assert!(result.is_ok());
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/pacman.conf").unwrap();
        assert!(!updated.contains("NoExtract = usr/share/wayland-sessions"));
    }
}
