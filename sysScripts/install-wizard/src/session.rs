use crate::CmdExecutor;
use crate::update::install_pacman_packages;
use colored::Colorize;
use std::path::Path;
use toml_edit::{DocumentMut, Item};

const MKINITCPIO_CONFIG_PATH: &str = "/etc/mkinitcpio.conf";
const MKINITCPIO_DROP_IN_DIRECTORY: &str = "/etc/mkinitcpio.conf.d";
const MKINITCPIO_PRESET_DIRECTORY: &str = "/etc/mkinitcpio.d";
const MKINITCPIO_MIGRATION_BACKUP_PATH: &str =
    "/etc/genoa/migrations/mkinitcpio.conf.pre-systemd-initramfs-v1";
const KERNEL_CMDLINE_PATH: &str = "/etc/kernel/cmdline";
const CRYPTTAB_PATH: &str = "/etc/crypttab";
const LUKS_CMDLINE_MIGRATION_BACKUP_PATH: &str =
    "/etc/genoa/migrations/kernel-cmdline.pre-systemd-initramfs-v1";
const LEGACY_HOOKS: &[&str] = &[
    "base",
    "udev",
    "autodetect",
    "microcode",
    "modconf",
    "kms",
    "keyboard",
    "keymap",
    "consolefont",
    "block",
    "filesystems",
    "fsck",
];
const SYSTEMD_HOOKS: &[&str] = &[
    "systemd",
    "autodetect",
    "microcode",
    "modconf",
    "kms",
    "keyboard",
    "sd-vconsole",
    "block",
    "filesystems",
    "fsck",
];
const LEGACY_LUKS_HOOKS: &[&str] = &[
    "base",
    "udev",
    "autodetect",
    "microcode",
    "modconf",
    "kms",
    "keyboard",
    "keymap",
    "consolefont",
    "block",
    "encrypt",
    "filesystems",
    "fsck",
];
const SYSTEMD_LUKS_HOOKS: &[&str] = &[
    "systemd",
    "autodetect",
    "microcode",
    "modconf",
    "kms",
    "keyboard",
    "sd-vconsole",
    "block",
    "sd-encrypt",
    "filesystems",
    "fsck",
];

#[derive(Debug, PartialEq, Eq)]
enum SystemdHookMigration {
    AlreadyConfigured,
    Upgrade {
        config: String,
        migrates_luks_command_line: bool,
    },
    NeedsManualReview,
}

struct LuksCommandLineMigration {
    original: String,
    updated: String,
}

enum LegacyLuksDevice<'a> {
    Uuid(&'a str),
    PartUuid(&'a str),
}

struct LegacyLuksRoot<'a> {
    cryptdevice: std::ops::Range<usize>,
    device: LegacyLuksDevice<'a>,
    mapper: &'a str,
}

/// Configures essential system services and settings, including mkinitcpio sanitation, enabling
/// bluetooth, enabling Pacman cache cleanup, and
/// configuring logind. This function is idempotent and can be safely run multiple times
/// without causing issues.
pub fn configure_system(sys: &impl CmdExecutor, home: &Path) -> Result<(), std::io::Error> {
    sanitize_mkinitcpio(sys)?;
    sys.run_cmd("sudo", &["systemctl", "enable", "bluetooth.service"])?;
    // Prevent Pacman from eating the entire hard drive over time
    println!("   🧹 Enabling automated Pacman cache cleanup...");
    sys.run_cmd("sudo", &["systemctl", "enable", "--now", "paccache.timer"])?;

    // --- ENVIRONMENT & LOGIND ---
    println!("    🔧 Configuring Session Environment (PATH)...");
    let env_dir = home.join(".config/environment.d");
    let env_name = env_dir.join("99-cargo-path.conf");
    let env_file = env_name
        .to_str()
        .ok_or_else(|| std::io::Error::other("Invalid environment file path"))?;

    sys.create_dir_all(&env_dir)?;
    let content = "PATH=$HOME/.cargo/bin:$PATH\n";
    sys.write_string_to_file(env_file, content)?;

    configure_logind(sys)?;
    configure_shell(sys, home)?;
    Ok(())
}

/// Enables local printing, DNS-SD discovery, and mDNS hostname resolution. This is deliberately
/// separate from the fresh-install-only system setup so updates and config-refresh runs repair
/// these services too.
pub fn configure_printing_services(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    println!("   🖨️  Enabling printing and network printer discovery...");
    install_pacman_packages(sys, &["nss-mdns"])?;

    let nsswitch_path = Path::new("/etc/nsswitch.conf");
    let nsswitch_content = sys.read_file_to_string(nsswitch_path)?;
    if let Some(updated) = enable_mdns_hostname_resolution(&nsswitch_content) {
        println!("   🌐 Enabling .local hostname resolution for network printers...");
        sys.install_string_to_root_file(nsswitch_path, &updated, "644")?;
    }

    sys.run_cmd("sudo", &["systemctl", "enable", "--now", "cups.service"])?;
    sys.run_cmd(
        "sudo",
        &["systemctl", "enable", "--now", "avahi-daemon.service"],
    )?;
    Ok(())
}

/// Silences routine kernel and systemd status messages so they cannot draw over tuigreet.
///
/// Genoa's normal boot path is managed by kernel-install through `/etc/kernel/cmdline`. GRUB is
/// supported as a fallback for existing installations. In both cases, only missing parameters are
/// added; a user's existing kernel log level is deliberately preserved.
pub fn configure_quiet_boot(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    const KERNEL_CMDLINE_PATH: &str = "/etc/kernel/cmdline";
    const GRUB_DEFAULT_PATH: &str = "/etc/default/grub";

    let kernel_cmdline_path = Path::new(KERNEL_CMDLINE_PATH);
    if sys.path_exists(kernel_cmdline_path) {
        let content = sys.read_file_to_string(kernel_cmdline_path)?;
        let modified = match add_quiet_boot_parameters(&content) {
            Ok(Some(updated)) => {
                println!("   🔇 Adding quiet boot parameters to /etc/kernel/cmdline...");
                sys.install_string_to_root_file(kernel_cmdline_path, &updated, "644")?
            }
            Ok(None) => false,
            Err(warning) => {
                eprintln!("   ⚠️  {warning}");
                return Ok(());
            }
        };

        // mkinitcpio embeds /etc/kernel/cmdline in a Unified Kernel Image. Rebuild after a
        // source change, and also repair systems updated by an earlier installer version that
        // wrote the source file without rebuilding the image. After the next reboot, `/proc/cmdline`
        // confirms the flags are active and this remains a no-op.
        if modified || !active_kernel_has_quiet_parameter(sys) {
            println!("   🏗️  Rebuilding boot image with the updated command line...");
            if let Err(build_error) = crate::kernel::rebuild_all(sys) {
                if build_error.recovery == crate::kernel::RecoveryState::RecoveryFailed {
                    return Err(build_error.into());
                }
                // If the running kernel already has "quiet", leaving the edit
                // in place would hide a failed rebuild on the next pass.
                if modified {
                    sys.install_string_to_root_file(kernel_cmdline_path, &content, "644")
                        .map_err(|e| {
                            std::io::Error::other(format!(
                                "{build_error}. Failed to restore {KERNEL_CMDLINE_PATH}: {e}"
                            ))
                        })?;
                }
                return Err(build_error.into());
            }
        }
        return Ok(());
    }

    let grub_default_path = Path::new(GRUB_DEFAULT_PATH);
    if !sys.path_exists(grub_default_path) {
        println!("   ℹ️  No supported bootloader command line found; leaving it unchanged.");
        return Ok(());
    }

    let content = sys.read_file_to_string(grub_default_path)?;
    let Some(updated) = add_quiet_boot_parameters_to_grub(&content) else {
        return Ok(());
    };

    println!("   🔇 Adding quiet boot parameters to GRUB's default command line...");
    sys.install_string_to_root_file(grub_default_path, &updated, "644")?;
    if sys.path_exists(Path::new("/boot/grub/grub.cfg")) {
        sys.run_cmd("sudo", &["grub-mkconfig", "-o", "/boot/grub/grub.cfg"])?;
    } else {
        eprintln!(
            "   ⚠️  GRUB config was updated, but /boot/grub/grub.cfg was not found to regenerate."
        );
    }
    Ok(())
}

fn add_quiet_boot_parameters(content: &str) -> Result<Option<String>, String> {
    crate::kernel_cmdline::append_defaults(content, &["quiet", "loglevel=3"])
}

fn active_kernel_has_quiet_parameter(sys: &impl CmdExecutor) -> bool {
    sys.read_file_to_string(Path::new("/proc/cmdline"))
        .is_ok_and(|content| crate::kernel_cmdline::live_has_quiet(&content))
}

// GRUB shell assignments have their own quoting and comment rules.
fn quiet_grub_value(content: &str) -> Option<String> {
    let arguments: Vec<&str> = content.split_whitespace().collect();
    let mut missing = Vec::new();

    if !arguments.contains(&"quiet") {
        missing.push("quiet");
    }
    if !arguments
        .iter()
        .any(|argument| argument.starts_with("loglevel="))
    {
        missing.push("loglevel=3");
    }
    if missing.is_empty() {
        return None;
    }

    let existing = content.trim();
    Some(match existing {
        "" => format!("{}\n", missing.join(" ")),
        _ => format!("{existing} {}\n", missing.join(" ")),
    })
}

/// Updates the normal GRUB boot command line while retaining comments and every existing option.
fn add_quiet_boot_parameters_to_grub(content: &str) -> Option<String> {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let had_trailing_newline = content.ends_with('\n');

    for line in &mut lines {
        let replacement = {
            let trimmed = line.trim_start();
            let Some(value) = trimmed.strip_prefix("GRUB_CMDLINE_LINUX_DEFAULT=") else {
                continue;
            };
            let Some(value) = value.strip_prefix('"') else {
                continue;
            };
            let Some((command_line, suffix)) = value.split_once('"') else {
                continue;
            };
            let updated_command_line = quiet_grub_value(command_line)?;
            let indentation = &line[..line.len() - trimmed.len()];
            format!(
                "{indentation}GRUB_CMDLINE_LINUX_DEFAULT=\"{}\"{suffix}",
                updated_command_line.trim()
            )
        };
        *line = replacement;

        let mut updated = lines.join("\n");
        if had_trailing_newline {
            updated.push('\n');
        }
        return Some(updated);
    }

    None
}

/// Adds the Avahi NSS resolver to the active `hosts:` lookup chain without disturbing the
/// system's other name-service settings. `nss-mdns` must run before `resolve`/`dns`, otherwise
/// CUPS can discover a DNS-SD printer but cannot resolve its `printer.local` hostname.
fn enable_mdns_hostname_resolution(content: &str) -> Option<String> {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let had_trailing_newline = content.ends_with('\n');

    for line in &mut lines {
        let replacement = {
            let trimmed = line.trim_start();
            let Some(services) = trimmed.strip_prefix("hosts:") else {
                continue;
            };

            let (services, comment) = match services.split_once('#') {
                Some((services, comment)) => (services, Some(comment)),
                None => (services, None),
            };
            let mut services: Vec<&str> = services.split_whitespace().collect();
            if services.iter().any(|service| service.starts_with("mdns")) {
                return None;
            }

            let insert_at = services
                .iter()
                .position(|service| *service == "resolve" || *service == "dns")
                .unwrap_or(services.len());
            services.splice(insert_at..insert_at, ["mdns_minimal", "[NOTFOUND=return]"]);

            let indentation = &line[..line.len() - trimmed.len()];
            let mut replacement = format!("{indentation}hosts: {}", services.join(" "));
            if let Some(comment) = comment {
                replacement.push_str(" #");
                replacement.push_str(comment);
            }
            replacement
        };
        *line = replacement;

        let mut updated = lines.join("\n");
        if had_trailing_newline {
            updated.push('\n');
        }
        return Some(updated);
    }

    None
}

/// Cleans up the `mkinitcpio.conf` file to fix the known Archinstall 2025 bug that appends 'o"' to
/// the end of the file,
pub fn sanitize_mkinitcpio(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    // --- SANITIZE MKINITCPIO (Fix Archinstall 2025 Bug) ---
    // This protects NVIDIA users from the 'o"' corruption crash.
    println!("   🧹 Checking mkinitcpio.conf for corruption...");
    let mkinit_path = Path::new("/etc/mkinitcpio.conf");

    // Check if the file specifically ends with the garbage (ignoring whitespace)
    // We read it first to be safe, rather than firing sed blindly.
    if let Ok(content) = sys.read_file_to_string(mkinit_path) {
        let trimmed = content.trim(); // Removes trailing \n
        if trimmed.ends_with("o\"") || trimmed.ends_with("o”") {
            println!("   ⚠️  Corruption detected at end of file. Cleaning up...");
            let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
            let mut last_line = lines.pop().unwrap_or_default();
            if last_line.trim_end().ends_with("o\"") || last_line.trim_end().ends_with("o”") {
                // Remove the offending characters
                last_line = last_line.trim_end_matches(['o', '"', '”']).to_string();
                if !last_line.is_empty() {
                    lines.push(last_line);
                }
            } else {
                // If the last line doesn't match, we put it back (defensive)
                lines.push(last_line);
            }
            let new_content = lines.join("\n") + "\n";
            sys.install_string_to_root_file(mkinit_path, new_content.as_str(), "644")?;
        }
    }
    Ok(())
}

/// Moves the uncomplicated Genoa/Arch hook layout to systemd's initramfs.
///
/// This is intentionally narrow. A successful `mkinitcpio` build cannot prove
/// that an arbitrary encrypted or custom-storage layout will boot, so anything
/// other than the known stock layout is left untouched and requires an explicit
/// acknowledgement before the installer continues.
pub fn migrate_mkinitcpio_to_systemd_initramfs(
    sys: &impl CmdExecutor,
) -> Result<(), std::io::Error> {
    // Dracut and booster users sometimes retain this file after switching
    // generators. It is not Genoa's place to revive an orphaned mkinitcpio
    // configuration during an otherwise unrelated update.
    if !sys.command_exists("mkinitcpio") {
        return Ok(());
    }

    if !mkinitcpio_uses_unambiguous_main_config(sys)? {
        acknowledge_manual_initramfs_review()?;
        return Ok(());
    }

    let config_path = Path::new(MKINITCPIO_CONFIG_PATH);
    let contents = match sys.read_file_to_string(config_path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            acknowledge_manual_initramfs_review()?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };

    match inspect_systemd_hook_migration(&contents) {
        SystemdHookMigration::AlreadyConfigured => Ok(()),
        SystemdHookMigration::NeedsManualReview => acknowledge_manual_initramfs_review(),
        SystemdHookMigration::Upgrade {
            config: updated_config,
            migrates_luks_command_line,
        } => {
            let luks_command_line = if migrates_luks_command_line {
                match standard_luks_command_line_migration(sys)? {
                    Some(migration) => Some(migration),
                    None => return acknowledge_manual_initramfs_review(),
                }
            } else {
                None
            };

            if luks_command_line.is_some() {
                println!(
                    "   🔐 Moving the standard LUKS root configuration to systemd's sd-encrypt format..."
                );
            }

            // Confirm the installed mkinitcpio actually provides both systemd
            // hooks before changing the source configuration.
            let required_hooks: &[&str] = if luks_command_line.is_some() {
                &["systemd", "sd-vconsole", "sd-encrypt"]
            } else {
                &["systemd", "sd-vconsole"]
            };
            for hook in required_hooks {
                sys.command_output("mkinitcpio", &["-H", hook])
                    .map_err(|error| {
                        std::io::Error::other(format!(
                            "mkinitcpio does not support the required '{hook}' hook: {error}"
                        ))
                    })?;
            }

            println!("   🔄 Moving the standard initramfs layout to systemd...");
            sys.create_root_dir_all(Path::new("/etc/genoa/migrations"))?;
            sys.install_string_to_root_file(
                Path::new(MKINITCPIO_MIGRATION_BACKUP_PATH),
                &contents,
                "600",
            )?;

            if let Some(migration) = &luks_command_line {
                sys.install_string_to_root_file(
                    Path::new(LUKS_CMDLINE_MIGRATION_BACKUP_PATH),
                    &migration.original,
                    "600",
                )?;
            }

            sys.install_string_to_root_file(config_path, &updated_config, "644")?;
            if let Some(migration) = &luks_command_line
                && let Err(error) = sys.install_string_to_root_file(
                    Path::new(KERNEL_CMDLINE_PATH),
                    &migration.updated,
                    "644",
                )
            {
                let _ = sys.install_string_to_root_file(config_path, &contents, "644");
                return Err(std::io::Error::other(format!(
                    "could not update the standard LUKS kernel command line; /etc/mkinitcpio.conf was restored: {error}"
                )));
            }

            if let Err(build_error) = crate::kernel::rebuild_all(sys) {
                return Err(recover_hook_migration(
                    sys,
                    &contents,
                    luks_command_line.as_ref(),
                    build_error,
                ));
            }

            println!("   ✅ Systemd initramfs ready.");
            Ok(())
        }
    }
}

fn recover_hook_migration(
    sys: &impl CmdExecutor,
    original: &str,
    luks: Option<&LuksCommandLineMigration>,
    failure: crate::kernel::RebuildError,
) -> std::io::Error {
    use crate::kernel::RecoveryState;
    use std::io::Error;

    if failure.recovery == RecoveryState::RecoveryFailed {
        let mut backups = MKINITCPIO_MIGRATION_BACKUP_PATH.to_owned();
        if luks.is_some() {
            backups.push_str(&format!(" and {LUKS_CMDLINE_MIGRATION_BACKUP_PATH}"));
        }
        return Error::other(format!(
            "{failure} Automatic recovery stopped. Original configuration saved at {backups}."
        ));
    }

    let mut errors = Vec::new();
    for (path, contents) in [
        (MKINITCPIO_CONFIG_PATH, Some(original)),
        (
            KERNEL_CMDLINE_PATH,
            luks.map(|migration| migration.original.as_str()),
        ),
    ] {
        if let Some(contents) = contents
            && let Err(error) = sys.install_string_to_root_file(Path::new(path), contents, "644")
        {
            errors.push(format!("Could not restore {path}: {error}"));
        }
    }
    if !errors.is_empty() {
        return Error::other(format!(
            "{failure}. {} Do not reboot until repaired.",
            errors.join(" ")
        ));
    }
    if failure.recovery == RecoveryState::RebuildRequired
        && let Err(retry) = crate::kernel::rebuild_all(sys)
    {
        return Error::other(format!(
            "The migration failed ({failure}). Original configuration restored, but rebuilding the original initramfs failed: {retry}. Do not reboot until repaired."
        ));
    }
    Error::other(format!(
        "The migration failed ({failure}). Original configuration restored."
    ))
}

/// Only migrate when every generated image is known to read the main config.
/// A drop-in or a preset-level custom ALL_config can make a successful build
/// use different hooks than the file this migration would edit.
fn mkinitcpio_uses_unambiguous_main_config(sys: &impl CmdExecutor) -> Result<bool, std::io::Error> {
    let drop_in_directory = Path::new(MKINITCPIO_DROP_IN_DIRECTORY);
    if sys.path_exists(drop_in_directory)
        && (!sys.path_is_dir(drop_in_directory)
            || !sys.list_dir_file_names(drop_in_directory)?.is_empty())
    {
        return Ok(false);
    }

    let preset_directory = Path::new(MKINITCPIO_PRESET_DIRECTORY);
    if !sys.path_exists(preset_directory) {
        return Ok(true);
    }
    if !sys.path_is_dir(preset_directory) {
        return Ok(false);
    }

    for preset_name in sys.list_dir_file_names(preset_directory)? {
        if !preset_name.ends_with(".preset") {
            continue;
        }
        let preset = sys.read_file_to_string(&preset_directory.join(preset_name))?;
        if preset_has_custom_config(&preset) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn preset_has_custom_config(preset: &str) -> bool {
    preset.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with('#') {
            return false;
        }
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let value = value.trim();
        key.ends_with("_config")
            && !matches!(
                value,
                "/etc/mkinitcpio.conf" | "\"/etc/mkinitcpio.conf\"" | "'/etc/mkinitcpio.conf'"
            )
    })
}

fn acknowledge_manual_initramfs_review() -> Result<(), std::io::Error> {
    println!(
        "\n{}",
        "⚠️  INITRAMFS CHANGE NEEDS YOUR EYES".yellow().bold()
    );
    println!(
        "{}",
        "This machine has a non-standard or encrypted early-boot setup. The systemd initramfs switch is the right direction, but it is not something I am willing to guess at from an updater.".yellow()
    );
    println!(
        "{}",
        "On a plain install, the change is base and udev (plus resume, if present) to systemd, then keymap and consolefont to sd-vconsole. Yours may need more than that.".yellow()
    );
    println!(
        "{}",
        "A bad guess here can build cleanly and still leave you with a machine that will not boot. Nothing has been changed; Genoa is leaving your hooks alone for now.".yellow()
    );
    println!(
        "{}",
        "Please review the mkinitcpio change for this machine's storage or encryption layout before making that switch.".yellow()
    );

    loop {
        let answer =
            inquire::Text::new("Type yes once you have read this and want to continue the update")
                .prompt()
                .map_err(|error| {
                    std::io::Error::other(format!("initramfs acknowledgement cancelled: {error}"))
                })?;
        if answer.trim() == "yes" {
            return Ok(());
        }
        println!("{}", "Please type exactly yes to continue.".yellow());
    }
}

fn inspect_systemd_hook_migration(contents: &str) -> SystemdHookMigration {
    let Some((start, end, replacement, migrates_luks_command_line)) =
        systemd_hook_replacement(contents)
    else {
        return SystemdHookMigration::NeedsManualReview;
    };
    if contents[start..end] == replacement {
        SystemdHookMigration::AlreadyConfigured
    } else {
        let mut updated = String::with_capacity(contents.len() + replacement.len());
        updated.push_str(&contents[..start]);
        updated.push_str(&replacement);
        updated.push_str(&contents[end..]);
        SystemdHookMigration::Upgrade {
            config: updated,
            migrates_luks_command_line,
        }
    }
}

/// Returns the byte range of the sole active HOOKS line and its safe replacement.
/// Shell expressions, multiple assignments, non-ASCII line endings, and unfamiliar
/// layouts deliberately return None rather than trying to interpret shell syntax.
fn systemd_hook_replacement(contents: &str) -> Option<(usize, usize, String, bool)> {
    if contents.contains('\r') {
        return None;
    }

    let mut found = None;
    let mut line_start = 0;
    for line in contents.split_inclusive('\n') {
        let line_without_newline = line.strip_suffix('\n').unwrap_or(line);
        let trimmed = line_without_newline.trim_start();
        let line_end = line_start + line_without_newline.len();

        if !trimmed.starts_with('#') && trimmed.starts_with("HOOKS") {
            let parsed = parse_simple_hooks_line(line_without_newline, line_start, line_end)?;
            if found.replace(parsed).is_some() {
                return None;
            }
        }
        line_start += line.len();
    }

    let (start, end, indentation, suffix, hooks) = found?;
    if hooks == SYSTEMD_HOOKS || hooks == SYSTEMD_LUKS_HOOKS {
        return Some((start, end, contents[start..end].to_string(), false));
    }

    let legacy_without_resume = hooks
        .iter()
        .filter(|hook| hook.as_str() != "resume")
        .map(String::as_str)
        .collect::<Vec<_>>();
    let has_at_most_one_resume = hooks
        .iter()
        .filter(|hook| hook.as_str() == "resume")
        .count()
        <= 1;
    if !has_at_most_one_resume {
        return None;
    }

    let (replacement_hooks, migrates_luks_command_line) = if legacy_without_resume == LEGACY_HOOKS {
        (SYSTEMD_HOOKS, false)
    } else if legacy_without_resume == LEGACY_LUKS_HOOKS {
        (SYSTEMD_LUKS_HOOKS, true)
    } else {
        return None;
    };

    Some((
        start,
        end,
        format!(
            "{indentation}HOOKS=({}){suffix}",
            replacement_hooks.join(" ")
        ),
        migrates_luks_command_line,
    ))
}

/// Returns a migration only for Archinstall's uncomplicated encrypted-root
/// command line: one UUID- or PARTUUID-form `cryptdevice` value and a root
/// device using the same mapper. `sd-encrypt` uses systemd's `rd.luks.name`
/// syntax instead, so PARTUUID layouts are resolved to the LUKS UUID first.
/// Keyfiles, LVM, extra initramfs volumes, and other arrangements deliberately
/// remain manual because their safe conversion needs more context.
fn standard_luks_command_line_migration(
    sys: &impl CmdExecutor,
) -> Result<Option<LuksCommandLineMigration>, std::io::Error> {
    let command_line_path = Path::new(KERNEL_CMDLINE_PATH);
    if !sys.path_exists(command_line_path) || has_active_crypttab_entries(sys)? {
        return Ok(None);
    }

    let original = sys.read_file_to_string(command_line_path)?;
    let Some(parts) = parse_standard_luks_command_line(&original) else {
        return Ok(None);
    };
    let luks_uuid = match &parts.device {
        LegacyLuksDevice::Uuid(uuid) => (*uuid).to_string(),
        LegacyLuksDevice::PartUuid(part_uuid) => {
            let device = format!("/dev/disk/by-partuuid/{part_uuid}");
            // Resolving a PARTUUID requires reading the block device. On a
            // normal Archinstall system that is intentionally not readable by
            // the desktop user, even though `/etc/kernel/cmdline` is.
            let Ok(uuid) = sys.command_output(
                "sudo",
                &["/usr/bin/blkid", "-s", "UUID", "-o", "value", &device],
            ) else {
                return Ok(None);
            };
            let uuid = uuid.trim();
            if !is_canonical_uuid(uuid) {
                return Ok(None);
            }
            uuid.to_string()
        }
    };
    let updated = rewrite_standard_luks_command_line(&original, &parts, &luks_uuid);
    Ok(Some(LuksCommandLineMigration { original, updated }))
}

fn has_active_crypttab_entries(sys: &impl CmdExecutor) -> Result<bool, std::io::Error> {
    let crypttab_path = Path::new(CRYPTTAB_PATH);
    if !sys.path_exists(crypttab_path) {
        return Ok(false);
    }

    // Archinstall correctly creates /etc/crypttab as root-only (0600). We
    // still need to inspect it before deciding that a LUKS migration is safe,
    // so use the fixed root-owned path instead of weakening its permissions.
    let contents = sys
        .command_output("sudo", &["/usr/bin/cat", CRYPTTAB_PATH])
        .map_err(|error| {
            std::io::Error::other(format!(
                "could not inspect the root-only {CRYPTTAB_PATH} before the LUKS migration: {error}"
            ))
        })?;
    Ok(contents.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#')
    }))
}

fn parse_standard_luks_command_line(contents: &str) -> Option<LegacyLuksRoot<'_>> {
    let args = crate::kernel_cmdline::config_arguments(contents)?;
    if args.iter().any(|arg| {
        // Leave custom unlock arguments (including detached headers) alone.
        matches!(
            arg.key,
            "cryptkey" | "cryptheader" | "cryptargs" | "crypto" | "--" | "luks" | "rd.luks"
        ) || arg.key.starts_with("luks.")
            || arg.key.starts_with("rd.luks.")
    }) {
        return None;
    }
    let mut encrypted = args.iter().filter(|arg| arg.key == "cryptdevice");
    let mut roots = args.iter().filter(|arg| arg.key == "root");
    let cryptdevice = encrypted.next()?;
    let root = roots.next()?;
    if encrypted.next().is_some() || roots.next().is_some() {
        return None;
    }
    let (device, mapper) = parse_standard_cryptdevice(cryptdevice.value?)?;
    if root.value?.strip_prefix("/dev/mapper/")? != mapper {
        return None;
    }
    Some(LegacyLuksRoot {
        cryptdevice: cryptdevice.range.clone(),
        device,
        mapper,
    })
}

fn rewrite_standard_luks_command_line(
    contents: &str,
    migration: &LegacyLuksRoot<'_>,
    luks_uuid: &str,
) -> String {
    let mut updated = contents.to_owned();
    updated.replace_range(
        migration.cryptdevice.clone(),
        &format!("rd.luks.name={luks_uuid}={}", migration.mapper),
    );
    updated
}

fn parse_standard_cryptdevice(value: &str) -> Option<(LegacyLuksDevice<'_>, &str)> {
    let (uuid, mapper) = value.split_once(':')?;
    let device = if let Some(uuid) = uuid.strip_prefix("UUID=") {
        LegacyLuksDevice::Uuid(uuid)
    } else {
        LegacyLuksDevice::PartUuid(uuid.strip_prefix("PARTUUID=")?)
    };
    let identifier = match device {
        LegacyLuksDevice::Uuid(identifier) | LegacyLuksDevice::PartUuid(identifier) => identifier,
    };
    if !is_canonical_uuid(identifier)
        || mapper.is_empty()
        || !mapper
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some((device, mapper))
}

fn is_canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23) && byte == b'-'
                || !matches!(index, 8 | 13 | 18 | 23) && byte.is_ascii_hexdigit()
        })
}

fn parse_simple_hooks_line(
    line: &str,
    start: usize,
    end: usize,
) -> Option<(usize, usize, String, String, Vec<String>)> {
    let trimmed = line.trim_start();
    let indentation = line[..line.len() - trimmed.len()].to_string();
    let assignment = trimmed.strip_prefix("HOOKS")?.strip_prefix('=')?;
    let body = assignment.strip_prefix('(')?;
    let close = body.find(')')?;
    let hooks = &body[..close];
    let suffix = &body[close + 1..];

    if !suffix.trim().is_empty() && !suffix.trim_start().starts_with('#') {
        return None;
    }
    if hooks.is_empty()
        || hooks.split_whitespace().any(|hook| {
            !hook
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
    {
        return None;
    }

    Some((
        start,
        end,
        indentation,
        suffix.to_string(),
        hooks.split_whitespace().map(str::to_string).collect(),
    ))
}

/// Configures dnscrypt-proxy to use Cloudflare's DNS servers for enhanced privacy and security.
///
/// This is intentionally callable outside fresh-install setup so existing systems receive
/// configuration repairs during both ordinary updates and config refreshes.
pub fn configure_dns(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    // --- DNS Crypt Proxy CONFIGURATION ---
    println!("   🔧 Configuring dnscrypt-proxy (DNS Proxy)...");

    // 1. Ensure package is installed (failsafe)
    install_pacman_packages(sys, &["dnscrypt-proxy"])?;
    // 2. Configure TOML to use Cloudflare.
    //
    // `server_names` and `listen_addresses` are top-level settings. Editing lines
    // by prefix can accidentally place either setting in `[static]`, making the
    // dnscrypt configuration invalid. toml_edit preserves the rest of Arch's
    // configuration while addressing these keys in their proper scopes.
    let dns_conf = Path::new("/etc/dnscrypt-proxy/dnscrypt-proxy.toml");
    let content = sys.read_file_to_string(dns_conf)?;
    let new_content = update_dnscrypt_config(&content)?;
    sys.install_string_to_root_file(dns_conf, &new_content, "644")?;
    // 3. Enable the service
    sys.run_cmd("sudo", &["systemctl", "enable", "--now", "dnscrypt-proxy"])?;

    // 4. Clean up old Cloudflared artifacts if they exist. These are expected to be absent on
    // current installs, so keep the probe quiet instead of presenting it as an error.
    println!("   🧹 Checking for retired Cloudflared DNS service...");
    let _ = sys.run_cmd_silently_ignore_err(
        "sudo",
        &["systemctl", "disable", "--now", "cloudflared-dns"],
    );
    let _ = sys.run_cmd_ignore_err(
        "sudo",
        &["rm", "-f", "/etc/systemd/system/cloudflared-dns.service"],
    );
    sys.run_cmd("sudo", &["systemctl", "daemon-reload"])?;
    Ok(())
}

fn update_dnscrypt_config(content: &str) -> Result<String, std::io::Error> {
    let mut document = content
        .parse::<DocumentMut>()
        .map_err(|error| std::io::Error::other(format!("Invalid dnscrypt-proxy TOML: {error}")))?;

    // Repair configurations produced by the previous installer implementation.
    // These settings are not valid inside the `[static]` table.
    if let Some(static_table) = document.get_mut("static").and_then(Item::as_table_mut) {
        static_table.remove("server_names");
        static_table.remove("listen_addresses");
    }

    let server_names = "['cloudflare']"
        .parse::<Item>()
        .map_err(|error| std::io::Error::other(format!("Invalid server_names value: {error}")))?;
    let listen_addresses = "['127.0.0.1:53', '[::1]:53']"
        .parse::<Item>()
        .map_err(|error| {
            std::io::Error::other(format!("Invalid listen_addresses value: {error}"))
        })?;

    let root = document.as_table_mut();
    root.insert("server_names", server_names);
    root.insert("listen_addresses", listen_addresses);
    let updated = document.to_string();

    // toml_edit normalizes insignificant leading whitespace when parsing. Avoid
    // rewriting an already-correct system configuration just for that.
    if updated.trim() == content.trim() {
        Ok(content.to_string())
    } else {
        Ok(updated)
    }
}

///Configures the user's shell to Zsh and sets up Tmux Plugin Manager for enhanced terminal
///experience.
fn configure_shell(sys: &impl CmdExecutor, home: &Path) -> Result<(), std::io::Error> {
    println!("    🔧 Setting Shell to Zsh...");
    let user = sys
        .get_env_var("USER")
        .unwrap_or_else(|| "root".to_string());
    if let Err(e) = sys.run_cmd("sudo", &["chsh", "-s", "/usr/bin/zsh", &user]) {
        eprintln!("   ⚠️  Failed to change shell: {}", e)
    };

    println!("    ✨ Setting up Tmux Plugin Manager...");
    let tpm_dir = home.join(".tmux/plugins/tpm");
    if !sys.path_exists(&tpm_dir) {
        if let Some(tpm_str) = tpm_dir.to_str() {
            if let Err(e) = sys.run_cmd(
                "git",
                &["clone", "https://github.com/tmux-plugins/tpm", tpm_str],
            ) {
                eprintln!("   ⚠️  Failed to clone TPM: {}", e)
            }
        } else {
            eprintln!("   ⚠️  Invalid path for TPM directory.");
        };
    }
    Ok(())
}

///Configures systemd-logind to ensure that user processes are killed on logout, preventing
///lingering sessions and resource leaks.
fn configure_logind(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    println!("    🔧 Configuring Logind...");
    let logind_conf = Path::new("/etc/systemd/logind.conf");
    let content = match sys.read_file_to_string(logind_conf) {
        Ok(content) => content,
        Err(e) => {
            eprintln!("   ⚠️  Failed to read logind.conf: {}", e);
            return Err(e);
        }
    };
    let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
    let mut found = false;
    for line in &mut lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("KillUserProcesses=") || trimmed.starts_with("#KillUserProcesses=") {
            if trimmed == "KillUserProcesses=yes" {
                found = true;
                break;
            }
            found = true;
            *line = "KillUserProcesses=yes".to_string();
            break;
        }
    }
    if !found {
        // If the setting is not found, we add it under the [Login] section
        let login_section = lines.iter().position(|l| l.trim() == "[Login]");
        if let Some(idx) = login_section {
            lines.insert(idx + 1, "KillUserProcesses=yes".to_string());
        } else {
            // If [Login] section doesn't exist, append it at the end
            lines.push("[Login]".to_string());
            lines.push("KillUserProcesses=yes".to_string());
        }
    }
    let new_content = lines.join("\n") + "\n";
    sys.install_string_to_root_file(logind_conf, new_content.as_str(), "644")?;
    Ok(())
}

/// First, we check if TLP is currently a depreciated symlink on the users system. If so, we delete the symlink.
/// Next, on all computers we copy tlp.conf from ~/genoa/tlp.conf to /etc/tlp.conf and start/restart the tlp service.
/// This is needed to enable battery optimizations on laptops.
pub fn configure_tlp(sys: &impl CmdExecutor, repo_root: &Path) -> Result<(), std::io::Error> {
    println!("    🔧 Configuring TLP (Power Management)...");
    let tlp_conf_src = repo_root.join("tlp.conf");
    let tlp_conf_dest = Path::new("/etc/tlp.conf");
    if sys.path_exists(Path::new(tlp_conf_dest)) && sys.is_symlink(Path::new(tlp_conf_dest)) {
        println!("   ⚠️  Detected deprecated TLP symlink. Removing...");
        sys.run_cmd("sudo", &["rm", "-f", "/etc/tlp.conf"])?;
    }
    let modified = sys.install_string_to_root_file(
        tlp_conf_dest,
        &sys.read_file_to_string(&tlp_conf_src)?,
        "644",
    )?;
    if modified {
        let _ = sys.run_cmd_ignore_err("sudo", &["systemctl", "enable", "tlp.service"]);
        let _ = sys.run_cmd_ignore_err("systemctl", &["is-active", "--quiet", "tlp.service"]);
        sys.run_cmd("sudo", &["systemctl", "restart", "tlp.service"])?;
    }
    Ok(())
}

/// Renames session files to enforce a specific order in Greetd/Tuigreet.
/// Strategy: Make a proxy directory in /etc/greetd/genoa-sessions and copy/patch the .desktop files
/// there with new Exec lines pointing to /usr/local/bin/genoa-proxy (or sway-hybrid for the sway
/// session if NVIDIA is detected). This way we don't mess with the system files directly and can
/// maintain order and custom display names without risking package manager conflicts.
pub fn enforce_session_order(
    sys: &impl CmdExecutor,
    is_nvidia: bool,
    repo_root: &Path,
) -> Result<(), std::io::Error> {
    println!("   🔧 Enforcing Session Order (Renaming .desktop files)...");

    let sessions_dir = "/usr/share/wayland-sessions";
    let proxy_dir = "/etc/greetd/genoa-sessions";
    let script_path = repo_root.join("scripts/session-launch.sh");
    let script_src = match script_path.to_str() {
        Some(s) => s,
        None => {
            eprintln!("   ⚠️  Invalid path for session launch script.");
            return Err(std::io::Error::other("Invalid script path"));
        }
    };
    let script_dest = "/usr/local/bin/genoa-proxy";
    let mut found_session = false;

    //install /Genoa/scripts/session-launch.sh to /usr/local/bin/genoa-proxy in a single atomic step
    sys.run_cmd(
        "sudo",
        &[
            "install",
            "-m",
            "755",
            "-o",
            "root",
            "-g",
            "root",
            script_src,
            script_dest,
        ],
    )?;

    sys.create_root_dir_all(Path::new(&proxy_dir))?;
    let session_files = sys.list_dir_file_names(Path::new(sessions_dir))?;

    // Tuple: (Expected Name Fragment, Safe Custom Name, Display Name)
    let updates = vec![
        ("niri.desktop", "10-niri.desktop", "1. Niri"),
        ("sway.desktop", "20-sway.desktop", "2. Sway (Battery)"),
        ("gnome.desktop", "40-gnome.desktop", "3. Gnome"),
    ];

    for (expected_name, custom_name, display_name) in updates {
        let source_name = match session_files
            .iter()
            .find(|name| name.contains(expected_name))
        {
            Some(name) => name,
            None => {
                println!(
                    "   ⚠️  Warning: Expected session containing '{}' not found. Skipping.",
                    expected_name
                );
                continue;
            }
        };
        found_session = true;
        let std_path_string = format!("{}/{}", sessions_dir, source_name);
        let custom_path_string = format!("{}/{}", proxy_dir, custom_name);
        let std_path = Path::new(&std_path_string);
        let custom_path = Path::new(&custom_path_string);
        let content = match sys.read_file_to_string(std_path) {
            Err(e) => {
                println!(
                    "   ⚠️  Warning: Failed to read {}: {}. Skipping.",
                    source_name, e
                );
                continue;
            }
            Ok(content) => content,
        };
        let exec_line = if expected_name.contains("sway") && is_nvidia {
            "Exec=/usr/local/bin/sway-hybrid".to_string()
        } else {
            format!(
                "Exec=/usr/local/bin/genoa-proxy /usr/share/wayland-sessions/{}",
                source_name
            )
        };
        let new_content = content
            .lines()
            .map(|line| {
                if line.starts_with("Exec=") {
                    exec_line.to_string()
                } else if line.starts_with("Name=") {
                    format!("Name={}", display_name)
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<String>>()
            .join("\n");
        let _ = sys.install_string_to_root_file(custom_path, &new_content, "644")?;
    }
    if found_session {
        configure_greetd(sys)?;
    } else {
        println!("   ⚠️  No supported session files were found. Skipping Greetd configuration.");
    }
    Ok(())
}

/// Configures Greetd with a custom tuigreet session and disables other DMs.
fn configure_greetd(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    println!("    🔧 Configuring Greetd...");
    let greetd_path = Path::new("/etc/greetd/config.toml");
    let greetd_config = r#"
[terminal]
vt = 1
[default_session]
command = "tuigreet --time --remember --sessions /etc/greetd/genoa-sessions"
user = "greeter"
"#;
    let existing_content = sys.read_file_to_string(greetd_path).unwrap_or_default();
    if existing_content.trim() != greetd_config.trim() {
        sys.install_string_to_root_file(greetd_path, greetd_config, "644")?;
    }
    // These display managers are mutually exclusive with Greetd and are commonly not installed.
    // Suppress their expected "unit not found" output while retaining the cleanup attempt.
    println!("   🧹 Checking for legacy display managers...");
    let _ = sys
        .run_cmd_silently_ignore_err("sudo", &["systemctl", "disable", "gdm", "sddm", "lightdm"]);
    sys.run_cmd(
        "sudo",
        &["systemctl", "enable", "--force", "greetd.service"],
    )?;
    Ok(())
}

//----------- Unit Tests ---------------------
//--------------------------------------------
//

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;

    #[test]
    fn test_configure_dns_execution_order() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            "\nserver_names = ['quad9-dnscrypt-ip4-filter-pri']\nlisten_addresses = ['127.0.0.1:5353']\n".to_string(),
        );
        let result = configure_dns(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            6,
            "Expected exactly 6 commands to be run for DNS configuration"
        );
        assert_eq!(
            log[0],
            (
                "sudo".to_string(),
                vec![
                    "pacman".to_string(),
                    "-S".to_string(),
                    "--needed".to_string(),
                    "--noconfirm".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string()
                ])
        );
        assert_eq!(
            log[2],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--now".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert_eq!(
            log[3],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "--now".to_string(),
                    "cloudflared-dns".to_string()
                ]
            )
        );
        assert_eq!(
            log[4],
            (
                "sudo".to_string(),
                vec![
                    "rm".to_string(),
                    "-f".to_string(),
                    "/etc/systemd/system/cloudflared-dns.service".to_string()
                ]
            )
        );
        assert_eq!(
            log[5],
            (
                "sudo".to_string(),
                vec!["systemctl".to_string(), "daemon-reload".to_string()]
            )
        );
    }
    #[test]
    fn test_configure_dns_no_update_needed() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            "\nserver_names = ['cloudflare']\nlisten_addresses = ['127.0.0.1:53', '[::1]:53']"
                .to_string()
                + "\n",
        );
        let result = configure_dns(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            5,
            "Expected exactly 5 commands to be run for DNS configuration"
        );
        assert_eq!(
            log[0],
            (
                "sudo".to_string(),
                vec![
                    "pacman".to_string(),
                    "-S".to_string(),
                    "--needed".to_string(),
                    "--noconfirm".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert_eq!(
            log[1],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--now".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert_eq!(
            log[2],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "--now".to_string(),
                    "cloudflared-dns".to_string()
                ]
            )
        );
        assert_eq!(
            log[3],
            (
                "sudo".to_string(),
                vec![
                    "rm".to_string(),
                    "-f".to_string(),
                    "/etc/systemd/system/cloudflared-dns.service".to_string()
                ]
            )
        );
        assert_eq!(
            log[4],
            (
                "sudo".to_string(),
                vec!["systemctl".to_string(), "daemon-reload".to_string()]
            )
        );
        let binding = env.mock_files.borrow();
        let updated_file = binding
            .get("/etc/dnscrypt-proxy/dnscrypt-proxy.toml")
            .unwrap();
        assert_eq!(
            updated_file,
            "\nserver_names = ['cloudflare']\nlisten_addresses = ['127.0.0.1:53', '[::1]:53']\n"
        );
    }

    #[test]
    fn test_dns_config_repairs_invalid_static_entries() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            r#"# server_names = ['scaleway-fr', 'google']
listen_addresses = ['127.0.0.1:53', '[::1]:53']

[static]
server_names = ['cloudflare']
"#
            .to_string(),
        );

        configure_dns(&env).expect("DNS configuration should repair old installer output");
        let updated = env
            .mock_files
            .borrow()
            .get("/etc/dnscrypt-proxy/dnscrypt-proxy.toml")
            .unwrap()
            .clone();
        let document = updated
            .parse::<DocumentMut>()
            .expect("repaired configuration must be valid TOML");

        assert_eq!(
            document["server_names"]
                .as_value()
                .unwrap()
                .to_string()
                .trim(),
            "['cloudflare']"
        );
        assert!(!updated.contains("[static]\nserver_names"));
        assert!(
            updated.find("\nserver_names = ['cloudflare']").unwrap()
                < updated.find("[static]").unwrap()
        );
    }

    #[test]
    fn test_mkinit() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            "\ntest config content\no\"".to_string(),
        );
        let result = sanitize_mkinitcpio(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            1,
            "Expected exactly one command to be run for mkinitcpio sanitization"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string()
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/mkinitcpio.conf").unwrap();
        assert_eq!(updated, "\ntest config content\n");
    }
    #[test]
    fn test_mkinit_clean_config() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            "\ntest config content\n".to_string(),
        );
        let result = sanitize_mkinitcpio(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert!(
            log.is_empty(),
            "Expected no commands to be run for clean config"
        );
    }

    const STANDARD_LEGACY_HOOKS: &str = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block filesystems fsck)\n";
    const STANDARD_SYSTEMD_HOOKS: &str = "HOOKS=(systemd autodetect microcode modconf kms keyboard sd-vconsole block filesystems fsck)\n";

    #[test]
    fn systemd_initramfs_migration_rewrites_only_the_standard_legacy_hooks() {
        let input = format!("# Keep this comment\n{STANDARD_LEGACY_HOOKS}MODULES=(amdgpu)\n");
        let SystemdHookMigration::Upgrade {
            config: updated,
            migrates_luks_command_line,
        } = inspect_systemd_hook_migration(&input)
        else {
            panic!("the standard legacy hook layout should be eligible for migration");
        };
        assert!(!migrates_luks_command_line);
        assert_eq!(
            updated,
            format!("# Keep this comment\n{STANDARD_SYSTEMD_HOOKS}MODULES=(amdgpu)\n")
        );
    }

    #[test]
    fn systemd_initramfs_migration_removes_legacy_resume_hook() {
        let input = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block resume filesystems fsck)\n";
        let SystemdHookMigration::Upgrade {
            config: updated,
            migrates_luks_command_line,
        } = inspect_systemd_hook_migration(input)
        else {
            panic!("the standard legacy layout with resume should be eligible for migration");
        };
        assert!(!migrates_luks_command_line);
        assert_eq!(updated, STANDARD_SYSTEMD_HOOKS);
    }

    #[test]
    fn systemd_initramfs_migration_handles_the_standard_luks_layout() {
        let input = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block encrypt filesystems fsck)\n";
        let SystemdHookMigration::Upgrade {
            config,
            migrates_luks_command_line,
        } = inspect_systemd_hook_migration(input)
        else {
            panic!("the standard Archinstall LUKS layout should be eligible for migration");
        };

        assert!(migrates_luks_command_line);
        assert_eq!(
            config,
            "HOOKS=(systemd autodetect microcode modconf kms keyboard sd-vconsole block sd-encrypt filesystems fsck)\n"
        );
    }

    #[test]
    fn standard_luks_command_line_uses_systemd_syntax() {
        let input = "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot root=/dev/mapper/cryptroot rw rootflags=subvol=@\n";
        let migration = parse_standard_luks_command_line(input).unwrap();
        assert_eq!(
            rewrite_standard_luks_command_line(
                input,
                &migration,
                "01234567-89ab-cdef-0123-456789abcdef",
            ),
            "rd.luks.name=01234567-89ab-cdef-0123-456789abcdef=cryptroot root=/dev/mapper/cryptroot rw rootflags=subvol=@\n"
        );
    }

    #[test]
    fn luks_rewrite_preserves_comments_and_only_changes_the_active_device() {
        let uuid = "01234567-89ab-cdef-0123-456789abcdef";
        let input = format!(
            "# Internal encrypted drive\n# cryptdevice=old root=unused\n  cryptdevice=UUID={uuid}:vault\t rw\nroot=/dev/mapper/vault foo=\"a root=other\"\n# trailing"
        );
        let migration = parse_standard_luks_command_line(&input).unwrap();
        let updated = rewrite_standard_luks_command_line(&input, &migration, uuid);
        assert_eq!(
            updated,
            input.replace(
                &format!("cryptdevice=UUID={uuid}:vault"),
                &format!("rd.luks.name={uuid}=vault")
            )
        );
        assert!(parse_standard_luks_command_line(&updated).is_none());
        for extra in [
            "root=/other",
            r#""root"="/dev/mapper/other""#,
            r#"root="/dev/mapper/vault""#,
            r#""cryptkey"="/crypto_keyfile.bin""#,
            r#""cryptkey=/crypto_keyfile.bin""#,
            "cryptheader=/dev/sdb1:0:16777216",
            "cryptargs=--allow-discards",
            "crypto=sha256:aes:256:0:0",
            "cryptdevice=other",
            "  # uncertain",
            "luks",
            "rd.luks",
            "rd.luks=0",
            "luks=0",
            r#""luks.name=other""#,
            "luks.uuid=other",
            "luks.key=/key",
            "luks.options=discard",
            "luks.crypttab=no",
            "luks.data=/dev/other",
            "rd.luks.name=other",
            "rd.luks.options=discard",
            "--",
            "broken=\"value",
        ] {
            assert!(
                parse_standard_luks_command_line(&format!("{input}\n{extra}")).is_none(),
                "{extra}"
            );
        }
    }

    #[test]
    fn luks_migration_leaves_inline_cryptdevice_options_alone() {
        for suffix in [":allow-discards", ":discard,no-read-workqueue", ":"] {
            let input = format!(
                "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:vault{suffix} root=/dev/mapper/vault"
            );
            assert!(
                parse_standard_luks_command_line(&input).is_none(),
                "{suffix}"
            );
        }
    }

    #[test]
    fn quoted_luks_migration_replaces_the_whole_device_argument_only() {
        let uuid = "01234567-89ab-cdef-0123-456789abcdef";
        for device in [
            format!("\"cryptdevice=UUID={uuid}:vault\""),
            format!("cryptdevice=\"UUID={uuid}:vault\""),
        ] {
            let input = format!("# café\n{device} root=\"/dev/mapper/vault\" rw luksfoo=yes\n");
            let migration = parse_standard_luks_command_line(&input).unwrap();
            assert_eq!(
                rewrite_standard_luks_command_line(&input, &migration, uuid),
                input.replace(&device, &format!("rd.luks.name={uuid}=vault"))
            );
        }
    }

    #[test]
    fn ambiguous_quiet_settings_are_neither_written_nor_rebuilt() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            KERNEL_CMDLINE_PATH.into(),
            "loglevel=2\nloglevel=7\n".into(),
        );
        configure_quiet_boot(&env).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn standard_luks_command_line_rejects_keyfiles_and_mismatched_roots() {
        assert!(parse_standard_luks_command_line(
            "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot cryptkey=rootfs:/key root=/dev/mapper/cryptroot\n"
        )
        .is_none());
        assert!(parse_standard_luks_command_line(
            "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot root=/dev/mapper/vg-root\n"
        )
        .is_none());
    }

    #[test]
    fn systemd_initramfs_migration_leaves_the_target_layout_alone() {
        assert_eq!(
            inspect_systemd_hook_migration(STANDARD_SYSTEMD_HOOKS),
            SystemdHookMigration::AlreadyConfigured
        );
    }

    #[test]
    fn systemd_initramfs_migration_refuses_custom_layouts() {
        let custom = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block plymouth filesystems fsck)\n";
        assert_eq!(
            inspect_systemd_hook_migration(custom),
            SystemdHookMigration::NeedsManualReview
        );
    }

    #[test]
    fn systemd_initramfs_migration_refuses_drop_ins_and_custom_preset_configs() {
        let drop_in_env = MockEnv::default();
        drop_in_env
            .mock_dirs
            .borrow_mut()
            .insert(MKINITCPIO_DROP_IN_DIRECTORY.to_string());
        drop_in_env.mock_files.borrow_mut().insert(
            format!("{MKINITCPIO_DROP_IN_DIRECTORY}/custom.conf"),
            "HOOKS=(custom)\n".to_string(),
        );
        assert!(!mkinitcpio_uses_unambiguous_main_config(&drop_in_env).unwrap());

        let preset_env = MockEnv::default();
        preset_env
            .mock_dirs
            .borrow_mut()
            .insert(MKINITCPIO_PRESET_DIRECTORY.to_string());
        preset_env.mock_files.borrow_mut().insert(
            format!("{MKINITCPIO_PRESET_DIRECTORY}/custom.preset"),
            "ALL_config=\"/etc/custom-mkinitcpio.conf\"\n".to_string(),
        );
        assert!(!mkinitcpio_uses_unambiguous_main_config(&preset_env).unwrap());

        let default_preset_env = MockEnv::default();
        default_preset_env
            .mock_dirs
            .borrow_mut()
            .insert(MKINITCPIO_PRESET_DIRECTORY.to_string());
        default_preset_env.mock_files.borrow_mut().insert(
            format!("{MKINITCPIO_PRESET_DIRECTORY}/linux.preset"),
            "default_config=\"/etc/custom-mkinitcpio.conf\"\n".to_string(),
        );
        assert!(!mkinitcpio_uses_unambiguous_main_config(&default_preset_env).unwrap());
    }

    #[test]
    fn systemd_initramfs_migration_accepts_the_default_preset_config() {
        let env = MockEnv::default();
        env.mock_dirs
            .borrow_mut()
            .insert(MKINITCPIO_PRESET_DIRECTORY.to_string());
        env.mock_files.borrow_mut().insert(
            format!("{MKINITCPIO_PRESET_DIRECTORY}/linux.preset"),
            "ALL_config=\"/etc/mkinitcpio.conf\"\n".to_string(),
        );
        assert!(mkinitcpio_uses_unambiguous_main_config(&env).unwrap());
    }

    #[test]
    fn systemd_initramfs_migration_builds_after_saving_a_root_backup() {
        let mut env = MockEnv::default();
        env.available_commands.insert("mkinitcpio".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            STANDARD_LEGACY_HOOKS.to_string(),
        );
        for hook in ["systemd", "sd-vconsole"] {
            env.command_outputs.borrow_mut().insert(
                (
                    "mkinitcpio".to_string(),
                    vec!["-H".to_string(), hook.to_string()],
                ),
                "hook available".to_string(),
            );
        }

        migrate_mkinitcpio_to_systemd_initramfs(&env).unwrap();

        let files = env.mock_files.borrow();
        assert_eq!(
            files.get("/etc/mkinitcpio.conf"),
            Some(&STANDARD_SYSTEMD_HOOKS.to_string())
        );
        assert_eq!(
            files.get(MKINITCPIO_MIGRATION_BACKUP_PATH),
            Some(&STANDARD_LEGACY_HOOKS.to_string())
        );
        drop(files);

        let commands = env.cmd_log.borrow();
        let build_index = commands
            .iter()
            .position(|(program, args)| program == "sudo" && args == &["mkinitcpio", "-P"])
            .expect("the migrated configuration must be built");
        assert!(
            commands[..build_index].iter().any(|(program, args)| {
                program == "sudo"
                    && args
                        .last()
                        .is_some_and(|path| path == MKINITCPIO_MIGRATION_BACKUP_PATH)
            }),
            "the original configuration must be backed up before rebuilding"
        );
    }

    #[test]
    fn standard_luks_migration_backs_up_and_updates_the_kernel_command_line() {
        let mut env = MockEnv::default();
        env.available_commands.insert("mkinitcpio".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block encrypt filesystems fsck)\n"
                .to_string(),
        );
        env.mock_files.borrow_mut().insert(
            KERNEL_CMDLINE_PATH.to_string(),
            "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot root=/dev/mapper/cryptroot rw\n"
                .to_string(),
        );
        for hook in ["systemd", "sd-vconsole", "sd-encrypt"] {
            env.command_outputs.borrow_mut().insert(
                (
                    "mkinitcpio".to_string(),
                    vec!["-H".to_string(), hook.to_string()],
                ),
                "hook available".to_string(),
            );
        }

        migrate_mkinitcpio_to_systemd_initramfs(&env).unwrap();

        let files = env.mock_files.borrow();
        assert!(files[MKINITCPIO_CONFIG_PATH].contains("sd-encrypt"));
        assert_eq!(
            files.get(KERNEL_CMDLINE_PATH),
            Some(
                &"rd.luks.name=01234567-89ab-cdef-0123-456789abcdef=cryptroot root=/dev/mapper/cryptroot rw\n"
                    .to_string()
            )
        );
        assert!(files.contains_key(LUKS_CMDLINE_MIGRATION_BACKUP_PATH));
    }

    #[test]
    fn standard_luks_migration_resolves_an_archinstall_partuuid() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            KERNEL_CMDLINE_PATH.to_string(),
            "cryptdevice=PARTUUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot root=/dev/mapper/cryptroot rw\n"
                .to_string(),
        );
        env.command_outputs.borrow_mut().insert(
            (
                "sudo".to_string(),
                vec![
                    "/usr/bin/blkid".to_string(),
                    "-s".to_string(),
                    "UUID".to_string(),
                    "-o".to_string(),
                    "value".to_string(),
                    "/dev/disk/by-partuuid/01234567-89ab-cdef-0123-456789abcdef".to_string(),
                ],
            ),
            "fedcba98-7654-3210-fedc-ba9876543210\n".to_string(),
        );

        let migration = standard_luks_command_line_migration(&env)
            .unwrap()
            .expect("the resolved PARTUUID layout should be eligible");

        assert_eq!(
            migration.updated,
            "rd.luks.name=fedcba98-7654-3210-fedc-ba9876543210=cryptroot root=/dev/mapper/cryptroot rw\n"
        );
    }

    #[test]
    fn standard_luks_migration_refuses_an_active_root_only_crypttab() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            KERNEL_CMDLINE_PATH.to_string(),
            "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:cryptroot root=/dev/mapper/cryptroot rw\n"
                .to_string(),
        );
        // Presence is enough to model Archinstall's 0600 crypttab; the
        // contents can be supplied only through the privileged fixed-path
        // read used by the real installer.
        env.mock_files
            .borrow_mut()
            .insert(CRYPTTAB_PATH.to_string(), String::new());
        env.command_outputs.borrow_mut().insert(
            (
                "sudo".to_string(),
                vec!["/usr/bin/cat".to_string(), CRYPTTAB_PATH.to_string()],
            ),
            "cryptroot UUID=01234567-89ab-cdef-0123-456789abcdef none luks\n".to_string(),
        );

        assert!(
            standard_luks_command_line_migration(&env)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn systemd_initramfs_migration_restores_the_prior_config_and_retries_its_build() {
        let mut env = MockEnv::default();
        env.available_commands.insert("mkinitcpio".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            STANDARD_LEGACY_HOOKS.to_string(),
        );
        for hook in ["systemd", "sd-vconsole"] {
            env.command_outputs.borrow_mut().insert(
                (
                    "mkinitcpio".to_string(),
                    vec!["-H".to_string(), hook.to_string()],
                ),
                "hook available".to_string(),
            );
        }
        env.failing_commands.borrow_mut().insert((
            "sudo".to_string(),
            vec!["mkinitcpio".to_string(), "-P".to_string()],
        ));

        assert!(migrate_mkinitcpio_to_systemd_initramfs(&env).is_err());
        assert_eq!(
            env.mock_files.borrow().get("/etc/mkinitcpio.conf"),
            Some(&STANDARD_LEGACY_HOOKS.to_string())
        );
        let rebuild_attempts = env
            .cmd_log
            .borrow()
            .iter()
            .filter(|(program, args)| program == "sudo" && args == &["mkinitcpio", "-P"])
            .count();
        assert_eq!(
            rebuild_attempts, 2,
            "the original image must be rebuilt once"
        );
    }

    #[test]
    fn systemd_initramfs_migration_ignores_an_orphaned_mkinitcpio_config() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            STANDARD_LEGACY_HOOKS.to_string(),
        );

        migrate_mkinitcpio_to_systemd_initramfs(&env).unwrap();

        assert_eq!(
            env.mock_files.borrow().get("/etc/mkinitcpio.conf"),
            Some(&STANDARD_LEGACY_HOOKS.to_string())
        );
        assert!(
            !env.mock_files
                .borrow()
                .contains_key(MKINITCPIO_MIGRATION_BACKUP_PATH)
        );
        assert!(env.cmd_log.borrow().is_empty());
    }
    #[test]
    fn test_config_shell() {
        let mut env = MockEnv::default();
        env.env_vars
            .insert("USER".to_string(), "testuser".to_string());
        let result = configure_shell(&env, std::path::Path::new("/home/testuser"));
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            2,
            "Expected two commands to be run when TPM does not exist"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "chsh".to_string(),
                    "-s".to_string(),
                    "/usr/bin/zsh".to_string(),
                ])
        );
        assert_eq!(
            log[1],
            (
                "git".to_string(),
                vec![
                    "clone".to_string(),
                    "https://github.com/tmux-plugins/tpm".to_string(),
                    "/home/testuser/.tmux/plugins/tpm".to_string()
                ]
            )
        );
    }
    #[test]
    fn test_config_shell_tpm_exists() {
        let mut env = MockEnv::default();
        env.env_vars
            .insert("USER".to_string(), "testuser".to_string());
        env.mock_files.borrow_mut().insert(
            "/home/testuser/.tmux/plugins/tpm".to_string(),
            "".to_string(),
        );
        let result = configure_shell(&env, std::path::Path::new("/home/testuser"));
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            1,
            "Expected one commands to be run when TPM already exists"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "chsh".to_string(),
                    "-s".to_string(),
                    "/usr/bin/zsh".to_string(),
                ])
        );
    }
    #[test]
    fn test_config_logind_happy_path() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/logind.conf".to_string(),
            "\n[Login]\nKillUserProcesses=yes\n".to_string(),
        );
        let result = configure_logind(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            0,
            "Expected No commands to execute and no modifications to be performed"
        );
    }
    #[test]
    fn test_config_logind_replacement_path() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/logind.conf".to_string(),
            "\n[Login]\n#KillUserProcesses=no\n".to_string(),
        );
        let result = configure_logind(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            1,
            "Expected exactly one command to be run for logind configuration"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/systemd/logind.conf").unwrap();
        assert!(updated.contains("KillUserProcesses=yes"));
    }
    #[test]
    fn test_config_logind_insertion_path() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/logind.conf".to_string(),
            "\n[Login]\n# Some other config\n".to_string(),
        );
        let result = configure_logind(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            1,
            "Expected exactly one command to be run for logind configuration"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                ])
        );
    }
    #[test]
    fn test_config_logind_no_login_section() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/logind.conf".to_string(),
            "\n[SomeOtherSection]\nConfig=Value\n".to_string(),
        );
        let result = configure_logind(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            1,
            "Expected exactly one command to be run for logind configuration"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                ])
        );
    }
    #[test]
    fn test_config_greetd_happy_path() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "[terminal]\nvt = 1\n[default_session]\ncommand = \"tuigreet --time --remember --sessions /etc/greetd/genoa-sessions\"\nuser = \"greeter\"".to_string());
        let result = configure_greetd(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            2,
            "Expected 2 commands to execute and no modifications to be performed"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "gdm".to_string(),
                    "sddm".to_string(),
                    "lightdm".to_string()
                ])
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--force".to_string(),
                    "greetd.service".to_string()
                ])
        );
    }
    #[test]
    fn test_config_greetd_update_path() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "other data".to_string(),
        );
        let result = configure_greetd(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            3,
            "Expected 3 commands to execute and modifications to be performed"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string()
                ])
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "gdm".to_string(),
                    "sddm".to_string(),
                    "lightdm".to_string()
                ])
        );
        assert!(
            log[2].0 == "sudo"
                && log[2].1.starts_with(&[
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--force".to_string(),
                    "greetd.service".to_string()
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/greetd/config.toml").unwrap();
        assert!(updated.contains("/etc/greetd/genoa-sessions"));
    }
    #[test]
    fn test_config_system_env_setup() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            "\nserver_names = ['cloudflare']\nlisten_addresses = ['127.0.0.1:53', '[::1]:53']"
                .to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/logind.conf".to_string(),
            "\n[Login]\n# Some other config\n".to_string(),
        );
        let result = configure_system(&env, std::path::Path::new("/home/testuser"));
        let path = "/home/testuser/.config/environment.d/99-cargo-path.conf".to_string();
        assert!(result.is_ok());
        assert_eq!(
            env.mock_files.borrow().get(&path).unwrap(),
            "PATH=$HOME/.cargo/bin:$PATH\n"
        );
    }

    #[test]
    fn test_enable_mdns_hostname_resolution_inserts_before_system_resolvers() {
        let original = "hosts: mymachines resolve [!UNAVAIL=return] files myhostname dns\n";

        assert_eq!(
            enable_mdns_hostname_resolution(original),
            Some(
                "hosts: mymachines mdns_minimal [NOTFOUND=return] resolve [!UNAVAIL=return] files myhostname dns\n"
                    .to_string()
            )
        );
    }

    #[test]
    fn test_enable_mdns_hostname_resolution_leaves_existing_mdns_config_unchanged() {
        let original = "hosts: mymachines mdns4_minimal [NOTFOUND=return] resolve dns\n";

        assert_eq!(enable_mdns_hostname_resolution(original), None);
    }

    #[test]
    fn test_add_quiet_boot_parameters_is_idempotent_and_preserves_existing_loglevel() {
        assert_eq!(
            add_quiet_boot_parameters("root=UUID=example rw\n").unwrap(),
            Some("root=UUID=example rw quiet loglevel=3\n".to_string())
        );
        assert_eq!(
            add_quiet_boot_parameters("root=UUID=example quiet loglevel=7\n").unwrap(),
            None
        );
    }

    #[test]
    fn test_configure_quiet_boot_updates_kernel_cmdline_once() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/kernel/cmdline".to_string(),
            "root=UUID=example rw\n".to_string(),
        );

        configure_quiet_boot(&env).expect("quiet boot configuration should succeed");

        assert_eq!(
            env.mock_files.borrow().get("/etc/kernel/cmdline"),
            Some(&"root=UUID=example rw quiet loglevel=3\n".to_string())
        );
        assert_eq!(env.cmd_log.borrow().len(), 2);
        assert_eq!(
            env.cmd_log.borrow()[1],
            (
                "sudo".to_string(),
                vec!["mkinitcpio".to_string(), "-P".to_string()],
            )
        );

        env.mock_files.borrow_mut().insert(
            "/proc/cmdline".to_string(),
            "root=UUID=example rw quiet loglevel=3".to_string(),
        );

        configure_quiet_boot(&env).expect("quiet boot configuration should be idempotent");
        assert_eq!(env.cmd_log.borrow().len(), 2);
    }

    #[test]
    fn failed_quiet_boot_rebuild_retries_even_when_quiet_is_already_active() {
        let env = MockEnv::default();
        let original = "root=UUID=example rw quiet\n";
        for path in ["/etc/kernel/cmdline", "/proc/cmdline"] {
            env.mock_files
                .borrow_mut()
                .insert(path.into(), original.into());
        }
        env.failing_commands
            .borrow_mut()
            .insert(("sudo".into(), vec!["mkinitcpio".into(), "-P".into()]));
        assert!(configure_quiet_boot(&env).is_err());
        assert_eq!(env.mock_files.borrow()["/etc/kernel/cmdline"], original);
        env.failing_commands.borrow_mut().clear();
        configure_quiet_boot(&env).unwrap();
        assert_eq!(
            env.cmd_log
                .borrow()
                .iter()
                .filter(|(_, args)| args == &["mkinitcpio", "-P"])
                .count(),
            2
        );
    }

    #[test]
    fn test_configure_quiet_boot_rebuilds_stale_uki_from_existing_cmdline() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/kernel/cmdline".to_string(),
            "root=UUID=example rw quiet loglevel=3\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/proc/cmdline".to_string(),
            "root=UUID=example rw".to_string(),
        );

        configure_quiet_boot(&env).expect("stale UKI should be rebuilt");

        assert_eq!(
            *env.cmd_log.borrow(),
            vec![(
                "sudo".to_string(),
                vec!["mkinitcpio".to_string(), "-P".to_string()],
            )]
        );
    }

    #[test]
    fn test_configure_quiet_boot_updates_and_regenerates_grub() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/default/grub".to_string(),
            "GRUB_CMDLINE_LINUX_DEFAULT=\"root=UUID=example rw\"\n".to_string(),
        );
        env.mock_files
            .borrow_mut()
            .insert("/boot/grub/grub.cfg".to_string(), String::new());

        configure_quiet_boot(&env).expect("GRUB quiet boot configuration should succeed");

        assert_eq!(
            env.mock_files.borrow().get("/etc/default/grub"),
            Some(
                &"GRUB_CMDLINE_LINUX_DEFAULT=\"root=UUID=example rw quiet loglevel=3\"\n"
                    .to_string()
            )
        );
        assert_eq!(env.cmd_log.borrow().len(), 2);
        assert_eq!(
            env.cmd_log.borrow()[1],
            (
                "sudo".to_string(),
                vec![
                    "grub-mkconfig".to_string(),
                    "-o".to_string(),
                    "/boot/grub/grub.cfg".to_string(),
                ],
            )
        );
    }

    #[test]
    fn test_configure_printing_services_enables_resolver_cups_and_avahi() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/nsswitch.conf".to_string(),
            "hosts: mymachines resolve [!UNAVAIL=return] files myhostname dns\n".to_string(),
        );

        configure_printing_services(&env).expect("printing services should be enabled");

        assert_eq!(
            env.mock_files.borrow().get("/etc/nsswitch.conf"),
            Some(
                &"hosts: mymachines mdns_minimal [NOTFOUND=return] resolve [!UNAVAIL=return] files myhostname dns\n"
                    .to_string()
            )
        );

        assert_eq!(
            *env.cmd_log.borrow(),
            vec![
                (
                    "sudo".to_string(),
                    vec![
                        "pacman".to_string(),
                        "-S".to_string(),
                        "--needed".to_string(),
                        "--noconfirm".to_string(),
                        "nss-mdns".to_string(),
                    ],
                ),
                (
                    "sudo".to_string(),
                    vec![
                        "install".to_string(),
                        "-m".to_string(),
                        "644".to_string(),
                        "-o".to_string(),
                        "root".to_string(),
                        "-g".to_string(),
                        "root".to_string(),
                        "/tmp/mock_file".to_string(),
                        "/etc/nsswitch.conf".to_string(),
                    ],
                ),
                (
                    "sudo".to_string(),
                    vec![
                        "systemctl".to_string(),
                        "enable".to_string(),
                        "--now".to_string(),
                        "cups.service".to_string(),
                    ],
                ),
                (
                    "sudo".to_string(),
                    vec![
                        "systemctl".to_string(),
                        "enable".to_string(),
                        "--now".to_string(),
                        "avahi-daemon.service".to_string(),
                    ],
                ),
            ]
        );
    }

    #[test]
    fn test_dns_config_partial_update() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            "\nserver_names = ['cloudflare']\nlisten_addresses = ['8.8.8.8:53']\n".to_string(),
        );
        let result = configure_dns(&env);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            6,
            "Expected exactly 6 commands to be run for DNS configuration"
        );
        assert_eq!(
            log[0],
            (
                "sudo".to_string(),
                vec![
                    "pacman".to_string(),
                    "-S".to_string(),
                    "--needed".to_string(),
                    "--noconfirm".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string()
                ])
        );
        assert_eq!(
            log[2],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--now".to_string(),
                    "dnscrypt-proxy".to_string()
                ]
            )
        );
        assert_eq!(
            log[3],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "--now".to_string(),
                    "cloudflared-dns".to_string()
                ]
            )
        );
        assert_eq!(
            log[4],
            (
                "sudo".to_string(),
                vec![
                    "rm".to_string(),
                    "-f".to_string(),
                    "/etc/systemd/system/cloudflared-dns.service".to_string()
                ]
            )
        );
        assert_eq!(
            log[5],
            (
                "sudo".to_string(),
                vec!["systemctl".to_string(), "daemon-reload".to_string()]
            )
        );
        let binding = env.mock_files.borrow();
        let updated_file = binding
            .get("/etc/dnscrypt-proxy/dnscrypt-proxy.toml")
            .unwrap();
        assert_eq!(
            updated_file,
            "server_names = ['cloudflare']\nlisten_addresses = ['127.0.0.1:53', '[::1]:53']\n"
        );
    }

    #[test]
    fn test_dns_config_missing_lines_appended() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/etc/dnscrypt-proxy/dnscrypt-proxy.toml".to_string(),
            "\n# dnscrypt-proxy config\n".to_string(),
        );
        let result = configure_dns(&env);
        assert!(result.is_ok());

        let binding = env.mock_files.borrow();
        let updated_file = binding
            .get("/etc/dnscrypt-proxy/dnscrypt-proxy.toml")
            .unwrap();
        assert!(updated_file.contains("server_names = ['cloudflare']"));
        assert!(updated_file.contains("listen_addresses = ['127.0.0.1:53', '[::1]:53']"));
    }
    #[test]
    fn test_enforce_session_order() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/10-niri.desktop".to_string(),
            "Name=Niri\nExec=/usr/bin/niri\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/50-sway.desktop".to_string(),
            "Name=Sway\nExec=/usr/bin/sway\n".to_string(),
        );
        let result = enforce_session_order(&env, true, std::path::Path::new("/repo-root"));
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            6,
            "Expected exactly 6 commands to be run for session order enforcement"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "755".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                    "/repo-root/scripts/session-launch.sh".to_string(),
                    "/usr/local/bin/genoa-proxy".to_string()
                ])
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string()
                ])
                && log[1].1.last()
                    == Some(&"/etc/greetd/genoa-sessions/10-niri.desktop".to_string())
        );
        assert!(
            log[2].0 == "sudo"
                && log[2].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string()
                ])
                && log[2].1.last()
                    == Some(&"/etc/greetd/genoa-sessions/20-sway.desktop".to_string())
        );
    }

    #[test]
    fn test_enforce_session_order_no_changes_still_configures_greetd() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/10-niri.desktop".to_string(),
            "Name=Niri\nExec=/usr/bin/niri\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/50-sway.desktop".to_string(),
            "Name=Sway\nExec=/usr/bin/sway\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/genoa-sessions/10-niri.desktop".to_string(),
            "Name=1. Niri\nExec=/usr/local/bin/genoa-proxy /usr/share/wayland-sessions/10-niri.desktop"
                .to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/genoa-sessions/20-sway.desktop".to_string(),
            "Name=2. Sway (Battery)\nExec=/usr/local/bin/sway-hybrid".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "[terminal]\nvt = 1\n[default_session]\ncommand = \"tuigreet --time --remember --sessions /etc/greetd/genoa-sessions\"\nuser = \"greeter\""
                .to_string(),
        );

        let result = enforce_session_order(&env, true, std::path::Path::new("/repo-root"));
        let log = env.cmd_log.borrow();

        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            3,
            "Expected script install plus greetd service commands when sessions are already current"
        );
        assert_eq!(
            log[1],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "gdm".to_string(),
                    "sddm".to_string(),
                    "lightdm".to_string()
                ]
            )
        );
        assert_eq!(
            log[2],
            (
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--force".to_string(),
                    "greetd.service".to_string()
                ]
            )
        );
    }
    #[test]
    fn test_configure_tlp() {
        let env = MockEnv::default();
        env.mock_files
            .borrow_mut()
            .insert("/repo-root/tlp.conf".to_string(), "new config".to_string());
        env.mock_files
            .borrow_mut()
            .insert("/etc/tlp.conf".to_string(), "old config".to_string());
        let result = configure_tlp(&env, std::path::Path::new("/repo-root"));
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            4,
            "Expected exactly 4 commands to be run for TLP configuration"
        );
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                    "/tmp/mock_file".to_string(),
                    "/etc/tlp.conf".to_string()
                ])
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "tlp.service".to_string()
                ])
        );
        assert!(
            log[2].0 == "systemctl"
                && log[2].1.starts_with(&[
                    "is-active".to_string(),
                    "--quiet".to_string(),
                    "tlp.service".to_string()
                ])
        );
        assert!(
            log[3].0 == "sudo"
                && log[3].1.starts_with(&[
                    "systemctl".to_string(),
                    "restart".to_string(),
                    "tlp.service".to_string()
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/tlp.conf").unwrap();
        assert_eq!(updated, "new config");
    }

    #[test]
    fn test_configure_tlp_symlink_cleanup() {
        let env = MockEnv::default();
        env.mock_files
            .borrow_mut()
            .insert("/repo-root/tlp.conf".to_string(), "new config".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/tlp.conf".to_string(),
            "legacy link target contents".to_string(),
        );
        env.symlink_paths.borrow_mut().insert(
            "/etc/tlp.conf".to_string(),
            "mock_symlink_target".to_string(),
        );

        let result = configure_tlp(&env, std::path::Path::new("/repo-root"));
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            5,
            "Expected symlink cleanup plus install and service commands"
        );
        assert_eq!(
            log[0],
            (
                "sudo".to_string(),
                vec![
                    "rm".to_string(),
                    "-f".to_string(),
                    "/etc/tlp.conf".to_string()
                ]
            )
        );
        assert!(
            log[1].0 == "sudo"
                && log[1].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "644".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                    "/tmp/mock_file".to_string(),
                    "/etc/tlp.conf".to_string()
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/tlp.conf").unwrap();
        assert_eq!(updated, "new config");
    }

    #[test]
    fn test_enforce_session_order_missing_sessions_skips_greetd() {
        let env = MockEnv::default();
        let result = enforce_session_order(&env, false, std::path::Path::new("/repo-root"));
        assert!(result.is_ok());

        let log = env.cmd_log.borrow();
        assert_eq!(log.len(), 1, "Expected only proxy script install");
        assert!(
            log[0].0 == "sudo"
                && log[0].1.starts_with(&[
                    "install".to_string(),
                    "-m".to_string(),
                    "755".to_string(),
                    "-o".to_string(),
                    "root".to_string(),
                    "-g".to_string(),
                    "root".to_string(),
                    "/repo-root/scripts/session-launch.sh".to_string(),
                    "/usr/local/bin/genoa-proxy".to_string()
                ])
        );
    }

    #[test]
    fn test_enforce_session_order_non_nvidia_exec_lines() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/10-niri.desktop".to_string(),
            "Name=Niri\nExec=/usr/bin/niri\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/usr/share/wayland-sessions/50-sway.desktop".to_string(),
            "Name=Sway\nExec=/usr/bin/sway\n".to_string(),
        );

        let result = enforce_session_order(&env, false, std::path::Path::new("/repo-root"));
        assert!(result.is_ok());

        let binding = env.mock_files.borrow();
        let niri_session = binding
            .get("/etc/greetd/genoa-sessions/10-niri.desktop")
            .unwrap();
        let sway_session = binding
            .get("/etc/greetd/genoa-sessions/20-sway.desktop")
            .unwrap();

        assert!(niri_session.contains("Name=1. Niri"));
        assert!(niri_session.contains(
            "Exec=/usr/local/bin/genoa-proxy /usr/share/wayland-sessions/10-niri.desktop"
        ));
        assert!(sway_session.contains("Name=2. Sway (Battery)"));
        assert!(sway_session.contains(
            "Exec=/usr/local/bin/genoa-proxy /usr/share/wayland-sessions/50-sway.desktop"
        ));
    }
}
