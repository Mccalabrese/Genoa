//! Only a fresh install can pause for a driver reboot. A refresh must finish
//! the whole release before the updater can mark it active.
use crate::graphics::{
    DriverSetup, GpuVendor, confirm_turing, detect_gpu, finish_turing_rebuild, plan_nvidia,
};
use crate::kernel::{self, KernelFlavor};
use crate::traits::CmdExecutor;
use crate::update::install_pacman_packages;
use std::fs;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::Path;

const AMD_PACKAGES: &[&str] = &["vulkan-radeon", "libva-mesa-driver", "xf86-video-amdgpu"];
const CHECKPOINT: &str = ".cache/rust_installer_drivers_done";
const CHECKPOINT_PREFIX: &str = "genoa-drivers-v1 ";
const LEGACY_CHECKPOINT: &str = "Drivers installed successfully.\n";
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

pub fn prepare_install(
    sys: &impl CmdExecutor,
    home: &Path,
    flavor: KernelFlavor,
) -> Result<DriverSetup> {
    prepare_install_with(sys, home, flavor, confirm_turing)
}

fn prepare_install_with(
    sys: &impl CmdExecutor,
    home: &Path,
    flavor: KernelFlavor,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<DriverSetup> {
    let checkpoint = read_checkpoint(home)?;
    if let Some(saved) = &checkpoint
        && saved != LEGACY_CHECKPOINT
    {
        if *saved == current_checkpoint(sys)? {
            println!("   ℹ️  Driver setup is complete. This machine hasn't restarted yet.");
            return Ok(DriverSetup::RebootRequired);
        }
        // This checkpoint is saved after LTS setup. The session pass still
        // rechecks the hardware and finishes any root-owned migration.
        println!("   ✅ Resuming installation after driver setup.");
        return Ok(DriverSetup::Ready);
    }

    let manage_boot = kernel::inputs::manages_boot(sys);
    let gpu = detect_gpu(sys);
    let nvidia = if checkpoint.is_none() {
        plan_nvidia(sys, &gpu, manage_boot, confirm)?
    } else {
        None
    };
    let lts = if manage_boot && flavor == KernelFlavor::Lts {
        kernel::prepare_lts_uki(sys)?
    } else {
        None
    };

    let mut result = DriverSetup::Ready;
    if let Some(plan) = nvidia {
        result = plan.apply(sys, flavor)?;
    } else if checkpoint.is_none() && gpu == GpuVendor::Amd {
        install_pacman_packages(sys, AMD_PACKAGES)?;
    }
    let turing_rebuilt = result == DriverSetup::RebootRequired;
    if checkpoint.is_none()
        && manage_boot
        && matches!(gpu, GpuVendor::Amd | GpuVendor::Nvidia(_))
        && (sys.get_env_var("WAYLAND_DISPLAY").is_some() || sys.get_env_var("DISPLAY").is_some())
    {
        result = DriverSetup::RebootRequired;
    }

    if let Some(uki) = lts {
        kernel::finalize_lts_uki(sys, &uki)?;
    }
    if result == DriverSetup::RebootRequired {
        save_checkpoint(home, &current_checkpoint(sys)?).map_err(|error| {
            Error::other(format!("Could not save the driver checkpoint. {error}"))
        })?;
        if turing_rebuilt {
            finish_turing_rebuild(sys)?;
        }
        println!("   ✅ Driver checkpoint saved.");
    }
    Ok(result)
}

/// Recheck NVIDIA on the second pass and on existing installations, including
/// machines that used installers which rebooted before applying NVIDIA settings.
pub fn configure_session_drivers(
    flavor: KernelFlavor,
    sys: &impl CmdExecutor,
    update_only: bool,
) -> Result<bool> {
    let gpu = detect_gpu(sys);
    let managed = kernel::inputs::manages_boot(sys);
    let Some(plan) = plan_nvidia(sys, &gpu, managed, confirm_turing)? else {
        if update_only && gpu == GpuVendor::Amd {
            // Manual reruns used to check these packages in the first pass.
            install_pacman_packages(sys, AMD_PACKAGES)?;
        }
        return Ok(false);
    };
    if plan.apply(sys, flavor)? == DriverSetup::RebootRequired {
        // Also handles an interruption between saving a checkpoint and
        // removing the root marker. Never trust a user file to clear it.
        finish_turing_rebuild(sys)?;
        println!("   ⚠️  Reboot after the update finishes to load the new NVIDIA driver.");
    }
    Ok(true)
}

fn current_checkpoint(sys: &impl CmdExecutor) -> Result<String> {
    let boot = sys.read_file_to_string(Path::new(BOOT_ID))?;
    let boot = boot.trim();
    if !valid_boot_id(boot) {
        return Err(Error::other("Could not identify the current boot"));
    }
    Ok(format!("{CHECKPOINT_PREFIX}{boot}\n"))
}

fn valid_boot_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn read_checkpoint(home: &Path) -> Result<Option<String>> {
    let path = home.join(CHECKPOINT);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // Only read files the size of one of the two known records.
    let size = metadata.len();
    if metadata.is_file()
        && (size == LEGACY_CHECKPOINT.len() as u64 || size == CHECKPOINT_PREFIX.len() as u64 + 37)
    {
        match fs::read_to_string(&path) {
            Ok(saved)
                if saved == LEGACY_CHECKPOINT
                    || saved
                        .strip_prefix(CHECKPOINT_PREFIX)
                        .and_then(|s| s.strip_suffix('\n'))
                        .is_some_and(valid_boot_id) =>
            {
                return Ok(Some(saved));
            }
            Err(error) if error.kind() != ErrorKind::InvalidData => return Err(error),
            _ => {}
        }
    }
    Err(Error::other(format!(
        "Unexpected checkpoint at {}. Leaving it untouched.",
        path.display()
    )))
}

fn save_checkpoint(home: &Path, content: &str) -> Result<()> {
    let cache = home.join(".cache");
    fs::create_dir_all(&cache)?;
    let mut temp = tempfile::NamedTempFile::new_in(&cache)?;
    temp.write_all(content.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(home.join(CHECKPOINT))
        .map_err(|e| e.error)?;
    fs::File::open(cache)?.sync_all()
}

pub fn clear_checkpoint(sys: &impl CmdExecutor, home: &Path) -> Result<()> {
    if let Some(saved) = read_checkpoint(home)?
        && (saved == LEGACY_CHECKPOINT || saved != current_checkpoint(sys)?)
    {
        fs::remove_file(home.join(CHECKPOINT))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const FIRST_BOOT: &str = "de8b5890-5915-438a-90a0-0242c8bf841a";
    const NEXT_BOOT: &str = "007daf5d-456f-4d05-8a33-2cff0e11f060";

    // Resume immediately after the AUR transaction, without running Yay or sudo.
    fn turing() -> MockEnv {
        let mut env = MockEnv::with_conventional_image();
        env.installed_packages.insert("nvidia-580xx-dkms".into());
        let mut files = env.mock_files.borrow_mut();
        for (path, value) in [
            (BOOT_ID, FIRST_BOOT),
            ("/sys/bus/pci/devices/0000:01:00.0/class", "0x030200"),
            ("/sys/bus/pci/devices/0000:01:00.0/vendor", "0x10de"),
            ("/sys/bus/pci/devices/0000:01:00.0/device", "0x1f06"),
            ("/etc/pacman.conf", "[options]\n"),
            (
                "/etc/genoa/migrations/nvidia-initramfs.pending",
                "turing-driver-v1\n",
            ),
        ] {
            files.insert(path.into(), value.into());
        }
        drop(files);
        env
    }

    fn with_lts_entry(env: &mut MockEnv) {
        env.available_commands
            .extend(["bootctl".into(), "/usr/bin/bootctl".into()]);
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux-lts.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux-lts\nPRESETS=(default)\n".into(),
        );
        let dir = "/boot/EFI/Linux";
        for (args, output) in [
            (vec!["bootctl", "is-installed"], "yes"),
            (vec!["bootctl", "--print-boot-path"], "/boot"),
            (vec!["/usr/bin/realpath", "-e", "--", "/boot"], "/boot"),
            (vec!["/usr/bin/realpath", "-e", "--", dir], dir),
            (vec!["/usr/bin/realpath", "-m", "--", dir], dir),
            (vec!["bootctl", "list"], "genoa-linux-lts.efi"),
        ] {
            env.command_outputs.borrow_mut().insert(
                ("sudo".into(), args.into_iter().map(String::from).collect()),
                output.into(),
            );
        }
    }

    #[test]
    fn turing_finishes_boot_work_and_waits_for_one_actual_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut env = turing();
        with_lts_entry(&mut env);
        env.env_vars
            .insert("WAYLAND_DISPLAY".into(), "wayland-1".into());
        let prepare = || prepare_install(&env, home, KernelFlavor::Lts).unwrap();
        assert_eq!(prepare(), DriverSetup::RebootRequired);
        let marker = home.join(CHECKPOINT);
        assert_eq!(
            fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            env.mock_files.borrow()["/etc/modprobe.d/nvidia.conf"]
                .contains("NVreg_EnableGpuFirmware=0")
        );
        assert!(
            env.cmd_log
                .borrow()
                .iter()
                .any(|(_, args)| args == &["bootctl", "set-default", "genoa-linux-lts.efi"])
        );
        env.cmd_log.borrow_mut().clear();
        assert_eq!(prepare(), DriverSetup::RebootRequired);
        assert!(env.cmd_log.borrow().is_empty());
        env.mock_files
            .borrow_mut()
            .insert(BOOT_ID.into(), NEXT_BOOT.into());
        assert_eq!(prepare(), DriverSetup::Ready);
        assert!(env.cmd_log.borrow().is_empty());
        assert!(marker.exists());
        clear_checkpoint(&env, home).unwrap();
        assert!(!marker.exists());
    }

    #[test]
    fn declining_turing_leaves_the_lts_preset_and_packages_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = turing();
        with_lts_entry(&mut env);
        env.installed_packages.clear();
        env.mock_files
            .borrow_mut()
            .remove("/etc/genoa/migrations/nvidia-initramfs.pending");
        let original = env.mock_files.borrow().clone();
        let error =
            prepare_install_with(&env, dir.path(), KernelFlavor::Lts, |_| false).unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert_eq!(*env.mock_files.borrow(), original);
        assert!(env.cmd_log.borrow().is_empty());
        assert!(!dir.path().join(CHECKPOINT).exists());
    }

    #[test]
    fn modern_nvidia_sees_the_new_lts_uki_before_applying_boot_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = MockEnv::with_conventional_image();
        with_lts_entry(&mut env);
        let mut files = env.mock_files.borrow_mut();
        for (path, contents) in [
            ("/sys/bus/pci/devices/0000:01:00.0/class", "0x030200"),
            ("/sys/bus/pci/devices/0000:01:00.0/vendor", "0x10de"),
            ("/sys/bus/pci/devices/0000:01:00.0/device", "0x2db8"),
            ("/etc/mkinitcpio.conf", "MODULES=()\n"),
            (kernel::inputs::CMDLINE, "rw\n"),
        ] {
            files.insert(path.into(), contents.into());
        }
        drop(files);
        prepare_install_with(&env, dir.path(), KernelFlavor::Lts, |_| {
            panic!("unexpected Turing prompt")
        })
        .unwrap();
        assert!(
            env.mock_files.borrow()[kernel::inputs::CMDLINE]
                .contains("nvidia.NVreg_PreserveVideoMemoryAllocations=1")
        );
    }

    #[test]
    fn legacy_checkpoint_still_finishes_lts_setup() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = MockEnv::with_conventional_image();
        with_lts_entry(&mut env);
        save_checkpoint(dir.path(), LEGACY_CHECKPOINT).unwrap();
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Lts).unwrap(),
            DriverSetup::Ready
        );
        assert!(
            env.cmd_log
                .borrow()
                .iter()
                .any(|(_, args)| args == &["bootctl", "set-default", "genoa-linux-lts.efi"])
        );
    }

    #[test]
    fn failed_lts_selection_keeps_the_tty_reboot_required_on_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = turing();
        with_lts_entry(&mut env);
        env.failing_commands.borrow_mut().insert((
            "sudo".into(),
            vec![
                "bootctl".into(),
                "set-default".into(),
                "genoa-linux-lts.efi".into(),
            ],
        ));
        assert!(prepare_install(&env, dir.path(), KernelFlavor::Lts).is_err());
        assert!(!dir.path().join(CHECKPOINT).exists());
        env.failing_commands.borrow_mut().clear();
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Lts).unwrap(),
            DriverSetup::RebootRequired
        );
        assert!(dir.path().join(CHECKPOINT).exists());
    }

    #[test]
    fn interrupted_checkpoint_handoff_replays_boot_work_without_a_second_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let env = turing();
        let pending = "/etc/genoa/migrations/nvidia-initramfs.pending";
        env.failing_commands.borrow_mut().insert((
            "sudo".into(),
            ["/usr/bin/rm", "--", pending].map(str::to_owned).to_vec(),
        ));
        let prepare = || prepare_install(&env, dir.path(), KernelFlavor::Mainline);
        assert!(prepare().is_err());
        assert!(dir.path().join(CHECKPOINT).exists());
        env.failing_commands.borrow_mut().clear();
        assert_eq!(prepare().unwrap(), DriverSetup::RebootRequired);
        env.mock_files
            .borrow_mut()
            .insert(BOOT_ID.into(), NEXT_BOOT.into());
        assert_eq!(prepare().unwrap(), DriverSetup::Ready);
        configure_session_drivers(KernelFlavor::Mainline, &env, false).unwrap();
        assert!(!env.mock_files.borrow().contains_key(pending));
    }

    #[test]
    fn cleanup_preserves_current_and_unverifiable_boot_ids() {
        let dir = tempfile::tempdir().unwrap();
        let env = turing();
        save_checkpoint(dir.path(), &current_checkpoint(&env).unwrap()).unwrap();
        clear_checkpoint(&env, dir.path()).unwrap();
        env.mock_files.borrow_mut().remove(BOOT_ID);
        assert!(clear_checkpoint(&env, dir.path()).is_err());
        assert!(dir.path().join(CHECKPOINT).exists());
        env.mock_files
            .borrow_mut()
            .insert(BOOT_ID.into(), NEXT_BOOT.into());
        clear_checkpoint(&env, dir.path()).unwrap();
        assert!(!dir.path().join(CHECKPOINT).exists());
    }

    #[test]
    fn missing_boot_id_after_driver_install_keeps_tty_reboot_pending() {
        let dir = tempfile::tempdir().unwrap();
        let env = turing();
        env.mock_files.borrow_mut().remove(BOOT_ID);
        let prepare = || prepare_install(&env, dir.path(), KernelFlavor::Mainline);
        assert!(prepare().is_err());
        env.mock_files
            .borrow_mut()
            .insert(BOOT_ID.into(), FIRST_BOOT.into());
        assert_eq!(prepare().unwrap(), DriverSetup::RebootRequired);
    }

    #[test]
    fn turing_refresh_rebuilds_without_rebooting_or_selecting_a_kernel() {
        let env = turing();
        assert!(configure_session_drivers(KernelFlavor::Mainline, &env, false).unwrap());
        let commands = env.cmd_log.borrow();
        assert!(
            commands
                .iter()
                .any(|(_, args)| args == &["mkinitcpio", "-P"])
        );
        assert!(
            !env.mock_files
                .borrow()
                .contains_key("/etc/genoa/migrations/nvidia-initramfs.pending")
        );
        assert!(!commands.iter().any(|(_, args)| {
            args.iter()
                .any(|a| matches!(a.as_str(), "reboot" | "set-default"))
        }));
    }

    #[test]
    fn grub_blocks_pending_turing_work_but_leaves_a_clean_install_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = turing();
        env.env_vars.insert("DISPLAY".into(), ":0".into());
        env.mock_output(
            "/usr/bin/sudo",
            kernel::inputs::GRUB_LOCATIONS,
            "/boot/grub:d",
        );
        env.mock_output(
            "/usr/bin/sudo",
            kernel::inputs::GRUB_MENU,
            "/boot/grub/grub.cfg",
        );
        crate::graphics::create_sway_hybrid_script(&env).unwrap();
        env.cmd_log.borrow_mut().clear();
        let pending = env.mock_files.borrow().clone();
        assert!(prepare_install(&env, dir.path(), KernelFlavor::Lts).is_err());
        assert!(configure_session_drivers(KernelFlavor::Lts, &env, false).is_err());
        assert_eq!(*env.mock_files.borrow(), pending);
        assert!(env.cmd_log.borrow().is_empty());

        env.mock_files
            .borrow_mut()
            .remove("/etc/genoa/migrations/nvidia-initramfs.pending");
        let original = env.mock_files.borrow().clone();
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Lts).unwrap(),
            DriverSetup::Ready
        );
        assert!(configure_session_drivers(KernelFlavor::Lts, &env, false).unwrap());
        assert!(!dir.path().join(CHECKPOINT).exists());
        assert_eq!(*env.mock_files.borrow(), original);
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn turing_on_a_tty_also_checkpoints_and_refuses_failed_writes() {
        let dir = tempfile::tempdir().unwrap();
        let env = turing();
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Mainline).unwrap(),
            DriverSetup::RebootRequired
        );
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join(".cache"), "occupied").unwrap();
        assert!(prepare_install(&turing(), other.path(), KernelFlavor::Mainline).is_err());
        assert!(save_checkpoint(dir.path(), "replacement").is_err());
        assert_eq!(
            read_checkpoint(dir.path()).unwrap().unwrap(),
            current_checkpoint(&env).unwrap()
        );
    }

    #[test]
    fn graphical_session_alone_does_not_require_a_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = MockEnv::with_conventional_image();
        env.env_vars.insert("DISPLAY".into(), ":0".into());
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Mainline).unwrap(),
            DriverSetup::Ready
        );
        assert!(!dir.path().join(CHECKPOINT).exists());
    }

    #[test]
    fn existing_turing_driver_on_a_tty_needs_no_extra_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let env = turing();
        env.mock_files
            .borrow_mut()
            .remove("/etc/genoa/migrations/nvidia-initramfs.pending");
        assert_eq!(
            prepare_install(&env, dir.path(), KernelFlavor::Mainline).unwrap(),
            DriverSetup::Ready
        );
        assert!(!dir.path().join(CHECKPOINT).exists());
    }

    #[test]
    fn binary_checkpoints_report_the_path_and_are_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CHECKPOINT);
        fs::create_dir_all(dir.path().join(".cache")).unwrap();
        for size in [LEGACY_CHECKPOINT.len(), CHECKPOINT_PREFIX.len() + 37] {
            let bytes = vec![0xff; size];
            fs::write(&path, &bytes).unwrap();
            let error = clear_checkpoint(&MockEnv::default(), dir.path()).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "Unexpected checkpoint at {}. Leaving it untouched.",
                    path.display()
                )
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn legacy_checkpoint_is_consumed_but_unknown_files_and_symlinks_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = home.join(CHECKPOINT);
        save_checkpoint(home, LEGACY_CHECKPOINT).unwrap();
        assert_eq!(
            prepare_install(&MockEnv::default(), home, KernelFlavor::Mainline).unwrap(),
            DriverSetup::Ready
        );
        clear_checkpoint(&MockEnv::default(), home).unwrap();
        let other = home.join("unrelated");
        fs::write(&other, LEGACY_CHECKPOINT).unwrap();
        symlink(&other, &path).unwrap();
        assert!(read_checkpoint(home).is_err());
        assert!(clear_checkpoint(&MockEnv::default(), home).is_err());
        assert!(path.is_symlink());
        fs::remove_file(&path).unwrap();
        fs::write(&path, "custom").unwrap();
        assert!(clear_checkpoint(&MockEnv::default(), home).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "custom");
    }
}
