//! Arch Linux Production Installer
//!
//! A comprehensive system provisioning tool written in Rust.
//! Designed to take a fresh Arch Linux installation (base + git) and transform it
//! into a fully configured, multi-session Wayland environment (Niri, Sway).
//!
//! Core Responsibilities:
//! 1. **Hardware Detection:** Automatically identifies GPU vendors (NVIDIA/AMD/Intel)
//!    via `lspci` and installs the appropriate drivers/VAAPI packages.
//! 2. **Package Management:** Installs Genoa's required Pacman packages.
//!    Optional AUR software is never installed as part of the base system.
//! 3. **Security Hardening:** Configures UFW, Polkit, and secure directory permissions.
//! 4. **Config Deployment:** Links dotfiles and generates machine-specific secrets (API keys)
//!    securely without storing them in git.
//! 5. **Safety:** Implements "Fail Fast" logic—if a critical step fails, the installer halts immediately.

use colored::*;

use std::path::Path;

#[cfg(test)]
mod contracts;
mod graphics;
mod helpers;
mod kernel;
mod kernel_cmdline;
mod live_env;
#[cfg(test)]
mod mock_env;
mod root_helper;
mod root_protocol;
mod session;
mod traits;
mod update;
mod user;

use crate::graphics::{
    GpuVendor, NvidiaArch, apply_nvidia_configs, configure_rhit_dell_pro_max_niri, detect_gpu,
    setup_turing_gpu,
};
use crate::helpers::{
    load_effective_packages, migrate_legacy_users, read_repo_root_from_config,
    repair_repo_symlink_targets, resolve_repo_root, write_repo_root,
};
use crate::kernel::{
    KernelFlavor, finalize_lts_uki, modern_nvidia_packages, persist_kernel_flavor, prepare_lts_uki,
    prompt_for_kernel_flavor, read_kernel_flavor,
};
use crate::live_env::LiveEnv;
use crate::session::{
    configure_dns, configure_printing_services, configure_quiet_boot, configure_system,
    configure_tlp, enforce_session_order, migrate_mkinitcpio_to_systemd_initramfs,
};
use crate::traits::*;
use crate::update::{
    get_ignored_packages, install_clepsydre_package, install_pacman_packages,
    optimize_pacman_config,
};
use crate::user::{
    build_custom_apps, finalize_setup, link_dotfiles_and_copy_resources,
    migrate_gtklock_lock_commands, migrate_idle_service_commands,
    migrate_managed_compositor_config, patch_waybar_known_genoa_commands,
    remove_retired_gtklock_config, remove_retired_tool_sources, setup_librewolf, setup_papers,
    setup_secrets_and_geoclue, setup_waybar_configs,
};

// Hardware Specific: AMD
const AMD_PACKAGES: &[&str] = &["vulkan-radeon", "libva-mesa-driver", "xf86-video-amdgpu"];

const IDLE_INHIBITED_ARGUMENT: &str = "--genoa-idle-inhibited";
const CF_TOGGLE_HELPER_SOURCE: &str =
    "sysScripts/cloudflare-toggle/target/release/cf-toggle-helper";
const CF_TOGGLE_HELPER_PATH: &str = "/usr/libexec/genoa/cf-toggle-helper";
const CF_TOGGLE_POLICY_PATH: &str =
    "/usr/share/polkit-1/actions/io.github.genoa.cloudflare-toggle.policy";
const CF_TOGGLE_POLICY: &str =
    include_str!("../../cloudflare-toggle/io.github.genoa.cloudflare-toggle.policy");
const GENOA_LOCK_SOURCE: &str = "sysScripts/genoa-lock/target/release/genoa-lock";
const GENOA_LOCK_PATH: &str = "/usr/local/bin/genoa-lock";
const GENOA_IDLE_SUSPEND_SOURCE: &str = "sysScripts/genoa-lock/target/release/genoa-idle-suspend";
const GENOA_IDLE_SUSPEND_PATH: &str = "/usr/local/bin/genoa-idle-suspend";
const GENOA_LOCK_PAM_HELPER_SOURCE: &str = "sysScripts/genoa-lock/target/release/genoa-lock-pam";
const GENOA_LOCK_PAM_HELPER_PATH: &str = "/usr/local/lib/genoa/genoa-lock-pam";
const GENOA_LOCK_PAM_PATH: &str = "/etc/pam.d/genoa-lock";
const GENOA_LOCK_PAM_POLICY: &str = "auth include system-local-login\n";
const RETIRED_GTKLOCK_PACKAGES: &[&str] = &["gtklock", "gtklock-runshell-module"];
const MANAGED_IDLE_SERVICE_MARKER: &str =
    "# Managed by Genoa Settings. Local edits are preserved rather than overwritten.\n";
// This is the Genoa Sway idle service shipped before units carried the marker
// above.  Its exact content is safe to adopt; anything merely similar may be
// a person's custom service and must remain untouched.
const LEGACY_GENOA_SWAY_IDLE_SERVICE_V1: &str = r#"[Unit]
Description=Genoa idle manager for Sway
After=graphical-session.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStart=/usr/bin/swayidle -w timeout 60 "/usr/bin/brightnessctl set 0%%" resume "/usr/bin/brightnessctl set 15%%" timeout 240 /usr/local/bin/genoa-lock timeout 270 "/usr/bin/swaymsg \"output * dpms off\"" resume "/usr/bin/swaymsg \"output * dpms on\"" timeout 600 "/usr/bin/systemctl suspend" before-sleep /usr/local/bin/genoa-lock after-resume "/usr/bin/systemctl --user restart genoa-sway-idle.service"
Restart=on-failure
RestartSec=2
PassEnvironment=DBUS_SESSION_BUS_ADDRESS SWAYSOCK WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR
"#;
const IDLE_SERVICE_UNITS: &[(&str, &str)] = &[
    (
        "genoa-niri-idle.service",
        include_str!("../../idle-manager/genoa-niri-idle.service"),
    ),
    (
        "genoa-sway-idle.service",
        include_str!("../../idle-manager/genoa-sway-idle.service"),
    ),
];

fn update_suspend_protection_enabled(sys: &impl SystemProbe, home: &Path) -> bool {
    let path = home.join(".config/genoa/idle.toml");
    let Ok(contents) = sys.read_file_to_string(&path) else {
        return true;
    };
    let Ok(document) = contents.parse::<toml_edit::DocumentMut>() else {
        return true;
    };
    let profile = if sys.get_env_var("SWAYSOCK").is_some() {
        Some("sway")
    } else if sys.get_env_var("NIRI_SOCKET").is_some() {
        Some("niri")
    } else {
        None
    };
    suspend_protection_enabled(&document, profile)
}

fn suspend_protection_enabled(document: &toml_edit::DocumentMut, profile: Option<&str>) -> bool {
    let legacy_value = document
        .get("inhibit_suspend_while_updating")
        .and_then(toml_edit::Item::as_bool)
        .unwrap_or(true);
    let Some(profile) = profile else {
        return legacy_value;
    };
    document
        .get("profiles")
        .and_then(toml_edit::Item::as_table_like)
        .and_then(|profiles| profiles.get(profile))
        .and_then(toml_edit::Item::as_table_like)
        .and_then(|settings| settings.get("inhibit_suspend_while_updating"))
        .and_then(toml_edit::Item::as_bool)
        .unwrap_or(legacy_value)
}

fn run_with_suspend_protection(
    sys: &(impl SystemProbe + UserCommands),
    home: &Path,
    arguments: &[String],
) -> Option<i32> {
    if arguments
        .iter()
        .any(|argument| argument == IDLE_INHIBITED_ARGUMENT)
        || !update_suspend_protection_enabled(sys, home)
    {
        return None;
    }
    let mut args = arguments.iter().skip(1).cloned().collect::<Vec<_>>();
    args.push(IDLE_INHIBITED_ARGUMENT.into());
    match sys.inhibit_sleep(&args) {
        Ok(code) => Some(code),
        Err(error) => {
            eprintln!("   ⚠️  Could not enable suspend protection: {error}");
            None
        }
    }
}

/// Deploys the only privileged portion of the DNS toggle outside the
/// user-writable Cargo bin directory, then ties pkexec to that path and its
/// single permitted argument.
fn install_cloudflare_toggle_helper(
    sys: &(impl SystemProbe + RootFiles),
    repo_root: &Path,
) -> Result<(), std::io::Error> {
    let source = repo_root.join(CF_TOGGLE_HELPER_SOURCE);
    if !sys.path_exists(&source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "Cloudflare toggle helper was not built: {}",
                source.display()
            ),
        ));
    }

    sys.create_root_dir_all(Path::new("/usr/libexec/genoa"))?;
    sys.install_file_to_root(&source, Path::new(CF_TOGGLE_HELPER_PATH), "755")?;
    sys.create_root_dir_all(Path::new("/usr/share/polkit-1/actions"))?;
    sys.install_string_to_root_file(Path::new(CF_TOGGLE_POLICY_PATH), CF_TOGGLE_POLICY, "644")?;
    Ok(())
}

/// Installs the experimental locker at a fixed, root-owned path.  Every
/// desktop integration invokes this exact path so a user-writable Cargo bin
/// directory can never decide what locks the session.
fn install_genoa_lock(
    sys: &(impl SystemProbe + RootFiles),
    repo_root: &Path,
) -> Result<(), std::io::Error> {
    let source = repo_root.join(GENOA_LOCK_SOURCE);
    let idle_suspend_source = repo_root.join(GENOA_IDLE_SUSPEND_SOURCE);
    let helper_source = repo_root.join(GENOA_LOCK_PAM_HELPER_SOURCE);
    if !sys.path_exists(&source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Genoa Lock was not built: {}", source.display()),
        ));
    }
    if !sys.path_exists(&helper_source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "Genoa Lock PAM helper was not built: {}",
                helper_source.display()
            ),
        ));
    }
    if !sys.path_exists(&idle_suspend_source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "Genoa idle suspend helper was not built: {}",
                idle_suspend_source.display()
            ),
        ));
    }

    sys.create_root_dir_all(Path::new("/usr/local/bin"))?;
    sys.install_file_to_root(&source, Path::new(GENOA_LOCK_PATH), "755")?;
    sys.install_file_to_root(
        &idle_suspend_source,
        Path::new(GENOA_IDLE_SUSPEND_PATH),
        "755",
    )?;
    sys.create_root_dir_all(Path::new("/usr/local/lib/genoa"))?;
    sys.install_file_to_root(&helper_source, Path::new(GENOA_LOCK_PAM_HELPER_PATH), "755")?;
    sys.create_root_dir_all(Path::new("/etc/pam.d"))?;
    sys.install_string_to_root_file(Path::new(GENOA_LOCK_PAM_PATH), GENOA_LOCK_PAM_POLICY, "644")?;
    Ok(())
}

/// Deploys the compositor-specific idle units. Startup configuration selects
/// exactly one unit and imports that compositor's Wayland socket first.
fn setup_idle_services(
    home: &Path,
    sys: &(impl SystemProbe + UserConfig + UserCommands),
) -> Result<(), std::io::Error> {
    let systemd_user_dir = home.join(".config/systemd/user");
    sys.create_dir_all(&systemd_user_dir)?;

    let mut updates = Vec::new();
    for &(name, contents) in IDLE_SERVICE_UNITS {
        let destination = systemd_user_dir.join(name);
        match sys.read_file_to_string(&destination) {
            Ok(existing) if existing == contents => continue,
            Ok(existing) if is_recognized_legacy_idle_service(name, &existing) => {
                println!(
                    "   🔄 Adopting Genoa's previous {} service definition.",
                    name
                );
            }
            Ok(existing) if !existing.contains(MANAGED_IDLE_SERVICE_MARKER) => {
                eprintln!(
                    "   ⚠️  {} was changed outside Genoa; leaving it untouched.",
                    destination.display()
                );
                continue;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        updates.push((destination, contents));
    }
    publish_user_units(sys, updates)
}

// A committed unit needs a reload even if its directory sync or a later
// publication fails. A retry may see identical contents and skip the write.
fn publish_user_units<'a>(
    sys: &(impl UserConfig + UserCommands),
    updates: impl IntoIterator<Item = (std::path::PathBuf, &'a str)>,
) -> std::io::Result<()> {
    let mut changed = false;
    let result = updates.into_iter().try_for_each(|(path, contents)| {
        let result = sys.publish_user_file(&path, contents);
        changed |= !matches!(result, Err(PublishError::BeforeCommit(_)));
        result
    });
    if changed && let Err(error) = sys.run_cmd("systemctl", &["--user", "daemon-reload"]) {
        if result.is_ok() {
            return Err(error);
        }
        eprintln!("Could not reload updated user services: {error}");
    }
    result.map_err(Into::into)
}

fn is_recognized_legacy_idle_service(name: &str, contents: &str) -> bool {
    match name {
        "genoa-sway-idle.service" => {
            contents.trim_end_matches('\n')
                == LEGACY_GENOA_SWAY_IDLE_SERVICE_V1.trim_end_matches('\n')
        }
        // A service produced by an early settings build may only lack the
        // marker. Accept exactly that representation, never a partial match.
        _ => IDLE_SERVICE_UNITS.iter().any(|(managed_name, current)| {
            *managed_name == name
                && contents == current.replacen(MANAGED_IDLE_SERVICE_MARKER, "", 1)
        }),
    }
}

/// Remove the retired locker only after the new root-owned locker is present
/// and every managed active configuration has been migrated.  A custom config
/// that still invokes gtklock leaves the old package in place rather than
/// risking a machine without a working screen lock.
fn retire_gtklock(
    sys: &(impl SystemProbe + UserConfig + PackageManager),
    home: &Path,
) -> Result<(), std::io::Error> {
    if !migrate_gtklock_lock_commands(sys, home)? {
        eprintln!(
            "   ⚠️  Gtklock is still referenced by a custom active config; leaving it installed."
        );
        return Ok(());
    }

    let mut installed = Vec::new();
    for &package in RETIRED_GTKLOCK_PACKAGES {
        if sys.is_package_installed(package)? {
            installed.push(package)
        }
    }
    if !installed.is_empty() {
        sys.packages(PackageAction::Remove, &installed)?;
    }

    remove_retired_gtklock_config(sys, home)?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct RunOptions {
    refresh_mode: bool,
    sync_packages: bool,
    release_root: bool,
}

/// On the first legacy refresh, the just-built updater can create its isolated
/// signed-release keyring in the same terminal. Release-owned refreshes and
/// ordinary installs intentionally never invoke this compatibility handoff.
fn offer_signed_release_migration(
    sys: &(impl SystemProbe + UserCommands),
    home: &Path,
    repo_root: &Path,
    options: &RunOptions,
) {
    if !options.refresh_mode || options.release_root {
        return;
    }
    let key = repo_root.join("sysScripts/updater/assets/genoa-pubkey.asc");
    let updater = home.join(".cargo/bin/updater");
    if !sys.is_regular_file(&key).unwrap_or(false)
        || !sys.is_regular_file(&updater).unwrap_or(false)
    {
        return;
    }
    println!("\n🔐 Completing the signed-release updater migration...");
    if let Some(program) = updater.to_str()
        && let Err(error) = sys.run_cmd(program, &["--initialize-release-trust"])
    {
        eprintln!("   ⚠️  Signed-release verification was not initialized: {error}");
    }
}

/// Generates the user-owned compositor fragments before any config starts
/// including them. This is intentionally unprivileged: a modified settings
/// binary can only affect the invoking user's configuration, never root state.
fn render_managed_compositor_config(
    sys: &(impl SystemProbe + UserCommands),
    home: &Path,
) -> Result<(), String> {
    let settings = home.join(".cargo/bin/genoa-settings");
    if !sys.is_regular_file(&settings).map_err(|e| e.to_string())? {
        return Err(format!("{} is not installed", settings.display()));
    }
    sys.run_cmd(
        settings.to_str().ok_or("Invalid settings path")?,
        &["--render-managed-config"],
    )
    .map_err(|e| e.to_string())
}

fn parse_run_options(args: &[String]) -> RunOptions {
    let refresh_mode = args.iter().any(|arg| arg == "--refresh-configs");

    // This flag is an updater-only optimization. A fresh install always syncs
    // packages, and refresh mode keeps its legacy behavior unless told to skip.
    let sync_packages = !refresh_mode || !args.iter().any(|arg| arg == "--skip-package-sync");
    let release_root = args.iter().any(|arg| arg == "--release-root");

    RunOptions {
        refresh_mode,
        sync_packages,
        release_root,
    }
}

// ---------- Main Execution ------_-------

fn main() {
    if let Some(code) = root_helper::dispatch() {
        std::process::exit(code);
    }
    // Check process credentials before resolving per-user paths. Keep the
    // sudo-session guard even when sudo selected a non-root account.
    if rustix::process::geteuid().is_root() || std::env::var_os("SUDO_USER").is_some() {
        eprintln!(
            "{}",
            "❌ CRITICAL ERROR: Do not run this script as root or with sudo!"
                .red()
                .bold()
        );
        eprintln!("Please run it as your standard Wayland user.");
        eprintln!("The script is designed to safely elevate privileges internally when needed.");
        std::process::exit(1);
    }

    let home = dirs::home_dir()
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            eprintln!(
                "{}",
                "❌ Critical Error: Could not determine home directory.".red()
            );
            std::process::exit(1);
        });
    let live_sys = LiveEnv;
    // 0. Parse Arguments
    let args: Vec<String> = std::env::args().collect();
    if let Some(exit_code) = run_with_suspend_protection(&live_sys, &home, &args) {
        std::process::exit(exit_code);
    }
    let run_options = parse_run_options(&args);
    let refresh_mode = run_options.refresh_mode;
    if run_options.release_root && !refresh_mode {
        eprintln!("❌ --release-root may only be used with --refresh-configs.");
        std::process::exit(1);
    }

    let previous_repo_root = read_repo_root_from_config(&live_sys, &home);
    let has_existing_install =
        live_sys.path_exists(&home.join(".config/rust-dotfiles/config.toml"));
    if !run_options.release_root {
        migrate_legacy_users(&live_sys, &home);
    }

    let repo_root = resolve_repo_root(&live_sys, &home).unwrap_or_else(|e| {
        eprintln!("❌ Error determining repository root: {}", e);
        std::process::exit(1);
    });
    // Existing Genoa systems retain their current behaviour unless they already
    // opted into the persisted LTS policy. New installs choose below, after
    // sudo is available to write that policy safely.
    let mut kernel_flavor = read_kernel_flavor(&live_sys).unwrap_or(KernelFlavor::Mainline);

    if let Err(e) = live_sys.authenticate() {
        eprintln!("❌ Sudo required: {e}");
        std::process::exit(1);
    }
    if let Err(e) = live_sys.prepare_root_helper() {
        eprintln!("❌ Cannot prepare the root file helper: {e}");
        std::process::exit(1);
    }
    if refresh_mode {
        println!("{}", "🔄 Running in CONFIG REFRESH MODE".magenta().bold());
        if let Err(e) = migrate_mkinitcpio_to_systemd_initramfs(&live_sys) {
            eprintln!("   ❌ Failed to migrate the initramfs configuration: {}", e);
            std::process::exit(1);
        }
    } else {
        // ==========================================
        //  FULL INSTALL MODE (Fresh Install Only)
        // ==========================================
        println!(
            "{}",
            "🚀 Starting Rust Wayland Power Installation..."
                .green()
                .bold()
        );

        if let Err(e) = migrate_mkinitcpio_to_systemd_initramfs(&live_sys) {
            eprintln!("   ❌ Failed to migrate the initramfs configuration: {}", e);
            std::process::exit(1);
        }

        let manage_boot = kernel::inputs::manages_boot(&live_sys);
        if manage_boot && !has_existing_install && read_kernel_flavor(&live_sys).is_none() {
            println!("\n{}", "🐧 Choosing kernel policy...".blue().bold());
            kernel_flavor = prompt_for_kernel_flavor();
            if let Err(e) = persist_kernel_flavor(&live_sys, kernel_flavor) {
                eprintln!("   ❌ Failed to save kernel policy: {}", e);
                std::process::exit(1);
            }
        }

        let lts_uki = if manage_boot && !has_existing_install && kernel_flavor == KernelFlavor::Lts
        {
            println!("\n{}", "🐧 Preparing LTS kernel...".blue().bold());
            match prepare_lts_uki(&live_sys) {
                Ok(uki) => uki,
                Err(e) => {
                    eprintln!("   ❌ Failed to prepare the LTS kernel: {}", e);
                    std::process::exit(1);
                }
            }
        } else {
            None
        };

        // GPU Drivers Checkpoint & Exit Logic
        let state_file = home.join(".cache/rust_installer_drivers_done");

        if live_sys.path_exists(&state_file) {
            println!(
                "\n{}",
                "✅ Drivers already installed (Checkpoint found). Skipping to prevent crash."
                    .green()
            );
        } else {
            println!(
                "\n{}",
                "🔍 Detecting GPU Hardware & Installing Base Drivers..."
                    .blue()
                    .bold()
            );
            let gpu = detect_gpu(&live_sys);
            match gpu {
                GpuVendor::Nvidia(_) if !manage_boot => {
                    eprintln!(
                        "   ⚠️  Install NVIDIA drivers and rebuild your boot images manually."
                    );
                }
                GpuVendor::Nvidia(NvidiaArch::Turing) => {
                    println!("   👉 NVIDIA Turing Detected (GTX 16xx / RTX 20xx).");
                    if let Err(e) = setup_turing_gpu(kernel_flavor, &live_sys) {
                        eprintln!("   ❌ Failed to install legacy NVIDIA drivers: {}", e);
                        std::process::exit(1);
                    }
                }
                GpuVendor::Nvidia(NvidiaArch::Modern) => {
                    println!("   👉 Modern NVIDIA Detected (RTX 30xx/40xx/Blackwell).");
                    if let Err(e) =
                        install_pacman_packages(&live_sys, modern_nvidia_packages(kernel_flavor))
                    {
                        eprintln!("   ❌ Failed to install NVIDIA drivers: {}", e);
                        std::process::exit(1);
                    }
                    // The GUI checkpoint below exits before the normal hardware
                    // enforcement stage. Apply the boot-critical NVIDIA setup now
                    // so the first installer pass is complete before rebooting.
                    if let Err(e) = apply_nvidia_configs(&NvidiaArch::Modern, &live_sys) {
                        eprintln!("   ❌ Failed to configure NVIDIA power management: {}", e);
                        std::process::exit(1);
                    }
                    if let Err(e) = configure_rhit_dell_pro_max_niri(&live_sys) {
                        eprintln!("   ❌ Failed to configure Niri GPU selection: {}", e);
                        std::process::exit(1);
                    }
                }
                GpuVendor::Amd => {
                    println!("   👉 AMD Detected.");
                    if let Err(e) = install_pacman_packages(&live_sys, AMD_PACKAGES) {
                        eprintln!("   ❌ Failed to install AMD drivers: {}", e);
                        std::process::exit(1);
                    }
                }
                GpuVendor::Intel => println!("   👉 Intel Detected (Drivers in common)."),
                GpuVendor::Unknown => println!("   ⚠️  No dedicated GPU detected."),
            }

            if let Some(uki) = &lts_uki
                && let Err(e) = finalize_lts_uki(&live_sys, uki)
            {
                eprintln!(
                    "   ❌ Failed to validate and select the LTS boot entry: {}",
                    e
                );
                std::process::exit(1);
            }

            let is_gui = live_sys.get_env_var("WAYLAND_DISPLAY").is_some()
                || live_sys.get_env_var("DISPLAY").is_some();

            if is_gui && manage_boot {
                println!("\n{}", "⚠️  GRAPHICS DRIVERS INSTALLED".yellow().bold());
                println!("We must reboot to load the new kernel modules safely.");

                if let Err(error) = live_sys
                    .create_dir_all(&home.join(".cache"))
                    .and_then(|()| {
                        live_sys
                            .create_user_file(&state_file, "Drivers installed successfully.\n")
                            .map_err(Into::into)
                    })
                {
                    eprintln!("Could not save the graphics checkpoint: {error}");
                    std::process::exit(1);
                }

                println!(
                    "{}",
                    "✅ Checkpoint saved. Please REBOOT and RUN THIS SCRIPT AGAIN."
                        .green()
                        .bold()
                );
                let should_reboot = inquire::Confirm::new("Reboot now?")
                    .with_default(true)
                    .prompt()
                    .unwrap_or(true);
                if should_reboot {
                    let _ = live_sys.reboot();
                }
                std::process::exit(0);
            }
        }

        // A second installer pass skips the graphics checkpoint, but it still
        // needs to rebuild and select the LTS image prepared above.
        if live_sys.path_exists(&state_file)
            && let Some(uki) = &lts_uki
            && let Err(e) = finalize_lts_uki(&live_sys, uki)
        {
            eprintln!(
                "   ❌ Failed to validate and select the LTS boot entry: {}",
                e
            );
            std::process::exit(1);
        }

        println!("\n{}", "🦀 Setting up Rust (rustup)...".blue().bold());
        let _ = live_sys.run_cmd_ignore_err("rustup", &["default", "stable"]);
    }

    // ==========================================
    //  SHARED LOGIC (Runs on Install AND Refresh)
    // ==========================================

    // 1. Sync required repository packages. Optional applications, including
    // AUR software, are selected separately and never make base installation
    // depend on Yay.
    if run_options.sync_packages {
        println!("\n{}", "📦 Syncing Standard Packages...".blue().bold());
        let mut common_pkgs = match load_effective_packages(&live_sys, &repo_root, &home) {
            Ok(pkgs) => pkgs,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                println!("   ⚠️  Release package list not found. Skipping package installation.");
                Vec::new()
            }
            Err(e) => {
                eprintln!("   ❌ Failed to read pkglist.txt: {}", e);
                std::process::exit(1);
            }
        };

        let ignored_pkgs = get_ignored_packages(&live_sys);
        common_pkgs.retain(|pkg| !ignored_pkgs.contains(pkg));

        if common_pkgs.is_empty() {
            println!("   ⚠️  No packages found in release or local package lists.");
        } else {
            let pkg_refs: Vec<&str> = common_pkgs.iter().map(|s| s.as_str()).collect();
            if let Err(e) = install_pacman_packages(&live_sys, &pkg_refs) {
                eprintln!("   ❌ Failed to install standard packages: {}", e);
                std::process::exit(1);
            };
        }

        println!("   ✅ Package synchronization complete.");
    }

    println!("\n{}", "🌐 Configuring DNS proxy...".blue().bold());
    if let Err(e) = configure_dns(&live_sys) {
        eprintln!("   ❌ Failed to configure dnscrypt-proxy: {}", e);
        std::process::exit(1);
    }
    println!("   ✅ DNS proxy ready.");

    println!("\n{}", "🖨️  Configuring printing services...".blue().bold());
    if let Err(e) = configure_printing_services(&live_sys) {
        eprintln!("   ❌ Failed to configure printing services: {}", e);
        std::process::exit(1);
    }
    println!("   ✅ Printing services ready.");

    if kernel::inputs::manages_boot(&live_sys) {
        println!("\n{}", "🔇 Configuring quiet boot...".blue().bold());
        if let Err(e) = configure_quiet_boot(&live_sys) {
            eprintln!("   ❌ Failed to configure quiet boot: {e}");
            std::process::exit(1);
        }
        if let Err(error) = kernel::retire_signing_hook(&live_sys) {
            eprintln!("   ⚠️  Could not retire Genoa's previous signing hook: {error}");
        }
        println!("   ✅ Boot configuration check complete.");
    }

    // 2. Re-compile Rust Apps (Ensures updates to your tools are applied)
    println!("\n{}", "🦀 Syncing Custom Rust Apps...".blue().bold());
    // GUARANTEE Rust toolchain is loaded and set to stable (fixes GUI launcher bug)
    let _ = live_sys.run_cmd_silently_ignore_err("rustup", &["default", "stable"]);

    // Install the sidebar's packaged EDS dependency before compiling the app.
    if let Err(e) = install_clepsydre_package(&live_sys) {
        eprintln!(
            "   ❌ Failed to install the clepsydre dependency required by sidebar: {}",
            e
        );
        std::process::exit(1);
    }

    if let Err(e) = remove_retired_tool_sources(&live_sys, &repo_root) {
        eprintln!("   ❌ Failed to remove retired tool sources: {}", e);
        std::process::exit(1);
    }

    let custom_apps_built = match build_custom_apps(&live_sys, &home, &repo_root) {
        Ok(()) => true,
        Err(e) => {
            println!("   ⚠️  Failed to build custom Rust apps: {}", e);
            false
        }
    };
    // Re-deploy this root-owned helper on every updater pass when its most
    // recently built binary is available. This repairs ownership and traversal
    // mode drift even if an unrelated custom Rust app failed to build.
    let helper_installed = match install_cloudflare_toggle_helper(&live_sys, &repo_root) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("   ⚠️  Failed to install the Cloudflare DNS helper: {e}");
            false
        }
    };
    if custom_apps_built {
        let mut helpers_installed = helper_installed;
        let managed_compositor_config_ready =
            match render_managed_compositor_config(&live_sys, &home) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("   ⚠️  Failed to render managed compositor config: {error}");
                    false
                }
            };
        let mut idle_protection_ready = false;
        match install_genoa_lock(&live_sys, &repo_root) {
            Ok(()) => {
                idle_protection_ready = true;
                match retire_gtklock(&live_sys, &home) {
                    Ok(()) => {}
                    Err(e) => {
                        eprintln!("   ⚠️  Failed to retire gtklock safely: {e}");
                        helpers_installed = false;
                    }
                }
            }
            Err(e) => {
                eprintln!("   ⚠️  Failed to install Genoa Lock; keeping gtklock installed: {e}");
                helpers_installed = false;
            }
        }
        if idle_protection_ready {
            let idle_result = setup_idle_services(&home, &live_sys)
                .and_then(|()| migrate_idle_service_commands(&live_sys, &home));
            if let Err(error) = idle_result {
                eprintln!("   ⚠️  Failed to deploy idle resume protection: {error}");
            } else if managed_compositor_config_ready {
                match migrate_managed_compositor_config(&live_sys, &home) {
                    Ok(()) => println!("   ✅ Idle resume protection ready."),
                    Err(error) => {
                        eprintln!("   ⚠️  Failed to migrate managed compositor config: {error}")
                    }
                }
            } else {
                eprintln!(
                    "   ⚠️  Idle resume protection is ready, but managed compositor migration was skipped."
                );
            }
        }
        offer_signed_release_migration(&live_sys, &home, &repo_root, &run_options);
        if helpers_installed {
            println!("   ✅ Custom Rust apps ready.");
        }
    }

    if let Err(e) = configure_tlp(&live_sys, &repo_root) {
        eprintln!("   ❌ Failed to configure TLP power management: {e}");
    }

    let update_only_mode = has_existing_install && !refresh_mode;
    if update_only_mode {
        println!(
            "\n{}",
            "ℹ️  Existing install detected. Limiting this run to pkglist + sysScripts sync."
                .yellow()
                .bold()
        );

        // Existing installations normally skip system configuration. NVIDIA
        // power-management repairs are safe and needed to migrate older runs
        // that completed the driver checkpoint without reaching that stage.
        match configure_detected_nvidia(kernel_flavor, &live_sys) {
            Ok(true) => {
                if let Err(e) = enforce_session_order(&live_sys, true, &repo_root) {
                    eprintln!("   ❌ Failed to refresh NVIDIA session integration: {}", e);
                    std::process::exit(1);
                }
                println!("   ✅ NVIDIA integration ready.");
            }
            Ok(false) => println!("   ✅ Hardware integration check complete."),
            Err(e) => {
                eprintln!("   ❌ Failed to configure NVIDIA hardware: {}", e);
                std::process::exit(1);
            }
        }
    } else {
        println!(
            "\n{}",
            "⚙️  Applying System Configurations...".blue().bold()
        );
        if let Err(e) = optimize_pacman_config(&live_sys) {
            eprintln!("   ❌ Failed to optimize pacman configuration: {}", e);
        }

        // 3. Hardware Enforcement
        let is_nvidia = configure_detected_nvidia(kernel_flavor, &live_sys).unwrap_or_else(|e| {
            eprintln!("   ❌ Failed to configure NVIDIA hardware: {}", e);
            std::process::exit(1);
        });

        if let Err(e) = enforce_session_order(&live_sys, is_nvidia, &repo_root) {
            eprintln!("   ❌ Failed to enforce session order: {}", e);
            std::process::exit(1);
        }

        // 4. Check or install battery-daemon
        if let Err(e) = setup_battery_daemon(&home, &live_sys) {
            eprintln!("   ❌ Failed to set up battery-daemon: {}", e);
        }
    }

    // 5. Finalize
    if !refresh_mode {
        if has_existing_install {
            // --- UPDATE MODE (safe for personal configs) ---
            if run_options.release_root {
                println!(
                    "\n{}",
                    "🔒 Verified release refresh: keeping personal dotfile links unchanged."
                        .blue()
                        .bold()
                );
            } else {
                println!(
                    "\n{}",
                    "🔧 Repairing managed symlink targets...".blue().bold()
                );
                repair_repo_symlink_targets(
                    &live_sys,
                    &home,
                    previous_repo_root.as_deref(),
                    &repo_root,
                );
                if let Err(e) = write_repo_root(&live_sys, &home, &repo_root) {
                    eprintln!("   ⚠️ Failed to write repository root to config: {}", e);
                }
            }
            patch_waybar_known_genoa_commands(&live_sys, &home);

            print_logo();
            println!(
                "\n{}",
                "✅ System Synced. Personal configs preserved; managed symlinks repaired."
                    .green()
                    .bold()
            );
        } else {
            // --- FRESH INSTALL ONLY ---
            println!("\n{}", "🔗 Linking Config Files...".blue().bold());
            if let Err(e) = link_dotfiles_and_copy_resources(&live_sys, &home, &repo_root) {
                eprintln!("   ❌ Failed to link configuration files safely: {}", e);
                std::process::exit(1);
            }

            if let Err(e) = configure_system(&live_sys, &home) {
                eprintln!("   ❌ Failed to configure system services: {}", e);
                std::process::exit(1);
            }

            if let Err(e) = setup_librewolf(&live_sys, &home) {
                eprintln!("   ⚠️ Failed to configure LibreWolf: {}", e);
            }
            setup_papers(&live_sys);
            setup_waybar_configs(&live_sys, &home);
            patch_waybar_known_genoa_commands(&live_sys, &home);
            if let Err(e) = setup_secrets_and_geoclue(&live_sys, &home) {
                eprintln!("   ⚠️ Failed to set up secrets and geoclue: {}", e);
            }
            if let Err(e) = write_repo_root(&live_sys, &home, &repo_root) {
                eprintln!("   ⚠️ Failed to write repository root to config: {}", e);
            }
            finalize_setup(&live_sys, &home); // Neovim/Tmux plugins

            print_logo();
            println!(
                "\n{}",
                "✅ Installation Complete! Please Reboot.".green().bold()
            );
        }
    } else {
        // --- REFRESH MODE (Updater) ---
        if run_options.release_root {
            println!(
                "\n{}",
                "🔒 Verified release refresh: preserving personal dotfile links."
                    .blue()
                    .bold()
            );
        } else {
            println!(
                "\n{}",
                "🔧 Repairing managed symlink targets...".blue().bold()
            );
            repair_repo_symlink_targets(
                &live_sys,
                &home,
                previous_repo_root.as_deref(),
                &repo_root,
            );
            if let Err(e) = write_repo_root(&live_sys, &home, &repo_root) {
                eprintln!("   ⚠️ Failed to write repository root to config: {}", e);
            }
        }
        patch_waybar_known_genoa_commands(&live_sys, &home);
        if let Err(e) = setup_secrets_and_geoclue(&live_sys, &home) {
            eprintln!("   ⚠️ Failed to set up secrets and geoclue: {}", e);
        }

        print_logo();
        println!(
            "\n{}",
            "✅ System Synced & Configs Refreshed Successfully."
                .green()
                .bold()
        );
    }
}

/// Applies the NVIDIA runtime configuration whenever NVIDIA hardware is present.
/// Kept separate from the broader system setup so update-only runs can repair
/// the driver checkpoint safely.
fn configure_detected_nvidia(
    kernel_flavor: KernelFlavor,
    sys: &(impl SystemProbe + UserCommands + PackageManager + RootFiles + SystemServices + BootManager),
) -> Result<bool, std::io::Error> {
    let GpuVendor::Nvidia(arch) = detect_gpu(sys) else {
        return Ok(false);
    };

    if !kernel::inputs::manages_boot(sys) {
        eprintln!("   ⚠️  Leaving NVIDIA driver packages to your existing boot setup.");
    } else if arch == NvidiaArch::Turing {
        setup_turing_gpu(kernel_flavor, sys)?;
    } else {
        // Update runs also repair systems where older GPU detection skipped an
        // NVIDIA 3D controller and therefore never installed its driver.
        install_pacman_packages(sys, modern_nvidia_packages(kernel_flavor))?;
    }
    apply_nvidia_configs(&arch, sys)?;
    configure_rhit_dell_pro_max_niri(sys)?;
    Ok(true)
}

/// Install the user battery warning service and configure UPower shutdown.
fn setup_battery_daemon(
    home: &Path,
    sys: &(impl SystemProbe + UserConfig + UserCommands + RootFiles + SystemServices),
) -> Result<(), std::io::Error> {
    configure_upower(sys)?;

    let systemd_user_dir = home.join(".config/systemd/user");
    let service_dest = systemd_user_dir.join("battery-daemon.service");
    println!("   🔋 Setting up Battery Safety Daemon...");

    // Make sure the ~/.config/systemd/user/ folder actually exists
    sys.create_dir_all(&systemd_user_dir)?;
    let service_content = include_str!("../../battery-daemon/battery-daemon.service");
    match sys.read_file_to_string(&service_dest) {
        Ok(existing) if existing == service_content => {}
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {
            println!("   📝 Updating battery daemon configuration.");
            publish_user_units(sys, [(service_dest, service_content)])?;
        }
    }

    sys.run_cmd(
        "systemctl",
        &["--user", "enable", "--now", "battery-daemon.service"],
    )?;
    println!("   ✅ Battery Daemon ready.");

    Ok(())
}

fn configure_upower(
    sys: &(impl SystemProbe + RootFiles + SystemServices),
) -> Result<(), std::io::Error> {
    println!("🔋 Enforcing UPower Critical Shutdown at 5%...");

    let upower_conf = Path::new("/etc/UPower/UPower.conf");
    let file_content = sys.read_file_to_string(upower_conf)?;
    let mut needs_update = false;
    let mut lines: Vec<String> = file_content.lines().map(str::to_owned).collect();

    for (key, desired) in [
        ("CriticalPowerAction", "CriticalPowerAction=PowerOff"),
        ("PercentageAction", "PercentageAction=5.0"),
    ] {
        let matches_key = |line: &str| {
            line.split_once('=')
                .is_some_and(|(name, _)| name.trim() == key)
        };
        // Prefer an active assignment even if a commented default comes first.
        let mut found = false;
        lines.retain_mut(|line| {
            if !matches_key(line) {
                return true;
            }
            if found {
                needs_update = true;
                return false;
            }
            found = true;
            if line.trim() != desired {
                *line = desired.to_owned();
                needs_update = true;
            }
            true
        });
        if !found {
            needs_update = true;
            if let Some(default) = lines
                .iter_mut()
                .find(|line| line.trim_start().strip_prefix('#').is_some_and(matches_key))
            {
                *default = desired.to_owned();
            } else {
                lines.push(desired.to_owned());
            }
        }
    }
    if !needs_update {
        return Ok(());
    }

    sys.install_string_to_root_file(upower_conf, &lines.join("\n"), "644")?;

    // restarting to apply changes
    sys.service(ServiceAction::Restart, &["upower.service"])?;

    Ok(())
}
fn print_logo() {
    println!(
        r#"
                                                                                                    
                                             ++++++++++                                             
                                           ++++++++++++++                                           
                                          ++++++++++++++++                                          
                                         ++++++++++++++++++                                         
                                        ++++++++++++++++++++                                        
                                       +++++++++====+++++++++                                       
                                       ++++++=:......:=++++++                                       
                                      +++++=:..........:=+++++                                      
                                      ++++=..............=++++                                      
                                      +++=.=##=......=##-.=+++                                      
                                     ++++:-%%-.-....-%%:.-:++++                                     
                                     +++=.*%%. *....#%%..*.=+++                                     
                                     +++-.#%%#*%....%%%###.-+++                                     
                                     +++-.#%%%%#....#%%%%#.-+++                                     
                                     +++-.+%%%%*....*%%%%+.-+++                                     
                                      ++=.:#%%#:....:#%%#:.=++                                      
                                      +++..:=+:......:+=:..+++                                      
                                     ++++-................-++++                                     
                                     +++++:..............:+++++                                     
                                    +++++++:............:+++++++                                    
                                   +++++**+:............:+**+++++                                   
                                   ++++****+=::......::=+****++++                                   
                                  +++++*********++++*********+++++                                  
                                  +++++++******************+++++++                                  
                                  ++++++:.-+***************:++++++                                  
                                 +++++++....::--------::***-+++++++                                 
                                 ++++++-................+**==++++++                                 
                                 ++++++:................-***-++++++                                 
                                 ++++++:.................***-++++++                                 
                                 ++++++..................+**=++++++                                 
                                 ++++++..................-***++++++                                 
                                 ++++++...................***++++++                                 
                                  +++++:..................=*++++++                                  
                                  +++++-...................:-+++++                                  
                                  +++++=....................=+++++                                  
                                  ++++++:..................:+++++* 
                                   +++++-..................-+++++                                   
                                    +++++:................:+++++                                    
                                    +++++=................++++++                                    
                                     +++++=..............=+++++                                     
                                      +++++=:..........:=+++++                                      
                                       ++++++-........-++++++                                       
                                        ++++++++=--=++++++++                                        
                                          ++++++++++++++++                                          
                                            ++++++++++++                                            
                                               *++++* "#
    );
}
//----------- Unit Tests ---------------------
//--------------------------------------------
//

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;
    use crate::mock_env::Operation as Op;

    fn options(args: &[&str]) -> RunOptions {
        parse_run_options(
            &args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn fresh_installs_always_sync_packages() {
        assert_eq!(
            options(&["install-wizard", "--skip-package-sync"]),
            RunOptions {
                refresh_mode: false,
                sync_packages: true,
                release_root: false,
            }
        );
    }

    #[test]
    fn refresh_mode_preserves_legacy_full_refresh_without_skip_flags() {
        assert_eq!(
            options(&["install-wizard", "--refresh-configs"]),
            RunOptions {
                refresh_mode: true,
                sync_packages: true,
                release_root: false,
            }
        );
    }

    #[test]
    fn refresh_mode_can_skip_only_package_sync() {
        assert_eq!(
            options(&["install-wizard", "--refresh-configs", "--skip-package-sync",]),
            RunOptions {
                refresh_mode: true,
                sync_packages: false,
                release_root: false,
            }
        );
    }

    #[test]
    fn release_refresh_preserves_user_workspace_links() {
        assert_eq!(
            options(&["install-wizard", "--refresh-configs", "--release-root"]),
            RunOptions {
                refresh_mode: true,
                sync_packages: true,
                release_root: true,
            }
        );
    }

    #[test]
    fn suspend_protection_uses_the_matching_compositor_profile() {
        let document = r#"
            inhibit_suspend_while_updating = true

            [profiles.niri]
            inhibit_suspend_while_updating = false

            [profiles.sway]
            inhibit_suspend_while_updating = true
        "#
        .parse::<toml_edit::DocumentMut>()
        .unwrap();

        assert!(!suspend_protection_enabled(&document, Some("niri")));
        assert!(suspend_protection_enabled(&document, Some("sway")));
        assert!(suspend_protection_enabled(&document, None));
    }

    #[test]
    fn suspend_protection_uses_the_legacy_value_when_profile_is_missing() {
        let document = r#"
            inhibit_suspend_while_updating = false
        "#
        .parse::<toml_edit::DocumentMut>()
        .unwrap();

        assert!(!suspend_protection_enabled(&document, Some("niri")));
        assert!(!suspend_protection_enabled(&document, None));
    }

    #[test]
    fn cloudflare_helper_deployment_uses_a_root_owned_fixed_path_and_policy() {
        let env = MockEnv::default();
        let repo = Path::new("/repo");
        let source = repo.join(CF_TOGGLE_HELPER_SOURCE);
        env.fs.borrow_mut().insert(
            source.to_string_lossy().to_string(),
            "compiled helper".to_string(),
        );

        install_cloudflare_toggle_helper(&env, repo).unwrap();

        assert!(
            env.operations
                .borrow()
                .contains(&Op::publish(CF_TOGGLE_HELPER_PATH, 0o755))
        );
        assert_eq!(env.fs.borrow()[CF_TOGGLE_HELPER_PATH], "compiled helper");
        let policy = env.fs.borrow();
        let contents = policy.get(CF_TOGGLE_POLICY_PATH).unwrap();
        assert!(contents.contains("org.freedesktop.policykit.exec.path"));
        assert!(contents.contains("org.freedesktop.policykit.exec.argv1\">toggle"));
    }

    #[test]
    fn gtklock_is_retired_only_after_genoa_lock_and_its_config_migration() {
        let mut env = MockEnv::default();
        let repo = Path::new("/repo");
        let home = Path::new("/home/testuser");
        let source = repo.join(GENOA_LOCK_SOURCE);
        let idle_suspend_source = repo.join(GENOA_IDLE_SUSPEND_SOURCE);
        let helper_source = repo.join(GENOA_LOCK_PAM_HELPER_SOURCE);
        let sway_config = home.join(".config/sway/UserConfigs/UserKeybinds.conf");
        let gtklock_config = home.join(".config/gtklock");
        env.fs.borrow_mut().insert(
            source.to_string_lossy().to_string(),
            "compiled Genoa Lock".to_string(),
        );
        env.fs.borrow_mut().insert(
            idle_suspend_source.to_string_lossy().to_string(),
            "compiled Genoa idle suspend helper".to_string(),
        );
        env.fs.borrow_mut().insert(
            helper_source.to_string_lossy().to_string(),
            "compiled Genoa Lock PAM helper".to_string(),
        );
        env.fs.borrow_mut().insert(
            sway_config.to_string_lossy().to_string(),
            "bindsym Control+Mod1+l exec sh -c 'flock -n /tmp/gtklock.lock gtklock -d'\n"
                .to_string(),
        );
        env.fs
            .borrow_mut()
            .dir(gtklock_config.to_string_lossy().to_string());
        env.installed_packages.insert("gtklock".to_string());
        env.installed_packages
            .insert("gtklock-runshell-module".to_string());

        install_genoa_lock(&env, repo).unwrap();
        retire_gtklock(&env, home).unwrap();

        let log = env.operations.borrow();
        let retire = log
            .iter()
            .position(|op| *op == Op::packages(PackageAction::Remove, RETIRED_GTKLOCK_PACKAGES))
            .unwrap();
        for file in [
            GENOA_LOCK_PATH,
            GENOA_IDLE_SUSPEND_PATH,
            GENOA_LOCK_PAM_HELPER_PATH,
        ] {
            assert!(log[..retire].contains(&Op::publish(file, 0o755)));
        }
        assert!(log[..retire].contains(&Op::publish(GENOA_LOCK_PAM_PATH, 0o644)));
        assert!(
            env.fs
                .borrow()
                .get(sway_config.to_string_lossy().as_ref())
                .is_some_and(|contents| contents.contains("/usr/local/bin/genoa-lock"))
        );
        assert!(!env.path_exists(&gtklock_config));
        assert_eq!(
            env.fs.borrow().get(GENOA_LOCK_PAM_PATH),
            Some(&GENOA_LOCK_PAM_POLICY.to_string())
        );
    }

    #[test]
    fn setup_idle_services_deploys_the_resume_guard_units() {
        let env = MockEnv::default();
        let home = Path::new("/home/testuser");

        setup_idle_services(home, &env).unwrap();

        let files = env.fs.borrow();
        for (name, contents) in IDLE_SERVICE_UNITS {
            let destination = home.join(".config/systemd/user").join(name);
            assert_eq!(
                files.get(destination.to_string_lossy().as_ref()),
                Some(&contents.to_string())
            );
            assert!(
                contents
                    .contains("ExecStartPre=/usr/local/bin/genoa-idle-suspend --record-baseline")
            );
            assert!(contents.contains("ExecStart=%h/.cargo/bin/genoa-idle run"));
        }
        assert!(env.user_commands().contains(&(
            "systemctl".to_string(),
            vec!["--user".to_string(), "daemon-reload".to_string()]
        )));
    }

    #[test]
    fn setup_idle_services_adopts_only_the_exact_legacy_sway_unit() {
        let env = MockEnv::default();
        let home = Path::new("/home/testuser");
        let service = home.join(".config/systemd/user/genoa-sway-idle.service");
        env.fs.borrow_mut().insert(
            service.to_string_lossy().to_string(),
            format!("{LEGACY_GENOA_SWAY_IDLE_SERVICE_V1}\n"),
        );

        setup_idle_services(home, &env).unwrap();

        assert_eq!(
            env.read_file_to_string(&service).unwrap(),
            IDLE_SERVICE_UNITS[1].1
        );
    }

    #[test]
    fn setup_idle_services_preserves_an_unrecognized_sway_unit() {
        let env = MockEnv::default();
        let home = Path::new("/home/testuser");
        let service = home.join(".config/systemd/user/genoa-sway-idle.service");
        let custom = "[Service]\nExecStart=/home/testuser/bin/my-idle\n";
        env.fs
            .borrow_mut()
            .insert(service.to_string_lossy().to_string(), custom.to_string());

        setup_idle_services(home, &env).unwrap();

        assert_eq!(env.read_file_to_string(&service).unwrap(), custom);
    }

    #[test]
    fn gtklock_is_preserved_when_a_custom_active_command_needs_manual_migration() {
        let mut env = MockEnv::default();
        let home = Path::new("/home/testuser");
        let sway_config = home.join(".config/sway/swayidle.sh");
        let gtklock_config = home.join(".config/gtklock");
        env.fs.borrow_mut().insert(
            sway_config.to_string_lossy().to_string(),
            "timeout 30 'gtklock --custom-flag'\n".to_string(),
        );
        env.fs
            .borrow_mut()
            .dir(gtklock_config.to_string_lossy().to_string());
        env.installed_packages.insert("gtklock".to_string());

        retire_gtklock(&env, home).unwrap();

        assert!(
            !env.operations
                .borrow()
                .iter()
                .any(|op| matches!(op, Op::Packages(PackageAction::Remove, _)))
        );
        assert!(env.path_exists(&gtklock_config));
    }

    #[test]
    fn test_setup_battery_daemon() {
        let env = MockEnv::default();
        env.fs.borrow_mut().insert(
            "/home/.config/systemd/user/battery-daemon.service".to_string(),
            "\nolder content\n".to_string(),
        );
        env.fs.borrow_mut().insert(
            "/etc/UPower/UPower.conf".to_string(),
            "\nPercentageAction=5.0\nCriticalPowerAction=PowerOff\n".to_string(),
        );
        let result = setup_battery_daemon(std::path::Path::new("/home"), &env);
        let log = env.user_commands();
        assert!(result.is_ok());
        assert!(
            log.contains(&(
                "systemctl".to_string(),
                vec!["--user".to_string(), "daemon-reload".to_string()]
            )),
            "Expected daemon-reload to be triggered when service file is updated"
        );
    }
    #[test]
    fn test_setup_battery_daemon_without_update() {
        let env = MockEnv::default();
        env.fs.borrow_mut().insert(
            "/home/.config/systemd/user/battery-daemon.service".to_string(),
            include_str!("../../battery-daemon/battery-daemon.service").to_string(),
        );
        env.fs.borrow_mut().insert(
            "/etc/UPower/UPower.conf".to_string(),
            "\nPercentageAction=5.0\nCriticalPowerAction=PowerOff\n".to_string(),
        );
        let result = setup_battery_daemon(std::path::Path::new("/home"), &env);
        let log = env.user_commands();
        assert!(result.is_ok());
        assert!(
            !log.contains(&(
                "systemctl".to_string(),
                vec!["--user".to_string(), "daemon-reload".to_string()]
            )),
            "Expected no commands to be triggered when service file is already up to date"
        );
        assert_eq!(
            log.len(),
            1,
            "Expected exactly one command to be run for battery daemon setup when no update is needed"
        );
        assert_eq!(
            log[0],
            (
                "systemctl".to_string(),
                vec![
                    "--user".to_string(),
                    "enable".to_string(),
                    "--now".to_string(),
                    "battery-daemon.service".to_string()
                ]
            )
        );
    }

    #[test]
    fn test_configure_upower() {
        let env = MockEnv::default();
        env.fs.borrow_mut().insert(
            "/etc/UPower/UPower.conf".to_string(),
            "\n#PercentageAction=2.0\nCriticalPowerAction=Hibernate\n".to_string(),
        );
        configure_upower(&env).unwrap();
        assert_eq!(
            env.fs.borrow()["/etc/UPower/UPower.conf"],
            "\nPercentageAction=5.0\nCriticalPowerAction=PowerOff"
        );
        assert_eq!(
            *env.operations.borrow(),
            [
                Op::publish("/etc/UPower/UPower.conf", 0o644),
                Op::service(ServiceAction::Restart, &["upower.service"]),
            ]
        );
    }

    #[test]
    fn upower_matches_complete_keys_and_values() {
        let env = MockEnv::default();
        let path = "/etc/UPower/UPower.conf";
        env.fs.borrow_mut().insert(
            path.into(),
            "PercentageAction=5.05\nCriticalPowerAction=PowerOffLater\nPercentageActionOther=7\n# PercentageAction = 10".into(),
        );
        configure_upower(&env).unwrap();
        assert_eq!(
            env.fs.borrow()[path],
            "PercentageAction=5.0\nCriticalPowerAction=PowerOff\nPercentageActionOther=7\n# PercentageAction = 10"
        );
        env.operations.borrow_mut().clear();
        configure_upower(&env).unwrap();
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn upower_preserves_defaults_and_removes_duplicate_active_settings() {
        let env = MockEnv::default();
        let path = "/etc/UPower/UPower.conf";
        env.fs.borrow_mut().insert(
            path.into(),
            "# PercentageAction=2\nPercentageAction=5.0\nPercentageAction = 3\n#CriticalPowerAction=Hibernate\nCriticalPowerAction=PowerOff\nCriticalPowerAction=PowerOff".into(),
        );
        configure_upower(&env).unwrap();
        assert_eq!(
            env.fs.borrow()[path],
            "# PercentageAction=2\nPercentageAction=5.0\n#CriticalPowerAction=Hibernate\nCriticalPowerAction=PowerOff"
        );
        env.operations.borrow_mut().clear();
        configure_upower(&env).unwrap();
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn upower_activates_only_one_default_and_appends_missing_keys() {
        let env = MockEnv::default();
        let path = "/etc/UPower/UPower.conf";
        env.fs.borrow_mut().insert(
            path.into(),
            "# CriticalPowerAction = Hibernate\n#CriticalPowerAction=HybridSleep".into(),
        );
        configure_upower(&env).unwrap();
        assert_eq!(
            env.fs.borrow()[path],
            "CriticalPowerAction=PowerOff\n#CriticalPowerAction=HybridSleep\nPercentageAction=5.0"
        );
    }

    #[test]
    fn test_configure_upower_without_update() {
        let env = MockEnv::default();
        env.fs.borrow_mut().insert(
            "/etc/UPower/UPower.conf".to_string(),
            "\nPercentageAction=5.0\nCriticalPowerAction=PowerOff\n".to_string(),
        );
        let result = configure_upower(&env);
        let log = env.operations.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            0,
            "Expected no commands to be run when UPower config is already correct"
        );
    }
}
