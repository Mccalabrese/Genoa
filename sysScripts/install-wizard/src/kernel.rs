//! Kernel selection and UKI setup.
//!
//! Genoa deliberately defaults new installs to the LTS kernel. The user's
//! choice is written to `/etc/genoa/kernel-policy`, so later installer passes
//! select matching NVIDIA modules instead of silently changing kernel tracks.

pub(crate) mod boot_paths;
mod hooks;
pub mod inputs;
mod rollback;
pub use hooks::retire_signing_hook;
mod secure_boot;

use std::path::{Path, PathBuf};

use crate::traits::*;
use crate::update::install_pacman_packages;

const POLICY_PATH: &str = "/etc/genoa/kernel-policy";
const LTS_PRESET_PATH: &str = "/etc/mkinitcpio.d/linux-lts.preset";
// Only kernel policy can authorize mutation of a discovered image or a
// checked private backup. These paths may be on a private or FAT filesystem.
pub struct BootImage<'a>(&'a str);
pub struct BootDirectory<'a>(&'a str);
pub struct ImageBackup(String);
impl BootImage<'_> {
    pub fn path(&self) -> &str {
        self.0
    }
}
impl BootDirectory<'_> {
    pub fn path(&self) -> &str {
        self.0
    }
}
impl ImageBackup {
    pub fn path(&self) -> &str {
        &self.0
    }
}

pub(crate) const LTS_PRESET_NAME: &str = "linux-lts";
pub(crate) const LTS_UKI_FILE_NAME: &str = "genoa-linux-lts.efi";

// Keep a fully usable mainline fallback. This matters especially for DKMS
// drivers, which need headers for every kernel users might select at boot.
const LTS_KERNEL_PACKAGES: &[&str] = &["linux", "linux-headers", "linux-lts", "linux-lts-headers"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelFlavor {
    Lts,
    Mainline,
}

impl KernelFlavor {
    pub fn policy_value(self) -> &'static str {
        match self {
            Self::Lts => "lts",
            Self::Mainline => "mainline",
        }
    }

    pub fn kernel_packages(self) -> &'static [&'static str] {
        match self {
            Self::Lts => LTS_KERNEL_PACKAGES,
            Self::Mainline => &["linux", "linux-headers"],
        }
    }
}

/// The default is LTS. Choosing `false` is the explicit mainline opt-out.
pub fn prompt_for_kernel_flavor() -> KernelFlavor {
    let use_lts = inquire::Confirm::new("Use the recommended LTS kernel? (choose No for mainline)")
        .with_default(true)
        .prompt()
        .unwrap_or(true);

    if use_lts {
        KernelFlavor::Lts
    } else {
        KernelFlavor::Mainline
    }
}

pub fn read_kernel_flavor(sys: &impl SystemProbe) -> Option<KernelFlavor> {
    match sys.read_file_to_string(Path::new(POLICY_PATH)).ok()?.trim() {
        "lts" => Some(KernelFlavor::Lts),
        "mainline" => Some(KernelFlavor::Mainline),
        _ => None,
    }
}

pub fn persist_kernel_flavor(
    sys: &impl RootFiles,
    flavor: KernelFlavor,
) -> Result<(), std::io::Error> {
    sys.create_root_dir_all(Path::new("/etc/genoa"))?;
    sys.install_string_to_root_file(
        Path::new(POLICY_PATH),
        &format!("{}\n", flavor.policy_value()),
        "644",
    )?;
    Ok(())
}

/// The modern NVIDIA packages needed for the selected kernel profile.
///
/// LTS systems retain the mainline module package as well. This keeps the
/// already-installed Arch mainline kernel usable from the boot menu as a real
/// graphical fallback, not just a text-mode recovery path.
pub fn modern_nvidia_packages(flavor: KernelFlavor) -> &'static [&'static str] {
    match flavor {
        KernelFlavor::Lts => &[
            "nvidia-open",
            "nvidia-open-lts",
            "nvidia-utils",
            "nvidia-prime",
            "nvidia-settings",
            "libva-nvidia-driver",
        ],
        KernelFlavor::Mainline => &[
            "nvidia-open",
            "nvidia-utils",
            "nvidia-prime",
            "nvidia-settings",
            "libva-nvidia-driver",
        ],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LtsUki {
    path: PathBuf,
    entry_id: String,
}

/// Configure the LTS preset only on a managed systemd-boot installation.
pub fn prepare_lts_uki(
    sys: &(impl SystemProbe + UserCommands + PackageManager + RootFiles + BootManager),
) -> Result<Option<LtsUki>, std::io::Error> {
    if !inputs::manages_boot(sys) {
        eprintln!(
            "   ⚠️  Skipping automatic LTS setup. Manage your kernel and boot images manually."
        );
        return Ok(None);
    }
    install_pacman_packages(sys, LTS_KERNEL_PACKAGES)?;

    if !secure_boot::is_uefi(sys)? {
        return Ok(None);
    }

    if !sys.command_exists("bootctl") {
        println!("   ℹ️  bootctl is unavailable; installed LTS without changing the boot default.");
        return Ok(None);
    }
    // bootctl consults the ESP's backing block device.  On a normal system
    // that check can require root even when the ESP is mounted, so an
    // unprivileged probe would mistake an installed systemd-boot for a missing one.
    let Some(installed) = sys.bootctl_probe(Discovery::Installed)? else {
        println!(
            "   ℹ️  systemd-boot is not installed; installed LTS without changing the boot default."
        );
        return Ok(None);
    };
    if installed.trim() != "yes" {
        return Err(std::io::Error::other(
            "Unexpected bootctl is-installed response",
        ));
    }

    let Some(boot_path) = boot_paths::preferred(sys)? else {
        println!(
            "   ℹ️  No BLS boot partition found; installed LTS without changing the boot default."
        );
        return Ok(None);
    };
    let directory = format!("{boot_path}/EFI/Linux");
    let output = format!("{directory}/{LTS_UKI_FILE_NAME}");
    boot_paths::validate_uki(&output, &[boot_path])?;
    boot_paths::check_directory(sys, &directory, true)?;
    // NVIDIA setup can rebuild all presets before finalize_lts_uki runs.
    // Check signing now, before adding a UKI to that build.
    if secure_boot::enabled_on_uefi(sys)? {
        secure_boot::check_signer(sys)?;
    }
    let uki_path = PathBuf::from(output);
    let preset_path = Path::new(LTS_PRESET_PATH);
    let preset = sys.read_file_to_string(preset_path)?;
    let updated_preset = set_default_uki(&preset, &uki_path)?;
    // The mount controls ownership and permissions on a FAT ESP. Leave
    // existing directory permissions alone on native filesystems too.
    sys.ensure_boot_directory(BootDirectory(&directory))?;
    boot_paths::check_directory(sys, &directory, false)?;
    sys.install_string_to_root_file(preset_path, &updated_preset, "644")?;

    Ok(Some(LtsUki {
        path: uki_path,
        entry_id: LTS_UKI_FILE_NAME.to_string(),
    }))
}

/// Builds, signs when necessary, validates, and then selects the LTS UKI.
pub fn finalize_lts_uki(
    sys: &(impl SystemProbe + UserCommands + BootManager),
    uki: &LtsUki,
) -> Result<(), std::io::Error> {
    println!("   🏗️  Building the LTS Unified Kernel Image...");
    rebuild(sys, Rebuild::Lts(uki))?;

    let entries = sys.boot_query(BootQuery::Entries)?;
    if !entries.contains(&uki.entry_id) {
        return Err(std::io::Error::other(format!(
            "LTS UKI was built but bootctl did not discover entry '{}'",
            uki.entry_id
        )));
    }
    sys.set_lts_default()?;
    println!(
        "   ✅ LTS is now the default boot entry; mainline remains available in the boot menu."
    );
    Ok(())
}

/// A normal refresh follows all installed presets, independent of kernel policy.
/// Only first-time LTS boot entry setup requests a single preset.
enum Rebuild<'a> {
    All,
    Lts(&'a LtsUki),
}

/// Only a conventional build without snapshots can require a second pass.
#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryState {
    Unmodified,
    Restored,
    RebuildRequired,
    RecoveryFailed,
}

#[derive(Debug)]
pub struct RebuildError {
    pub recovery: RecoveryState,
    error: std::io::Error,
}

impl RebuildError {
    fn preflight(error: std::io::Error) -> Self {
        Self {
            recovery: RecoveryState::Unmodified,
            error,
        }
    }
}

impl std::fmt::Display for RebuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl From<RebuildError> for std::io::Error {
    fn from(failure: RebuildError) -> Self {
        failure.error
    }
}

/// Check before writing driver settings. Rebuild checks again in case a
/// preset changes while the installer is waiting for authentication.
pub fn check_rebuild_destinations(sys: &(impl SystemProbe + BootManager)) -> std::io::Result<()> {
    secure_boot::targets(sys, &Rebuild::All).map(|_| ())
}

pub fn rebuild_all(
    sys: &(impl SystemProbe + UserCommands + BootManager),
) -> Result<(), RebuildError> {
    rebuild(sys, Rebuild::All)
}

fn rebuild(
    sys: &(impl SystemProbe + UserCommands + BootManager),
    scope: Rebuild<'_>,
) -> Result<(), RebuildError> {
    if !inputs::manages_boot(sys) {
        return Err(RebuildError::preflight(std::io::Error::other(
            "Cannot confirm systemd-boot and mkinitcpio. Rebuild boot images manually.",
        )));
    }
    let build = || {
        sys.rebuild_initramfs(match scope {
            Rebuild::All => Presets::All,
            Rebuild::Lts(_) => Presets::Lts,
        })
    };
    // A driver or hook change can trigger a rebuild without a cmdline edit.
    // Recheck destinations here, even if no signatures are needed.
    let signing = secure_boot::enabled(sys).map_err(RebuildError::preflight)?;
    let images = secure_boot::targets(sys, &scope).map_err(RebuildError::preflight)?;
    if signing && images.values().any(|kind| *kind == secure_boot::Image::Uki) {
        return secure_boot::rebuild_signed(sys, &images, build);
    }
    build().map_err(|error| RebuildError {
        recovery: RecoveryState::RebuildRequired,
        error,
    })
}

fn set_default_uki(preset: &str, uki_path: &Path) -> Result<String, std::io::Error> {
    let uki_path = uki_path
        .to_str()
        .ok_or_else(|| std::io::Error::other("LTS UKI path is not valid UTF-8"))?;
    let mut found = false;
    let mut lines = Vec::new();
    for line in preset.lines() {
        if line.trim_start().starts_with("default_uki=") {
            if found {
                continue;
            }
            lines.push(format!("default_uki=\"{uki_path}\""));
            found = true;
        } else {
            lines.push(line.to_string());
        }
    }
    if !found {
        if !lines.is_empty() && !lines.last().is_some_and(|line| line.is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("default_uki=\"{uki_path}\""));
    }
    Ok(lines.join("\n") + "\n")
}

#[cfg(test)]
pub(crate) fn mock_firmware(env: &crate::mock_env::MockEnv, value: u8) {
    env.fs.borrow_mut().insert(
        secure_boot::SECURE_BOOT_VAR.into(),
        String::from_utf8(vec![6, 0, 0, 0, value]).unwrap(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::{MockEnv, Operation as Op};
    use std::io::ErrorKind;

    fn mock_boot_path(env: &MockEnv, option: Discovery, root: &str) {
        env.discover(Discovery::Installed, "yes\n");
        env.discover(option, root);
        let dir = format!("{root}/EFI/Linux");
        env.mock_boot(
            BootQuery::Canonical {
                dir: root.into(),
                may_create: false,
            },
            root,
        );
        for may_create in [false, true] {
            env.mock_boot(
                BootQuery::Canonical {
                    dir: dir.clone(),
                    may_create,
                },
                &dir,
            );
        }
    }

    fn secure_env() -> MockEnv {
        let mut env = MockEnv::with_systemd_boot();
        mock_firmware(&env, 1);
        mock_boot_path(&env, Discovery::BootPath, "/boot");
        mock_boot_path(&env, Discovery::EspPath, "/efi");
        env.available_commands
            .extend(["bootctl".into(), "sbctl".into()]);
        env.mock_boot(BootQuery::SignerState, r#"{"installed":true}"#);
        env
    }

    fn mock_uki(env: &MockEnv, kernel: &str, image: &str) {
        env.fs.borrow_mut().insert(
            format!("/etc/mkinitcpio.d/{kernel}.preset"),
            format!(
                "ALL_kver=/boot/vmlinuz-{kernel}\nPRESETS=('default')\ndefault_uki=\"{image}\"\n"
            ),
        );
        mock_image(env, image, "f");
        env.mock_boot(BootQuery::Identify(image.into()), "uki\n");
        env.mock_boot(
            BootQuery::Verify(image.into()),
            &serde_json::json!([{"file_name":image, "is_signed":1}]).to_string(),
        );
    }

    fn mock_image(env: &MockEnv, image: &str, kind: &str) {
        env.mock_boot(BootQuery::ImageKind(image.into()), kind);
    }

    fn mock_output(env: &MockEnv, command: &str, args: &[&str], output: &str) {
        env.mock_output(command, args, output);
    }

    #[test]
    fn lts_profile_keeps_modules_for_the_mainline_fallback() {
        assert!(modern_nvidia_packages(KernelFlavor::Lts).contains(&"nvidia-open"));
        assert!(modern_nvidia_packages(KernelFlavor::Lts).contains(&"nvidia-open-lts"));
    }

    #[test]
    fn preset_uses_one_discovered_uki_path() {
        let preset = "ALL_kver=\"/boot/vmlinuz-linux-lts\"\ndefault_uki=\"/efi/EFI/Linux/old.efi\"\ndefault_uki=\"/efi/EFI/Linux/duplicate.efi\"\n";
        let updated =
            set_default_uki(preset, Path::new("/boot/EFI/Linux/genoa-linux-lts.efi")).unwrap();
        assert_eq!(updated.matches("default_uki=").count(), 1);
        assert!(updated.contains("/boot/EFI/Linux/genoa-linux-lts.efi"));
    }

    #[test]
    fn reads_only_known_kernel_policy_values() {
        let env = MockEnv::default();
        env.fs
            .borrow_mut()
            .insert(POLICY_PATH.into(), "lts\n".into());
        assert_eq!(read_kernel_flavor(&env), Some(KernelFlavor::Lts));
        env.fs
            .borrow_mut()
            .insert(POLICY_PATH.into(), "invalid\n".into());
        assert_eq!(read_kernel_flavor(&env), None);
    }

    #[test]
    fn prepares_lts_uki_at_the_discovered_boot_path() {
        let mut env = MockEnv::with_systemd_boot();
        env.available_commands.insert("bootctl".to_string());
        env.fs.borrow_mut().insert(
            LTS_PRESET_PATH.to_string(),
            "ALL_kver=\"/boot/vmlinuz-linux-lts\"\ndefault_image=\"/boot/initramfs-linux-lts.img\"\n"
                .to_string(),
        );
        mock_boot_path(&env, Discovery::BootPath, "/boot");

        let uki = prepare_lts_uki(&env).unwrap().expect("BLS UKI expected");

        let dir = "/boot/EFI/Linux";
        assert!(
            env.operations
                .borrow()
                .contains(&Op::CreateBootDirectory(dir.into()))
        );
        assert!(
            !env.operations
                .borrow()
                .contains(&Op::CreateRootDirectory(dir.into()))
        );
        assert_eq!(
            uki.path,
            PathBuf::from("/boot/EFI/Linux/genoa-linux-lts.efi")
        );
        assert!(env.fs.borrow().get(LTS_PRESET_PATH).is_some_and(|preset| {
            preset.contains("default_uki=\"/boot/EFI/Linux/genoa-linux-lts.efi\"")
        }));
        assert!(
            env.operations
                .borrow()
                .contains(&crate::mock_env::Operation::packages(
                    PackageAction::Install,
                    LTS_KERNEL_PACKAGES
                ))
        );
    }

    #[test]
    fn new_lts_uki_gets_defaults_alongside_conventional_kernels() {
        let mut env = MockEnv::with_systemd_boot();
        env.available_commands.insert("bootctl".into());
        mock_boot_path(&env, Discovery::BootPath, "/boot");
        let mut files = env.fs.borrow_mut();
        files.insert(LTS_PRESET_PATH.into(), concat!(
            "ALL_kver=/boot/vmlinuz-linux-lts\nPRESETS=('default' 'fallback')\n",
            "default_image=/boot/initramfs-linux-lts.img\n",
            "fallback_image=/boot/initramfs-linux-lts-fallback.img\nfallback_options='-S autodetect'\n"
        ).into());
        files.insert("/etc/mkinitcpio.d/linux.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default)\ndefault_image=/boot/initramfs-linux.img\n".into());
        files.insert("/etc/mkinitcpio.conf".into(), "MODULES=()\n".into());
        files.insert(inputs::CMDLINE.into(), "rw\n".into());
        files.insert("/proc/cmdline".into(), "rw\n".into());
        drop(files);

        prepare_lts_uki(&env).unwrap().unwrap();
        assert_eq!(
            inputs::uki_default_images(&env).unwrap(),
            ["/boot/EFI/Linux/genoa-linux-lts.efi"]
        );
        crate::graphics::apply_nvidia_configs(&crate::graphics::NvidiaArch::Modern, &env).unwrap();
        crate::session::configure_quiet_boot(&env).unwrap();
        let args = env.fs.borrow()[inputs::CMDLINE].clone();
        for flag in [
            "quiet",
            "loglevel=3",
            "nvidia-drm.modeset=1",
            "nvidia.NVreg_PreserveVideoMemoryAllocations=1",
        ] {
            assert!(args.split_whitespace().any(|arg| arg == flag), "{flag}");
        }

        // The machine is still running the conventional kernel.
        env.operations.borrow_mut().clear();
        crate::session::configure_quiet_boot(&env).unwrap();
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn bios_skips_lts_and_bootctl() {
        let mut env = MockEnv::with_mkinitcpio();
        env.available_commands.insert("bootctl".into());
        env.discovery.borrow_mut().insert(
            Discovery::Installed,
            Err(ErrorKind::PermissionDenied.into()),
        );

        assert!(prepare_lts_uki(&env).unwrap().is_none());
        assert!(rebuild_all(&env).is_err());
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn missing_or_unconfigured_signer_leaves_lts_preset_rebuildable() {
        let original = "ALL_kver=/boot/vmlinuz-linux-lts\nPRESETS=(default)\ndefault_image=/boot/initramfs-linux-lts.img\n";
        for has_sbctl in [false, true] {
            let mut env = secure_env();
            env.fs
                .borrow_mut()
                .insert(LTS_PRESET_PATH.into(), original.into());
            env.installed_packages
                .extend(LTS_KERNEL_PACKAGES.iter().copied().map(String::from));
            let reason = if has_sbctl {
                env.mock_boot(BootQuery::SignerState, r#"{"installed":false}"#);
                "sbctl is not configured"
            } else {
                env.available_commands.remove("sbctl");
                "sbctl is unavailable"
            };

            let err = prepare_lts_uki(&env).unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
            assert_eq!(env.fs.borrow()[LTS_PRESET_PATH], original);
            assert!(env.operations.borrow().is_empty());
            rebuild_all(&env).unwrap();
            assert_eq!(env.operations.borrow()[0], Op::RebuildAll);
        }
    }

    #[test]
    fn lts_finalization_rechecks_the_signer_after_preparation() {
        let mut env = secure_env();
        mock_uki(&env, "linux-lts", "/boot/EFI/Linux/old.efi");
        let uki = prepare_lts_uki(&env).unwrap().unwrap();
        env.available_commands.remove("sbctl");
        env.operations.borrow_mut().clear();
        let err = finalize_lts_uki(&env, &uki).unwrap_err();
        assert!(err.to_string().contains("sbctl is unavailable"), "{err}");
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn absent_secure_boot_variable_allows_rebuild_only_on_mounted_efivarfs() {
        let mut env = MockEnv::with_conventional_image();
        env.fs.borrow_mut().remove(secure_boot::SECURE_BOOT_VAR);
        let vars = "/sys/firmware/efi/efivars";
        env.fs.borrow_mut().dir("/sys/firmware/efi".into());
        env.fs.borrow_mut().dir(vars.into());
        let args = ["-nro", "FSTYPE", "-M", vars];
        assert_eq!(
            rebuild_all(&env).unwrap_err().recovery,
            RecoveryState::Unmodified
        );
        mock_output(&env, "findmnt", &args, "sysfs\n");
        assert_eq!(
            rebuild_all(&env).unwrap_err().recovery,
            RecoveryState::Unmodified
        );

        mock_output(&env, "findmnt", &args, "efivarfs\n");
        env.unreadable_files.insert(vars.into());
        assert_eq!(
            rebuild_all(&env).unwrap_err().error.kind(),
            ErrorKind::PermissionDenied
        );
        assert!(env.operations.borrow().is_empty());

        env.unreadable_files.remove(vars);
        rebuild_all(&env).unwrap();
        assert_eq!(env.operations.borrow()[0], Op::RebuildAll);
    }

    #[test]
    fn firmware_access_errors_stop_preset_edits_and_rebuilds() {
        for path in ["/sys/firmware/efi", secure_boot::SECURE_BOOT_VAR] {
            let mut env = secure_env();
            env.installed_packages
                .extend(LTS_KERNEL_PACKAGES.iter().copied().map(String::from));
            mock_uki(&env, "linux-lts", "/boot/EFI/Linux/current.efi");
            let original = env.fs.borrow()[LTS_PRESET_PATH].clone();
            env.unreadable_files.insert(path.into());
            assert_eq!(
                prepare_lts_uki(&env).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(env.fs.borrow()[LTS_PRESET_PATH], original);
            let err = rebuild_all(&env).unwrap_err();
            assert_eq!(err.recovery, RecoveryState::Unmodified);
            assert_eq!(err.error.kind(), ErrorKind::PermissionDenied);
            assert!(env.operations.borrow().is_empty());
        }
    }

    #[test]
    fn malformed_secure_boot_values_stop_before_build() {
        let env = MockEnv::with_systemd_boot();
        for value in ["", "\x06\0\0\0", "\x06\0\0\0\x02", "\x06\0\0\0\0\0"] {
            env.fs
                .borrow_mut()
                .insert(secure_boot::SECURE_BOOT_VAR.into(), value.into());
            let err = rebuild_all(&env).unwrap_err();
            assert_eq!(err.error.kind(), ErrorKind::InvalidData);
            assert_eq!(err.recovery, RecoveryState::Unmodified);
        }
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn failed_bootctl_probes_never_silently_skip_lts_setup() {
        for option in [Discovery::Installed, Discovery::BootPath] {
            let env = secure_env();
            env.discovery
                .borrow_mut()
                .insert(option, Err(ErrorKind::PermissionDenied.into()));
            assert_eq!(
                prepare_lts_uki(&env).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
        let env = secure_env();
        env.discovery
            .borrow_mut()
            .insert(Discovery::BootPath, Ok(None));
        assert!(prepare_lts_uki(&env).unwrap().is_none());
    }

    #[test]
    fn missing_bootctl_stops_uki_preflight_before_discovery() {
        let mut env = secure_env();
        mock_uki(&env, "linux", "/boot/EFI/Linux/main.efi");
        env.available_commands.remove("bootctl");
        let error = rebuild_all(&env).unwrap_err();
        assert!(error.to_string().contains("requires /usr/bin/bootctl"));
        assert_eq!(error.recovery, RecoveryState::Unmodified);
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn separate_and_custom_mounts_are_discovered_without_guessing() {
        let env = secure_env();
        mock_boot_path(&env, Discovery::BootPath, "/xbootldr");
        mock_boot_path(&env, Discovery::EspPath, "/esp");
        mock_uki(&env, "linux", "/esp/EFI/Linux/main.efi");
        mock_uki(&env, "linux-zen", "/xbootldr/EFI/Linux/zen.efi");
        rebuild_all(&env).unwrap();
        mock_uki(&env, "linux-lts", "/boot/EFI/Linux/stale.efi");
        assert!(rebuild_all(&env).is_err());
    }

    #[test]
    fn esp_alone_is_sufficient_but_unknown_mounts_are_rejected() {
        let env = secure_env();
        mock_uki(&env, "linux", "/efi/EFI/Linux/direct.efi");
        env.discovery
            .borrow_mut()
            .insert(Discovery::BootPath, Ok(None));
        rebuild_all(&env).unwrap();
        env.discovery
            .borrow_mut()
            .insert(Discovery::EspPath, Ok(None));
        assert!(rebuild_all(&env).is_err());
    }

    #[test]
    fn symlinked_parent_prevents_preset_edits_and_rebuilds() {
        let env = secure_env();
        mock_uki(&env, "linux-lts", "/boot/EFI/Linux/current.efi");
        let original = env.fs.borrow()[LTS_PRESET_PATH].clone();
        for may_create in [true, false] {
            env.mock_boot(
                BootQuery::Canonical {
                    dir: "/boot/EFI/Linux".into(),
                    may_create,
                },
                "/other/location",
            );
        }
        assert!(prepare_lts_uki(&env).is_err());
        assert_eq!(env.fs.borrow()[LTS_PRESET_PATH], original);
        assert!(rebuild_all(&env).is_err());
        assert!(!env.operations.borrow().contains(&Op::RebuildAll));
    }

    #[test]
    fn selects_lts_only_after_bootctl_discovers_it() {
        let mut env = MockEnv::with_systemd_boot();
        env.available_commands.insert("bootctl".to_string());
        mock_boot_path(&env, Discovery::BootPath, "/boot");
        mock_uki(&env, "linux-lts", "/boot/EFI/Linux/genoa-linux-lts.efi");
        env.mock_boot(BootQuery::Entries, "type: uki\nid: genoa-linux-lts.efi\n");
        let uki = LtsUki {
            path: PathBuf::from("/boot/EFI/Linux/genoa-linux-lts.efi"),
            entry_id: "genoa-linux-lts.efi".to_string(),
        };

        finalize_lts_uki(&env, &uki).unwrap();

        assert_eq!(
            *env.operations.borrow(),
            [Op::RebuildLts, Op::SetLtsDefault]
        );
    }

    #[test]
    fn secure_boot_signs_only_the_selected_preset() {
        let env = secure_env();
        mock_uki(&env, "linux-lts", "/boot/EFI/Linux/genoa-linux-lts.efi");
        mock_uki(&env, "linux", "/boot/EFI/Linux/arch-linux.efi");
        env.mock_boot(BootQuery::Entries, "id: genoa-linux-lts.efi\n");
        let uki = LtsUki {
            path: PathBuf::from("/boot/EFI/Linux/genoa-linux-lts.efi"),
            entry_id: "genoa-linux-lts.efi".to_string(),
        };

        finalize_lts_uki(&env, &uki).unwrap();

        let log = env.operations.borrow();
        let signed: Vec<_> = log
            .iter()
            .filter_map(|op| {
                if let Op::Sign(path) = op {
                    Some(path.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(signed, ["/boot/EFI/Linux/genoa-linux-lts.efi"]);
        assert!(!log.contains(&Op::Backup("/boot/EFI/Linux/arch-linux.efi".into())));
        assert_eq!(log.last(), Some(&Op::SetLtsDefault));
    }

    #[test]
    fn failed_lts_verification_never_changes_the_boot_default() {
        let env = secure_env();
        let path = "/boot/EFI/Linux/genoa-linux-lts.efi";
        mock_uki(&env, "linux-lts", path);
        env.mock_boot(BootQuery::Verify(path.into()), "[]");
        env.mock_boot(BootQuery::Entries, "id: genoa-linux-lts.efi\n");
        let uki = LtsUki {
            path: path.into(),
            entry_id: LTS_UKI_FILE_NAME.into(),
        };
        let error = finalize_lts_uki(&env, &uki).unwrap_err();
        assert!(error.to_string().contains("did not verify"));
        assert!(!env.operations.borrow().contains(&Op::SetLtsDefault));
    }

    #[test]
    fn all_presets_signs_active_ukis_across_kernel_flavors_without_changing_the_default() {
        let env = secure_env();
        let main = "/boot/EFI/Linux/arch-linux.efi";
        let lts = "/boot/EFI/Linux/arch-linux-lts.efi";
        let zen = "/efi/EFI/Linux/gaming.efi";
        let rescue = "/efi/EFI/Linux/rescue.efi";
        mock_uki(&env, "linux", main);
        mock_uki(&env, "linux-lts", lts);
        mock_uki(&env, "linux-zen", zen);
        mock_uki(&env, "linux-zen", rescue);
        let mut files = env.fs.borrow_mut();
        files.insert(POLICY_PATH.into(), "mainline\n".into());
        files
            .get_mut("/etc/mkinitcpio.d/linux.preset")
            .unwrap()
            .push_str("default_options=\"--splash /usr/share/systemd/bootctl/splash-arch.bmp\"\n");
        files.get_mut(LTS_PRESET_PATH).unwrap().push_str(
            "fallback_uki=/boot/EFI/Linux/inactive.efi\n# testing_uki=/boot/EFI/Linux/ignored.efi\n"
        );
        files.insert("/etc/mkinitcpio.d/linux-zen.preset".into(), format!(
            "ALL_kver='/boot/vmlinuz-linux-zen'\nPRESETS=('default' \"fallback\") # two images\ndefault_uki={zen}\nfallback_efi_image='{rescue}'\nfallback_options=\"-S autodetect\"\n"
        ));
        drop(files);
        rebuild_all(&env).unwrap();
        let log = env.operations.borrow();
        assert_eq!(log.iter().filter(|op| matches!(op, Op::Sign(_))).count(), 4);
        for path in [main, lts, zen, rescue] {
            assert!(log.contains(&Op::Sign(path.into())));
        }
        assert!(!log.contains(&Op::SetLtsDefault));
        assert_eq!(read_kernel_flavor(&env), Some(KernelFlavor::Mainline));
    }

    #[test]
    fn image_only_builds_do_not_need_a_signer() {
        for firmware in [0, 1] {
            let env = MockEnv::with_systemd_boot();
            mock_firmware(&env, firmware);
            env.fs.borrow_mut().insert("/etc/mkinitcpio.d/linux-zen.preset".into(),
                "PRESETS=(default)\nALL_kver=/boot/vmlinuz-linux-zen\ndefault_image=/boot/initramfs-linux-zen.img\n#default_uki=/efi/EFI/Linux/unused.efi\n".into());
            rebuild_all(&env).unwrap();
            assert_eq!(*env.operations.borrow(), [Op::RebuildAll]);
        }
    }

    #[test]
    fn missing_signer_or_unconfigured_keys_stop_before_build() {
        let mut env = secure_env();
        mock_uki(&env, "linux", "/boot/EFI/Linux/main.efi");
        env.available_commands.remove("sbctl");
        assert!(rebuild_all(&env).is_err());
        env.available_commands.insert("sbctl".into());
        env.mock_boot(BootQuery::SignerState, r#"{"installed":false}"#);
        assert!(rebuild_all(&env).is_err());
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn unsafe_or_computed_targets_stop_before_rebuilding() {
        for line in [
            "default_uki=\"/boot/EFI/Linux/$name.efi\"",
            "default_uki=/boot/EFI/Linux/../other.efi",
            "default_uki=/tmp/unknown.efi",
            "default_uki=/boot/EFI/Linux/foo.efi\ndefault_options='-U /tmp/other.efi'",
            "default_uki=/boot/EFI/Linux/foo.efi\ndefault_options='--help'",
            "default_uki=/boot/EFI/Linux/foo.efi\ndefault_uki=/boot/EFI/Linux/bar.efi",
            "source /tmp/other",
        ] {
            let env = secure_env();
            env.fs.borrow_mut().insert(
                LTS_PRESET_PATH.into(),
                format!("PRESETS=(default)\nALL_kver=/boot/vmlinuz-linux-lts\n{line}\n"),
            );
            assert!(rebuild_all(&env).is_err(), "{line}");
            assert!(env.operations.borrow().is_empty());
        }
    }

    #[test]
    fn verification_requires_positive_evidence_for_the_exact_output() {
        let path = "/boot/EFI/Linux/arch-linux.efi";
        for response in [
            "not JSON",
            "[]",
            "null",
            r#"[{"file_name":"/boot/EFI/Linux/arch-linux.efi","is_signed":0}]"#,
            r#"[{"file_name":"/boot/EFI/Linux/arch-linux.efi","is_signed":-1}]"#,
            r#"[{"file_name":"/boot/EFI/Linux/unrelated.efi","is_signed":1}]"#,
        ] {
            let env = secure_env();
            mock_uki(&env, "linux", path);
            env.mock_boot(BootQuery::Verify(path.into()), response);
            assert!(rebuild_all(&env).is_err(), "{response}");
            assert!(env.operations.borrow().contains(&Op::Restore(path.into())));
        }
    }

    #[test]
    fn signing_failure_restores_all_previous_images_and_keeps_nvidia_pending() {
        use crate::graphics::{NvidiaArch, apply_nvidia_configs};
        let env = secure_env();
        let main = "/boot/EFI/Linux/arch-linux.efi";
        let zen = "/boot/EFI/Linux/zen.efi";
        mock_uki(&env, "linux", main);
        mock_uki(&env, "linux-zen", zen);
        env.fail_next(Op::Sign(zen.into()));
        let marker = Path::new("/etc/genoa/migrations/nvidia-initramfs.pending");
        assert!(apply_nvidia_configs(&NvidiaArch::Turing, &env).is_err());
        assert!(env.path_exists(marker));
        for path in [main, zen] {
            assert!(env.operations.borrow().contains(&Op::Restore(path.into())));
        }
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert!(!env.path_exists(marker));
    }

    #[test]
    fn hybrid_build_restores_initramfs_and_removes_only_new_outputs() {
        let env = secure_env();
        let first = "/boot/EFI/Linux/a.efi";
        let second = "/boot/EFI/Linux/b.efi";
        let initramfs = "/boot/initramfs-linux-lts.img";
        mock_uki(&env, "linux-lts", first);
        mock_uki(&env, "linux", second);
        env.fs
            .borrow_mut()
            .get_mut(LTS_PRESET_PATH)
            .unwrap()
            .push_str(&format!("default_image={initramfs}\n"));
        env.mock_boot(
            BootQuery::Canonical {
                dir: "/boot".into(),
                may_create: false,
            },
            "/boot",
        );
        mock_image(&env, initramfs, "f");
        mock_image(&env, first, "");
        mock_image(&env, second, "");
        env.mock_boot(BootQuery::Verify(second.into()), "[]");
        let outputs = secure_boot::targets(&env, &Rebuild::All).unwrap();
        let error = secure_boot::rebuild_signed(&env, &outputs, || {
            mock_image(&env, first, "f");
            mock_image(&env, second, "f");
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.recovery, RecoveryState::Restored);
        assert!(error.to_string().contains(second));
        let log = env.operations.borrow();
        for path in [first, second] {
            assert!(log.contains(&Op::RemoveNewImage(path.into())));
        }
        assert!(log.contains(&Op::Restore(initramfs.into())));
        assert!(!log.contains(&Op::Sign(initramfs.into())));
    }

    #[test]
    fn failed_build_removes_partial_output_but_never_a_replacement_symlink() {
        for kind in ["f", "l", ""] {
            let env = secure_env();
            let path = "/boot/EFI/Linux/new.efi";
            mock_uki(&env, "linux", path);
            mock_image(&env, path, "");
            let outputs = secure_boot::targets(&env, &Rebuild::All).unwrap();
            let error = secure_boot::rebuild_signed(&env, &outputs, || {
                mock_image(&env, path, kind);
                Err(std::io::Error::other("build failed"))
            })
            .unwrap_err();
            let removed = env
                .operations
                .borrow()
                .contains(&Op::RemoveNewImage(path.into()));
            assert_eq!(removed, kind == "f");
            assert_eq!(error.to_string().contains("Check new output"), kind == "l");
        }
    }

    #[test]
    fn quiet_boot_stops_writing_after_image_recovery_fails() {
        let env = secure_env();
        let path = "/boot/EFI/Linux/zen.efi";
        let backup = "/var/lib/genoa-boot-backups/genoa-zen.efi.00000000000000000000001234567890";
        mock_uki(&env, "linux-zen", path);
        env.fs
            .borrow_mut()
            .insert("/etc/kernel/cmdline".into(), "rw\n".into());
        env.mock_boot(BootQuery::Verify(path.into()), "[]");
        env.fail_next(Op::Restore(path.into()));
        let error = crate::session::configure_quiet_boot(&env).unwrap_err();
        assert!(error.to_string().contains(backup));
        assert_eq!(
            env.fs.borrow()["/etc/kernel/cmdline"],
            "rw quiet loglevel=3\n"
        );
        assert_eq!(
            env.operations.borrow().last(),
            Some(&Op::Restore(path.into()))
        );
    }

    #[test]
    fn migration_retries_only_unprotected_builds() {
        let original = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block filesystems fsck)\n";
        let path = "/boot/EFI/Linux/zen.efi";
        for (preflight, restore_fails) in [(true, false), (false, false), (false, true)] {
            let mut env = secure_env();
            mock_uki(&env, "linux-zen", path);
            env.available_commands.insert("mkinitcpio".into());
            env.fs
                .borrow_mut()
                .insert("/etc/mkinitcpio.conf".into(), original.into());
            for hook in ["systemd", "sd-vconsole"] {
                mock_output(&env, "mkinitcpio", &["-H", hook], "available");
            }
            if preflight {
                env.available_commands.remove("sbctl");
            }
            env.mock_boot(BootQuery::Verify(path.into()), "[]");
            if restore_fails {
                env.fail_next(Op::Restore(path.into()));
            }
            let error = crate::session::migrate_mkinitcpio_to_systemd_initramfs(&env)
                .unwrap_err()
                .to_string();
            let count = env
                .operations
                .borrow()
                .iter()
                .filter(|op| **op == Op::RebuildAll)
                .count();
            assert_eq!(count, usize::from(!preflight), "{error}");
            if restore_fails {
                assert!(error.contains("Automatic recovery stopped"));
                assert!(error.contains(
                    "/var/lib/genoa-boot-backups/genoa-zen.efi.00000000000000000000001234567890"
                ));
                assert_ne!(env.fs.borrow()["/etc/mkinitcpio.conf"], original);
            } else {
                assert_eq!(env.fs.borrow()["/etc/mkinitcpio.conf"], original);
                assert!(error.contains(if preflight {
                    "sbctl is unavailable"
                } else {
                    "Previous boot images restored"
                }));
            }
        }
    }

    #[test]
    fn unsigned_rebuilds_stop_before_an_unknown_or_missing_output() {
        let env = MockEnv::with_systemd_boot();
        assert_eq!(
            rebuild_all(&env).unwrap_err().recovery,
            RecoveryState::Unmodified
        );
        env.fs.borrow_mut().insert(
            LTS_PRESET_PATH.into(),
            "source /etc/custom-presets.sh\n".into(),
        );
        assert_eq!(
            rebuild_all(&env).unwrap_err().recovery,
            RecoveryState::Unmodified
        );
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn conventional_build_failure_needs_recovery() {
        for firmware in [0, 1] {
            let env = MockEnv::with_conventional_image();
            mock_firmware(&env, firmware);
            env.fail_next(Op::RebuildAll);
            assert_eq!(
                rebuild_all(&env).unwrap_err().recovery,
                RecoveryState::RebuildRequired
            );
        }
    }

    #[test]
    fn failed_backup_stops_before_mkinitcpio() {
        let env = secure_env();
        let image = "/boot/EFI/Linux/main.efi";
        mock_uki(&env, "linux", image);
        let backup = "/var/lib/genoa-boot-backups/genoa-main.efi.00000000000000000000001234567890";
        env.fail_next(Op::Backup(image.into()));
        assert!(rebuild_all(&env).is_err());
        let log = env.operations.borrow();
        assert!(!log.contains(&Op::DiscardBackup(backup.into())));
        assert!(!env.path_exists(Path::new(backup)));
        assert!(!log.contains(&Op::RebuildAll));
    }

    #[test]
    fn missing_or_non_uki_output_is_never_signed() {
        for kind in ["", "f"] {
            let env = secure_env();
            let image = "/boot/EFI/Linux/main.efi";
            mock_uki(&env, "linux", image);
            env.mock_boot(BootQuery::Identify(image.into()), "pe\n");
            mock_image(&env, image, kind);
            let error = rebuild_all(&env).unwrap_err().to_string();
            assert!(error.contains(if kind.is_empty() {
                "did not produce"
            } else {
                "Refusing to sign"
            }));
            assert!(
                !env.operations
                    .borrow()
                    .iter()
                    .any(|op| matches!(op, Op::Sign(_)))
            );
        }
    }

    #[test]
    fn failed_build_keeps_the_backup_if_restore_also_fails() {
        let env = secure_env();
        let path = "/boot/EFI/Linux/zen.efi";
        let backup = "/var/lib/genoa-boot-backups/genoa-zen.efi.00000000000000000000001234567890";
        mock_uki(&env, "linux-zen", path);
        env.fail_next(Op::RebuildAll);
        env.fail_next(Op::Restore(path.into()));
        let error = rebuild_all(&env).unwrap_err().to_string();
        assert!(env.path_exists(Path::new(backup)));
        assert_eq!(
            env.read_file_bytes(Path::new(backup)).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(error.contains(backup));
        assert!(
            !env.operations
                .borrow()
                .contains(&Op::DiscardBackup(backup.into()))
        );
    }
}
