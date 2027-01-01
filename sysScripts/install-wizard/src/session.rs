mod migration;
mod quiet;
use crate::CmdExecutor;
use crate::kernel::inputs::CMDLINE as KERNEL_CMDLINE_PATH;
use crate::update::install_pacman_packages;
use colored::Colorize;
use quiet::add_quiet_boot_parameters;
use std::path::Path;
use toml_edit::{DocumentMut, Item};

const MKINITCPIO_CONFIG_PATH: &str = "/etc/mkinitcpio.conf";
const MKINITCPIO_DROP_IN_DIRECTORY: &str = "/etc/mkinitcpio.conf.d";
const MKINITCPIO_PRESET_DIRECTORY: &str = "/etc/mkinitcpio.d";
const MKINITCPIO_MIGRATION_BACKUP_PATH: &str =
    "/etc/genoa/migrations/mkinitcpio.conf.pre-systemd-initramfs-v1";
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

#[derive(PartialEq, Eq)]
enum LegacyLuksDevice<'a> {
    Uuid(&'a str),
    PartUuid(&'a str),
}

struct LegacyLuksRoot<'a> {
    cryptdevice: std::ops::Range<usize>,
    device: LegacyLuksDevice<'a>,
    mapper: &'a str,
}

/// Configures essential system services and settings, including enabling
/// bluetooth, enabling Pacman cache cleanup, and
/// configuring logind. This function is idempotent and can be safely run multiple times
/// without causing issues.
pub fn configure_system(sys: &impl CmdExecutor, home: &Path) -> Result<(), std::io::Error> {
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

/// Add optional flags only to a confirmed mkinitcpio UKI source.
pub fn configure_quiet_boot(sys: &impl CmdExecutor) -> std::io::Result<()> {
    let images = crate::kernel::inputs::uki_default_images(sys)?;
    if images.is_empty() {
        eprintln!("   ⚠️  Cannot confirm the UKI command line source. Leaving quiet boot alone.");
        return Ok(());
    }
    let path = Path::new(KERNEL_CMDLINE_PATH);
    let original = sys.read_file_to_string(path)?;
    let updated = match add_quiet_boot_parameters(&original) {
        Ok(value) => value,
        Err(warning) => {
            eprintln!("   ⚠️  {warning}");
            return Ok(());
        }
    };

    // Older installs sometimes wrote the flags without rebuilding. A separate
    // loader entry can legitimately have different arguments from these UKIs.
    if updated.is_none() && !running_uki_missing_quiet(sys, &images) {
        return Ok(());
    }
    if !quiet::needs_rebuild(sys, updated.is_some())? {
        return Ok(());
    }

    let expected = updated.as_deref().unwrap_or(&original);
    let modified = updated.is_some() && sys.install_string_to_root_file(path, expected, "644")?;
    println!("   🏗️  Rebuilding boot image with the updated command line...");
    if let Err(error) = crate::kernel::rebuild_all(sys) {
        // Leave the source alone if the boot images could not be recovered.
        if modified && error.recovery != crate::kernel::RecoveryState::RecoveryFailed {
            quiet::restore_input(sys, expected, &original, &error)?;
        }
        return Err(error.into());
    }
    quiet::record_build(sys, expected)
}

fn running_uki_missing_quiet(sys: &impl CmdExecutor, images: &[String]) -> bool {
    sys.read_file_to_string(Path::new("/proc/cmdline"))
        .is_ok_and(|content| !crate::kernel_cmdline::live_has_quiet(&content))
        && crate::kernel::inputs::booted_from_uki(sys, images)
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

/// Only the standalone final line is a known Archinstall artifact. A valid
/// assignment can end in the same two characters.
fn sanitize_mkinitcpio(sys: &impl CmdExecutor) -> std::io::Result<()> {
    let path = Path::new(MKINITCPIO_CONFIG_PATH);
    if !crate::kernel::inputs::manages_boot(sys) || !sys.is_regular_file(path)? {
        return Ok(());
    }
    let original = sys.read_file_to_string(path)?;
    let mut end = original.len();
    for line in original.split_inclusive('\n').rev() {
        let text = line.trim_end_matches(['\n', '\r']);
        if matches!(text, "o\"" | "o”") {
            let mut updated = original.clone();
            updated.replace_range(end - line.len()..end, "");
            sys.install_string_to_root_file(path, &updated, "644")?;
        }
        if !text.is_empty() {
            break;
        }
        end -= line.len();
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
    let pending = migration::pending(sys)?;
    if !crate::kernel::inputs::manages_boot(sys) {
        if pending {
            return Err(migration::manual_recovery());
        }
        eprintln!(
            "   ⚠️  Couldn't confirm systemd-boot and mkinitcpio. Leaving kernel and boot configuration to you."
        );
        return Ok(());
    }
    let path = Path::new(MKINITCPIO_CONFIG_PATH);
    if !sys.is_regular_file(path)? || !mkinitcpio_uses_unambiguous_main_config(sys)? {
        if pending {
            return Err(migration::manual_recovery());
        }
        return acknowledge_manual_initramfs_review();
    }
    if pending {
        return migration::resume(sys);
    }
    sanitize_mkinitcpio(sys)?;
    let contents = sys.read_file_to_string(path)?;
    match inspect_systemd_hook_migration(&contents) {
        SystemdHookMigration::AlreadyConfigured => Ok(()),
        SystemdHookMigration::NeedsManualReview => acknowledge_manual_initramfs_review(),
        SystemdHookMigration::Upgrade {
            config,
            migrates_luks_command_line,
        } => {
            let luks = if migrates_luks_command_line {
                let Some(plan) = standard_luks_command_line_migration(sys)? else {
                    return acknowledge_manual_initramfs_review();
                };
                Some(plan)
            } else {
                None
            };
            migration::apply(sys, &contents, &config, luks.as_ref(), false)
        }
    }
}

/// Only migrate when every generated image is known to read the main config.
/// A drop-in or a preset-level custom ALL_config can make a successful build
/// use different hooks than the file this migration would edit.
pub(crate) fn mkinitcpio_uses_unambiguous_main_config(
    sys: &impl CmdExecutor,
) -> Result<bool, std::io::Error> {
    let drop_in_directory = Path::new(MKINITCPIO_DROP_IN_DIRECTORY);
    if sys.is_symlink(drop_in_directory)
        || (sys.directory_present(drop_in_directory)?
            && !sys.list_dir_file_names(drop_in_directory)?.is_empty())
    {
        return Ok(false);
    }

    let preset_directory = Path::new(MKINITCPIO_PRESET_DIRECTORY);
    if sys.is_symlink(preset_directory) {
        return Ok(false);
    }
    if !sys.directory_present(preset_directory)? {
        return Ok(true);
    }

    for preset_name in sys.list_dir_file_names(preset_directory)? {
        if !preset_name.ends_with(".preset") {
            continue;
        }
        let path = preset_directory.join(preset_name);
        if !sys.is_regular_file(&path)? {
            return Ok(false);
        }
        let preset = sys.read_file_to_string(&path)?;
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
    let Some(range) = crate::kernel::inputs::initcpio_array(contents, "HOOKS") else {
        return SystemdHookMigration::NeedsManualReview;
    };
    let hooks: Vec<_> = contents[range.clone()].split_ascii_whitespace().collect();
    // Archinstall may keep base in front of an otherwise stock systemd layout.
    let systemd = hooks.strip_prefix(&["base"]).unwrap_or(&hooks);
    if systemd == SYSTEMD_HOOKS || systemd == SYSTEMD_LUKS_HOOKS {
        return SystemdHookMigration::AlreadyConfigured;
    }

    let mut legacy = hooks;
    if let Some(index) = legacy.iter().position(|&hook| hook == "resume") {
        legacy.remove(index);
    }
    let (replacement, migrates_luks_command_line) = if legacy == LEGACY_HOOKS {
        (SYSTEMD_HOOKS, false)
    } else if legacy == LEGACY_LUKS_HOOKS {
        (SYSTEMD_LUKS_HOOKS, true)
    } else {
        return SystemdHookMigration::NeedsManualReview;
    };

    let mut config = contents.to_owned();
    config.replace_range(range, &replacement.join(" "));
    SystemdHookMigration::Upgrade {
        config,
        migrates_luks_command_line,
    }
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
    if !sys.is_regular_file(command_line_path)? {
        return Ok(None);
    }
    plan_luks_migration(sys, sys.read_file_to_string(command_line_path)?)
}

fn plan_luks_migration(
    sys: &impl CmdExecutor,
    original: String,
) -> std::io::Result<Option<LuksCommandLineMigration>> {
    let initramfs = Path::new("/etc/crypttab.initramfs");
    if !crate::kernel::inputs::can_migrate_encrypted_root(sys)?
        || sys.path_exists(initramfs)
        || sys.is_symlink(initramfs)
        || has_active_crypttab_entries(sys)?
    {
        return Ok(None);
    }
    let Some(parts) = parse_standard_luks_command_line(&original) else {
        return Ok(None);
    };
    let live = sys.read_file_to_string(Path::new("/proc/cmdline"))?;
    if live.trim().lines().count() != 1 || live.matches('"').count() % 2 != 0 {
        return Ok(None);
    }
    let live = crate::kernel_cmdline::live_arguments(&live).collect::<Vec<_>>();
    let legacy_boot = standard_luks_root(&live)
        .is_some_and(|root| root.device == parts.device && root.mapper == parts.mapper);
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
    // An interruption after rebuilding can leave a valid, already booted
    // replacement with only the marker left to clear. Never infer this on
    // a first pass or from a matching mapper name alone.
    if !(legacy_boot || (migration::pending(sys)? && same_kernel_arguments(&live, &updated))) {
        return Ok(None);
    }
    Ok(Some(LuksCommandLineMigration { original, updated }))
}

fn same_kernel_arguments(current: &[crate::kernel_cmdline::Argument<'_>], updated: &str) -> bool {
    let Some(expected) = crate::kernel_cmdline::config_arguments(updated) else {
        return false;
    };
    current.len() == expected.len()
        && current
            .iter()
            .zip(expected)
            .all(|(a, b)| a.key == b.key && a.value == b.value)
}

fn has_active_crypttab_entries(sys: &impl CmdExecutor) -> Result<bool, std::io::Error> {
    let crypttab_path = Path::new(CRYPTTAB_PATH);
    if !sys.is_regular_file(crypttab_path)? {
        return Ok(sys.is_symlink(crypttab_path) || sys.path_exists(crypttab_path));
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
    standard_luks_root(&crate::kernel_cmdline::config_arguments(contents)?)
}

fn standard_luks_root<'a>(
    args: &[crate::kernel_cmdline::Argument<'a>],
) -> Option<LegacyLuksRoot<'a>> {
    if args.iter().any(|arg| {
        // Leave ambiguous keys and custom unlock arguments alone.
        arg.key.contains('"')
            || matches!(
                arg.key,
                "cryptkey" | "cryptheader" | "cryptargs" | "crypto" | "--" | "luks" | "rd.luks"
            )
            || arg.key.starts_with("luks.")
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
        configure_greetd(sys, repo_root)?;
    } else {
        println!("   ⚠️  No supported session files were found. Skipping Greetd configuration.");
    }
    Ok(())
}

/// Configures Greetd with a custom tuigreet session and disables other DMs.
fn configure_greetd(sys: &impl CmdExecutor, repo_root: &Path) -> Result<(), std::io::Error> {
    println!("    🔧 Configuring Greetd...");
    let greetd_path = Path::new("/etc/greetd/config.toml");
    let greetd_config = r#"
[terminal]
vt = 1
[default_session]
command = "tuigreet --time --remember --remember-user-session --asterisks --asterisks-char '•' --greeting 'Welcome to Genoa' --theme 'container=blue;border=yellow;title=yellow;text=gray;greet=gray;prompt=cyan;time=cyan;action=cyan;button=yellow;input=white' --sessions /etc/greetd/genoa-sessions"
user = "greeter"
"#;
    let existing_content = sys.read_file_to_string(greetd_path).unwrap_or_default();
    if existing_content.trim() != greetd_config.trim() {
        sys.install_string_to_root_file(greetd_path, greetd_config, "644")?;
    }
    //Install console palette (root-owned 0644)
    let palette_body = sys.read_file_to_string(&repo_root.join("console-palette"))?;
    let etc_dir = Path::new("/etc/genoa");
    if !sys.path_is_dir(etc_dir) {
        sys.create_root_dir_all(etc_dir)?;
    }
    let palette_dest = etc_dir.join("console-palette");
    sys.install_string_to_root_file(&palette_dest, &palette_body, "644")?;

    //install the systemd drop-in for greetd
    let dropin_dir = Path::new("/etc/systemd/system/greetd.service.d");
    if !sys.path_is_dir(dropin_dir) {
        sys.create_root_dir_all(dropin_dir)?;
    }
    let dropin_path = dropin_dir.join("50-genoa-palette.conf");
    let dropin_content = r#"[Unit]
After=systemd-vconsole-setup.service

[Service]
ExecStartPre=-/usr/bin/setvtrgb -C /dev/tty0 /etc/genoa/console-palette
"#;
    if sys.install_string_to_root_file(&dropin_path, dropin_content, "644")? {
        sys.run_cmd("sudo", &["systemctl", "daemon-reload"])?;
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
        let env = MockEnv::with_systemd_boot();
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
    fn sanitizer_requires_a_standalone_artifact_and_an_active_generator() {
        for value in [
            "COMPRESSION_OPTIONS=\"-o\"\n",
            "# ends in o\"\n",
            "HOOKS=()o”",
            "o\" \n",
        ] {
            let env = MockEnv::with_systemd_boot();
            env.mock_files
                .borrow_mut()
                .insert(MKINITCPIO_CONFIG_PATH.into(), value.into());
            sanitize_mkinitcpio(&env).unwrap();
            assert!(env.cmd_log.borrow().is_empty(), "{value}");
        }
        let mut env = MockEnv::with_systemd_boot();
        env.mock_files
            .borrow_mut()
            .insert(MKINITCPIO_CONFIG_PATH.into(), "# keep\r\no”\r\n\r\n".into());
        env.available_commands.insert("booster".into());
        sanitize_mkinitcpio(&env).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
        env.available_commands.remove("booster");
        sanitize_mkinitcpio(&env).unwrap();
        assert_eq!(
            env.mock_files.borrow()[MKINITCPIO_CONFIG_PATH],
            "# keep\r\n\r\n"
        );
    }

    #[test]
    fn test_mkinit_clean_config() {
        let env = MockEnv::with_systemd_boot();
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
        for input in [
            "loglevel=2\nloglevel=7\n",
            "loglevel",
            "loglevel=",
            "loglevel=\"\"",
            "root=/dev/sda\n  # quiet\n",
            "quiet=0 loglevel=3",
            "quiet=1",
            "quiet=",
            "quiet quiet=\"0\" loglevel=3",
        ] {
            let env = MockEnv::with_uki();
            for path in [KERNEL_CMDLINE_PATH, "/proc/cmdline"] {
                env.mock_files
                    .borrow_mut()
                    .insert(path.into(), input.into());
            }
            assert!(add_quiet_boot_parameters(input).is_err(), "{input}");
            configure_quiet_boot(&env).unwrap();
            configure_quiet_boot(&env).unwrap();
            assert_eq!(env.mock_files.borrow()[KERNEL_CMDLINE_PATH], input);
            assert!(env.cmd_log.borrow().is_empty(), "{input}");
        }
    }

    #[test]
    fn quiet_boot_only_repairs_a_confirmed_missing_live_flag() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(KERNEL_CMDLINE_PATH.into(), "quiet loglevel=3".into());
        for live in [
            "# quiet",
            "quiet=0",
            "\"quiet\"",
            "bad=\"a\"b quiet",
            "root=LABEL=O'Brien quiet",
        ] {
            env.mock_files
                .borrow_mut()
                .insert("/proc/cmdline".into(), live.into());
            configure_quiet_boot(&env).unwrap();
            assert!(env.cmd_log.borrow().is_empty(), "{live}");
        }
        for live in [
            "root=/dev/sda -- quiet",
            "tag=\"a quiet\"",
            "root=LABEL=O'Brien",
            "bad=\"a\"b",
        ] {
            env.mock_files
                .borrow_mut()
                .insert("/proc/cmdline".into(), live.into());
            let images = crate::kernel::inputs::uki_default_images(&env).unwrap();
            assert!(running_uki_missing_quiet(&env, &images), "{live}");
        }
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
        for hooks in [SYSTEMD_HOOKS, SYSTEMD_LUKS_HOOKS] {
            for prefix in ["", "base "] {
                let input = format!("HOOKS=({prefix}{})\n", hooks.join(" "));
                assert_eq!(
                    inspect_systemd_hook_migration(&input),
                    SystemdHookMigration::AlreadyConfigured,
                    "{input}"
                );
            }
        }
    }

    #[test]
    fn shell_overrides_prevent_encrypted_root_migration() {
        let stock = format!("HOOKS=({})\n", LEGACY_LUKS_HOOKS.join(" "));
        for other in [
            "declare -a HOOKS=(encrypt)",
            "readonly HOOKS=(encrypt)",
            "export HOOKS=(encrypt)",
            "if true; then HOOKS=(encrypt); fi",
            "HOOKS+=(encrypt)",
            "HOOKS[0]=encrypt",
            "HOOKS=(encrypt)",
            "source /etc/custom-hooks",
            "COMPRESSION=zstd#note; HOOKS=(encrypt)",
            "FILES=('#'); HOOKS=(encrypt)",
            "MODULES=($(choose_modules))",
        ] {
            assert_eq!(
                inspect_systemd_hook_migration(&format!("{stock}{other}\n")),
                SystemdHookMigration::NeedsManualReview,
                "{other}"
            );
        }
    }

    #[test]
    fn stock_assignments_and_comments_survive_hook_migration() {
        let prefix = "# declare -a HOOKS=(encrypt)\nMODULES=()\nBINARIES=()\nFILES=(/etc/file)\n";
        let suffix = " # HOOKS example\nCOMPRESSION=\"zstd\"\nCOMPRESSION_OPTIONS=(-T0)\nMODULES_DECOMPRESS='no'";
        let input = format!("{prefix}  HOOKS=({}){suffix}", LEGACY_HOOKS.join(" "));
        let expected = format!("{prefix}  HOOKS=({}){suffix}", SYSTEMD_HOOKS.join(" "));
        assert_eq!(
            inspect_systemd_hook_migration(&input),
            SystemdHookMigration::Upgrade {
                config: expected,
                migrates_luks_command_line: false
            }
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
        let env = MockEnv::with_conventional_image();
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
        let env = MockEnv::with_uki();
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
        let live = env.mock_files.borrow()[KERNEL_CMDLINE_PATH].clone();
        env.mock_files
            .borrow_mut()
            .insert("/proc/cmdline".into(), live);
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
        let env = MockEnv::with_uki();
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

        let live = env.mock_files.borrow()[KERNEL_CMDLINE_PATH].clone();
        env.mock_files
            .borrow_mut()
            .insert("/proc/cmdline".into(), live);
        let migration = standard_luks_command_line_migration(&env)
            .unwrap()
            .expect("the resolved PARTUUID layout should be eligible");

        assert_eq!(
            migration.updated,
            "rd.luks.name=fedcba98-7654-3210-fedc-ba9876543210=cryptroot root=/dev/mapper/cryptroot rw\n"
        );
    }

    #[test]
    fn luks_migration_requires_uki_only_outputs_even_when_the_booted_uki_matches() {
        let env = MockEnv::with_uki();
        let cmd = "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:vault root=/dev/mapper/vault rw\n";
        for path in [KERNEL_CMDLINE_PATH, "/proc/cmdline"] {
            env.mock_files.borrow_mut().insert(path.into(), cmd.into());
        }
        assert!(
            standard_luks_command_line_migration(&env)
                .unwrap()
                .is_some()
        );
        env.mock_files
            .borrow_mut()
            .get_mut("/etc/mkinitcpio.d/linux.preset")
            .unwrap()
            .push_str("default_image=/boot/initramfs-linux.img\n");
        assert!(
            standard_luks_command_line_migration(&env)
                .unwrap()
                .is_none()
        );
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn standard_luks_migration_refuses_an_active_root_only_crypttab() {
        let env = MockEnv::with_uki();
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
        let env = MockEnv::with_conventional_image();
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
        let repo_root = Path::new("/repo");
        env.mock_files
            .borrow_mut()
            .insert("/repo/console-palette".to_string(), "0,0,0\n".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/genoa/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/system/greetd.service.d/50-genoa-palette.conf".to_string(),
            "[Unit]\nAfter=systemd-vconsole-setup.service\n\n[Service]\nExecStartPre=-/usr/bin/setvtrgb -C /dev/tty0 /etc/genoa/console-palette\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "[terminal]\nvt = 1\n[default_session]\ncommand = \"tuigreet --time --remember --remember-user-session --asterisks --asterisks-char '•' --greeting 'Welcome to Genoa' --theme 'container=blue;border=yellow;title=yellow;text=gray;greet=gray;prompt=cyan;time=cyan;action=cyan;button=yellow;input=white' --sessions /etc/greetd/genoa-sessions\"\nuser = \"greeter\"".to_string());
        let result = configure_greetd(&env, repo_root);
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
        let repo_root = Path::new("/repo");
        env.mock_files
            .borrow_mut()
            .insert("/repo/console-palette".to_string(), "0,0,0\n".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "other data".to_string(),
        );
        let result = configure_greetd(&env, repo_root);
        let log = env.cmd_log.borrow();
        assert!(result.is_ok());
        assert_eq!(
            log.len(),
            6,
            "Expected 6 commands to execute and modifications to be performed"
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
                && log[1]
                    .1
                    .ends_with(&["/etc/genoa/console-palette".to_string()])
        );
        assert!(
            log[2].0 == "sudo"
                && log[2].1.ends_with(&[
                    "/etc/systemd/system/greetd.service.d/50-genoa-palette.conf".to_string()
                ])
        );
        assert_eq!(
            log[3],
            (
                "sudo".to_string(),
                vec!["systemctl".to_string(), "daemon-reload".to_string()]
            )
        );
        assert!(
            log[4].0 == "sudo"
                && log[4].1.starts_with(&[
                    "systemctl".to_string(),
                    "disable".to_string(),
                    "gdm".to_string(),
                    "sddm".to_string(),
                    "lightdm".to_string()
                ])
        );
        assert!(
            log[5].0 == "sudo"
                && log[5].1.starts_with(&[
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "--force".to_string(),
                    "greetd.service".to_string()
                ])
        );
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/greetd/config.toml").unwrap();
        assert!(updated.contains("--theme"));
        assert!(updated.contains("/etc/greetd/genoa-sessions"));
        assert_eq!(
            binding.get("/etc/genoa/console-palette").unwrap(),
            "0,0,0\n"
        );
        assert!(
            binding
                .get("/etc/systemd/system/greetd.service.d/50-genoa-palette.conf")
                .unwrap()
                .contains("setvtrgb")
        );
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
    fn quiet_boot_leaves_grub_alone_with_or_without_a_leftover_cmdline() {
        use crate::kernel::inputs::{GRUB_LOCATIONS, GRUB_MENU};

        for path in ["/etc/default/grub", "/boot/grub/grub.cfg"] {
            let env = MockEnv::with_uki();
            if path == "/etc/default/grub" {
                env.mock_output("/usr/bin/sudo", GRUB_LOCATIONS, "/etc/default/grub:f");
            } else {
                env.mock_output("/usr/bin/sudo", GRUB_LOCATIONS, "/boot/grub:d");
                env.mock_output("/usr/bin/sudo", GRUB_MENU, path);
            }
            configure_quiet_boot(&env).unwrap();
            env.mock_files
                .borrow_mut()
                .insert(KERNEL_CMDLINE_PATH.into(), "rw\n".into());
            configure_quiet_boot(&env).unwrap();
            assert!(env.cmd_log.borrow().is_empty(), "{path}");
        }
    }

    #[test]
    fn quiet_boot_requires_a_regular_cmdline_and_an_unambiguous_uki() {
        let mut env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(KERNEL_CMDLINE_PATH.into(), "rw\n".into());
        env.symlink_paths
            .borrow_mut()
            .insert(KERNEL_CMDLINE_PATH.into(), "/etc/custom".into());
        configure_quiet_boot(&env).unwrap();
        env.symlink_paths.borrow_mut().clear();

        let drop_in = "/etc/cmdline.d/custom.conf";
        env.mock_files
            .borrow_mut()
            .insert(drop_in.into(), "debug".into());
        configure_quiet_boot(&env).unwrap();
        env.unreadable_files.insert("/etc/cmdline.d".into());
        assert!(configure_quiet_boot(&env).is_err());
        env.unreadable_files.clear();
        env.mock_files.borrow_mut().remove(drop_in);

        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default)\ndefault_image=/boot/linux.img\n"
                .into(),
        );
        configure_quiet_boot(&env).unwrap();
        assert_eq!(env.mock_files.borrow()[KERNEL_CMDLINE_PATH], "rw\n");
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn test_configure_quiet_boot_updates_kernel_cmdline_once() {
        let env = MockEnv::with_uki();
        env.mock_files.borrow_mut().insert(
            "/etc/kernel/cmdline".to_string(),
            "root=UUID=example rw\n".to_string(),
        );

        configure_quiet_boot(&env).expect("quiet boot configuration should succeed");

        assert_eq!(
            env.mock_files.borrow().get("/etc/kernel/cmdline"),
            Some(&"root=UUID=example rw quiet loglevel=3\n".to_string())
        );
        assert_eq!(env.cmd_log.borrow().len(), 3);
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
        assert_eq!(env.cmd_log.borrow().len(), 3);
    }

    #[test]
    fn failed_quiet_boot_rebuild_retries_even_when_quiet_is_already_active() {
        let env = MockEnv::with_uki();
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
        let env = MockEnv::with_uki();
        env.mock_files.borrow_mut().insert(
            "/etc/kernel/cmdline".to_string(),
            "root=UUID=example rw quiet loglevel=3\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/proc/cmdline".to_string(),
            "root=UUID=example rw".to_string(),
        );

        configure_quiet_boot(&env).expect("stale UKI should be rebuilt");

        let commands = env.cmd_log.borrow().clone();
        assert_eq!(commands[0].1, ["mkinitcpio", "-P"]);
        assert_eq!(commands.len(), 2);
        configure_quiet_boot(&env).unwrap();
        assert_eq!(*env.cmd_log.borrow(), commands);
        env.mock_files.borrow_mut().insert(
            KERNEL_CMDLINE_PATH.into(),
            "root=UUID=example rw quiet loglevel=5\n".into(),
        );
        env.mock_output(
            "/usr/bin/sha256sum",
            &["--", KERNEL_CMDLINE_PATH],
            &"b".repeat(64),
        );
        configure_quiet_boot(&env).unwrap();
        assert_eq!(env.cmd_log.borrow().len(), 4);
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
            "/repo-root/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/system/greetd.service.d/50-genoa-palette.conf".to_string(),
            "[Unit]\nAfter=systemd-vconsole-setup.service\n\n[Service]\nExecStartPre=-/usr/bin/setvtrgb -C /dev/tty0 /etc/genoa/console-palette\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "[terminal]\nvt = 1\n[default_session]\ncommand = \"tuigreet --time --remember --remember-user-session --asterisks --asterisks-char '•' --greeting 'Welcome to Genoa' --theme 'container=blue;border=yellow;title=yellow;text=gray;greet=gray;prompt=cyan;time=cyan;action=cyan;button=yellow;input=white' --sessions /etc/greetd/genoa-sessions\"\nuser = \"greeter\""
                .to_string(),
        );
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
            "/repo-root/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/genoa/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/systemd/system/greetd.service.d/50-genoa-palette.conf".to_string(),
            "[Unit]\nAfter=systemd-vconsole-setup.service\n\n[Service]\nExecStartPre=-/usr/bin/setvtrgb -C /dev/tty0 /etc/genoa/console-palette\n".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/greetd/config.toml".to_string(),
            "[terminal]\nvt = 1\n[default_session]\ncommand = \"tuigreet --time --remember --remember-user-session --asterisks --asterisks-char '•' --greeting 'Welcome to Genoa' --theme 'container=blue;border=yellow;title=yellow;text=gray;greet=gray;prompt=cyan;time=cyan;action=cyan;button=yellow;input=white' --sessions /etc/greetd/genoa-sessions\"\nuser = \"greeter\""
                .to_string(),
        );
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
        env.mock_files.borrow_mut().insert(
            "/repo-root/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );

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
            "/repo-root/console-palette".to_string(),
            "0,0,0\n".to_string(),
        );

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
