//! Keep the two encrypted-root inputs together across interrupted installs.
//! Backups are written first. A retry may only touch the exact old/new pair.
use super::{
    KERNEL_CMDLINE_PATH, LUKS_CMDLINE_MIGRATION_BACKUP_PATH, LuksCommandLineMigration,
    MKINITCPIO_CONFIG_PATH, MKINITCPIO_MIGRATION_BACKUP_PATH, SystemdHookMigration,
    inspect_systemd_hook_migration, plan_luks_migration,
};
use crate::{kernel, traits::*};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

const PENDING: &str = MigrationFile::LuksPending.path();
const VERSION: &str = "systemd-initramfs-v1\n";

pub(super) fn manual_recovery() -> Error {
    Error::other(format!(
        "Interrupted LUKS migration. Check {MKINITCPIO_CONFIG_PATH}, {KERNEL_CMDLINE_PATH} and the backups in /etc/genoa/migrations before rebooting. Leave {PENDING} in place until the boot images are repaired."
    ))
}

pub(super) fn pending(sys: &impl BootManager) -> Result<bool> {
    match sys.read_migration(MigrationFile::LuksPending) {
        Ok(None) => Ok(false),
        Ok(Some(text)) if text == VERSION => Ok(true),
        Err(e) if !matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::InvalidInput) => Err(e),
        _ => Err(manual_recovery()),
    }
}

fn backup(sys: &impl BootManager, file: MigrationFile) -> Result<String> {
    sys.read_migration(file)?.ok_or_else(manual_recovery)
}

pub(super) fn resume(
    sys: &(impl SystemProbe + UserCommands + RootFiles + BootManager),
) -> Result<()> {
    let old = backup(sys, MigrationFile::InitramfsBackup)?;
    let SystemdHookMigration::Upgrade {
        config,
        migrates_luks_command_line: true,
    } = inspect_systemd_hook_migration(&old)
    else {
        return Err(manual_recovery());
    };
    let original = backup(sys, MigrationFile::CmdlineBackup)?;
    let migration = plan_luks_migration(sys, original)?.ok_or_else(manual_recovery)?;
    println!("   🔐 Finishing the interrupted LUKS migration...");
    apply(sys, &old, &config, Some(&migration), true)
}

fn check_source(
    sys: &impl SystemProbe,
    path: &str,
    expected: &str,
    alternate: Option<&str>,
) -> Result<()> {
    let path = Path::new(path);
    if sys.is_regular_file(path)? {
        let current = sys.read_file_to_string(path)?;
        if current == expected || alternate == Some(current.as_str()) {
            return Ok(());
        }
    }
    Err(Error::other(format!(
        "{} changed during migration. Check the saved configuration before rebooting.",
        path.display()
    )))
}

pub(super) fn apply(
    sys: &(impl SystemProbe + UserCommands + RootFiles + BootManager),
    old: &str,
    new: &str,
    luks: Option<&LuksCommandLineMigration>,
    retry: bool,
) -> Result<()> {
    for hook in ["systemd", "sd-vconsole"]
        .into_iter()
        .chain(luks.map(|_| "sd-encrypt"))
    {
        sys.command_output("mkinitcpio", &["-H", hook])
            .map_err(|e| Error::other(format!("Cannot use the required '{hook}' hook: {e}")))?;
    }

    if !retry {
        sys.create_root_dir_all(Path::new("/etc/genoa/migrations"))?;
        sys.install_string_to_root_file(Path::new(MKINITCPIO_MIGRATION_BACKUP_PATH), old, "600")?;
        if let Some(plan) = luks {
            sys.install_string_to_root_file(
                Path::new(LUKS_CMDLINE_MIGRATION_BACKUP_PATH),
                &plan.original,
                "600",
            )?;
        }
    }
    check_source(sys, MKINITCPIO_CONFIG_PATH, old, retry.then_some(new))?;
    if let Some(plan) = luks {
        check_source(
            sys,
            KERNEL_CMDLINE_PATH,
            &plan.original,
            retry.then_some(&plan.updated),
        )?;
        if pending(sys)? != retry {
            return Err(manual_recovery());
        }
        if !retry {
            sys.install_string_to_root_file(Path::new(PENDING), VERSION, "644")?;
        }
    }

    let config = Path::new(MKINITCPIO_CONFIG_PATH);
    sys.install_string_to_root_file(config, new, "644")?;
    if let Some(plan) = luks
        && let Err(error) =
            sys.install_string_to_root_file(Path::new(KERNEL_CMDLINE_PATH), &plan.updated, "644")
    {
        // A missing reply or a failed directory sync may leave the new
        // command line visible. Never undo just the matching hooks then.
        if retry
            || error
                .get_ref()
                .and_then(|e| e.downcast_ref::<crate::root_protocol::Failure>())
                .is_some_and(|e| !matches!(e, crate::root_protocol::Failure::Rejected(_)))
        {
            return Err(Error::other(format!(
                "LUKS command line write failed: {error}. {} Do not reboot until repaired.",
                manual_recovery()
            )));
        }
        check_source(sys, MKINITCPIO_CONFIG_PATH, new, None)
            .and_then(|()| sys.install_string_to_root_file(config, old, "644"))
            .map_err(|restore| {
                Error::other(format!(
                    "LUKS command line write failed: {error}. Failed to restore {MKINITCPIO_CONFIG_PATH}: {restore}. Do not reboot until repaired."
                ))
            })?;
        return Err(Error::other(format!(
            "LUKS command line write failed: {error}. Restored the original hooks. Retry before rebooting."
        )));
    }

    if let Err(failure) = kernel::rebuild_all(sys) {
        let detail = match recover_hook_migration(sys, old, new, luks, retry, &failure.recovery) {
            Ok(()) => "Original configuration restored.".to_owned(),
            Err(error) => format!("{error} Do not reboot until repaired."),
        };
        return Err(Error::other(format!(
            "The migration failed ({failure}). {detail}"
        )));
    }
    if let Some(plan) = luks {
        finish_luks_migration(sys, new, &plan.updated)?;
    }
    println!("   ✅ Systemd initramfs ready.");
    Ok(())
}

fn recover_hook_migration(
    sys: &(impl SystemProbe + UserCommands + RootFiles + BootManager),
    old: &str,
    new: &str,
    luks: Option<&LuksCommandLineMigration>,
    retry: bool,
    recovery: &kernel::RecoveryState,
) -> Result<()> {
    use kernel::RecoveryState;

    if *recovery == RecoveryState::RecoveryFailed {
        let mut backups = MKINITCPIO_MIGRATION_BACKUP_PATH.to_owned();
        if luks.is_some() {
            backups.push_str(&format!(" and {LUKS_CMDLINE_MIGRATION_BACKUP_PATH}"));
        }
        return Err(Error::other(format!(
            "Automatic recovery stopped. Original configuration saved at {backups}."
        )));
    }
    // A retry may already be running the new UKI. Restoring a pre-retry
    // snapshot says nothing about whether it still uses the legacy hooks.
    if retry && *recovery != RecoveryState::RebuildRequired {
        return Err(manual_recovery());
    }

    let mut inputs = vec![(MKINITCPIO_CONFIG_PATH, old, new)];
    if let Some(plan) = luks {
        inputs.push((KERNEL_CMDLINE_PATH, &plan.original, &plan.updated));
    }
    // Check both inputs before overwriting either. An administrator may
    // have edited a file while mkinitcpio was running.
    for &(path, _, updated) in &inputs {
        check_source(sys, path, updated, None)?;
    }
    for &(path, original, _) in &inputs {
        sys.install_string_to_root_file(Path::new(path), original, "644")
            .map_err(|error| Error::other(format!("Could not restore {path}: {error}")))?;
    }

    if *recovery == RecoveryState::RebuildRequired {
        kernel::rebuild_all(sys).map_err(|error| Error::other(format!(
            "Original configuration restored, but rebuilding the original initramfs failed: {error}."
        )))?;
    }
    if let Some(plan) = luks {
        finish_luks_migration(sys, old, &plan.original)?;
    }
    Ok(())
}

// A successful build does not tell us whether the inputs changed while
// mkinitcpio was running. Keep the backups and marker for manual recovery.
fn finish_luks_migration(
    sys: &(impl SystemProbe + RootFiles + BootManager),
    hooks: &str,
    cmdline: &str,
) -> Result<()> {
    check_source(sys, MKINITCPIO_CONFIG_PATH, hooks, None)?;
    check_source(sys, KERNEL_CMDLINE_PATH, cmdline, None)?;
    if !pending(sys)? || !sys.remove_root_regular_file(Path::new(PENDING))? {
        return Err(manual_recovery());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::Operation as Op;
    use crate::{mock_env::MockEnv, session::migrate_mkinitcpio_to_systemd_initramfs as migrate};

    const OLD: &str = "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block encrypt filesystems fsck)\n";
    const NEW: &str = "HOOKS=(systemd autodetect microcode modconf kms keyboard sd-vconsole block sd-encrypt filesystems fsck)\n";
    const CMD: &str =
        "cryptdevice=UUID=01234567-89ab-cdef-0123-456789abcdef:vault root=/dev/mapper/vault rw";
    const UPDATED: &str =
        "rd.luks.name=01234567-89ab-cdef-0123-456789abcdef=vault root=/dev/mapper/vault rw";

    fn fixture() -> MockEnv {
        let env = MockEnv::with_uki();
        for (file, text) in [
            (MKINITCPIO_CONFIG_PATH, OLD),
            (KERNEL_CMDLINE_PATH, CMD),
            ("/proc/cmdline", CMD),
        ] {
            env.fs.borrow_mut().insert(file.into(), text.into());
        }
        for hook in ["systemd", "sd-vconsole", "sd-encrypt"] {
            env.command_outputs.borrow_mut().insert(
                ("mkinitcpio".into(), vec!["-H".into(), hook.into()]),
                "ok".into(),
            );
        }
        env
    }

    fn interrupted(hooks: &str, cmd: &str) -> MockEnv {
        let env = fixture();
        for (file, text) in [
            (PENDING, VERSION),
            (MKINITCPIO_MIGRATION_BACKUP_PATH, OLD),
            (LUKS_CMDLINE_MIGRATION_BACKUP_PATH, CMD),
            (MKINITCPIO_CONFIG_PATH, hooks),
            (KERNEL_CMDLINE_PATH, cmd),
        ] {
            env.fs.borrow_mut().insert(file.into(), text.into());
        }
        env
    }

    #[test]
    fn retry_requires_the_same_managed_boot_path() {
        use kernel::inputs::LOADER_INFO;

        let assert_stopped = |env: &MockEnv| {
            let before = env.fs.borrow().clone();
            assert!(migrate(env).unwrap_err().to_string().contains(PENDING));
            assert_eq!(*env.fs.borrow(), before);
            assert!(env.operations.borrow().is_empty());
        };

        let env = interrupted(NEW, CMD);
        env.fs.borrow_mut().remove(LOADER_INFO);
        assert_stopped(&env);

        let env = interrupted(NEW, CMD);
        env.mock_boot(BootQuery::GrubLocations, "/boot/grub:d");
        env.mock_boot(BootQuery::GrubMenu, "/boot/grub/grub.cfg");
        assert_stopped(&env);
        env.boot_outputs.borrow_mut().remove(&BootQuery::GrubMenu);
        assert_stopped(&env);

        let env = interrupted(NEW, CMD);
        env.mock_boot(BootQuery::StubPath, "/boot/EFI/Linux/other.efi");
        assert_stopped(&env);

        let env = interrupted(NEW, CMD);
        env.fs
            .borrow_mut()
            .get_mut("/etc/mkinitcpio.d/linux.preset")
            .unwrap()
            .push_str("default_image=/boot/initramfs-linux.img\n");
        assert_stopped(&env);
    }

    #[test]
    fn retry_stops_before_writing_if_the_hook_configuration_is_uncertain() {
        let mut env = interrupted(NEW, CMD);
        env.unreadable_files.insert("/etc/mkinitcpio.conf.d".into());
        assert_eq!(
            migrate(&env).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        env.unreadable_files.clear();
        env.fs.borrow_mut().link(
            "/etc/mkinitcpio.d/linux.preset".into(),
            "/etc/custom.preset".into(),
        );
        assert!(migrate(&env).is_err());
        assert!(pending(&env).unwrap());
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn retry_reads_root_only_backups_but_never_follows_a_symlink() {
        let mut env = interrupted(NEW, CMD);
        for (path, contents) in [
            (MKINITCPIO_MIGRATION_BACKUP_PATH, OLD),
            (LUKS_CMDLINE_MIGRATION_BACKUP_PATH, CMD),
        ] {
            env.unreadable_files.insert(path.into());

            env.fs.borrow_mut().link(path.into(), "/other".into());
            assert!(migrate(&env).is_err());
            assert!(pending(&env).unwrap());
            assert!(env.operations.borrow().is_empty());
            env.fs.borrow_mut().insert(path.into(), contents.into());
        }
        migrate(&env).unwrap();
        assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], UPDATED);
        assert!(!pending(&env).unwrap());
    }

    #[test]
    fn only_a_complete_rollback_retires_the_marker() {
        use kernel::RecoveryState::{RebuildRequired, RecoveryFailed, Restored, Unmodified};

        let plan = LuksCommandLineMigration {
            original: CMD.into(),
            updated: UPDATED.into(),
        };
        for (state, retry, complete) in [
            (Unmodified, false, true),
            (Restored, false, true),
            (RebuildRequired, false, true),
            (Unmodified, true, false),
            (Restored, true, false),
            (RebuildRequired, true, true),
            (RecoveryFailed, false, false),
            (RecoveryFailed, true, false),
        ] {
            let env = interrupted(NEW, UPDATED);
            let result = recover_hook_migration(&env, OLD, NEW, Some(&plan), retry, &state);
            assert_eq!(result.is_ok(), complete, "{state:?}, retry={retry}");
            assert_eq!(pending(&env).unwrap(), !complete);
            let files = env.fs.borrow();
            if !complete {
                assert_eq!(files[MKINITCPIO_CONFIG_PATH], NEW);
                assert_eq!(files[KERNEL_CMDLINE_PATH], UPDATED);
                assert!(env.operations.borrow().is_empty());
            } else {
                assert_eq!(files[MKINITCPIO_CONFIG_PATH], OLD);
                assert_eq!(files[KERNEL_CMDLINE_PATH], CMD);
            }
        }
    }

    #[test]
    fn preflight_failure_after_booting_the_new_uki_keeps_both_inputs() {
        let env = interrupted(NEW, UPDATED);
        env.fs
            .borrow_mut()
            .insert("/proc/cmdline".into(), UPDATED.into());
        kernel::mock_firmware(&env, 2);

        let error = migrate(&env).unwrap_err().to_string();
        assert!(error.contains("Unexpected Secure Boot firmware value"));
        assert!(error.contains(PENDING));
        assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], NEW);
        assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], UPDATED);
        assert!(pending(&env).unwrap());
        assert!(env.operations.borrow().is_empty());

        kernel::mock_firmware(&env, 0);
        migrate(&env).unwrap();
        assert!(!pending(&env).unwrap());
    }

    #[test]
    fn fresh_preflight_failure_restores_both_files_and_allows_later_edits() {
        let env = fixture();
        kernel::mock_firmware(&env, 2);
        let error = migrate(&env).unwrap_err().to_string();
        assert!(error.contains("Unexpected Secure Boot firmware value"));
        assert!(error.contains("Original configuration restored"));
        assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], OLD);
        assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], CMD);
        assert!(!pending(&env).unwrap());
    }

    #[test]
    fn edits_during_a_successful_build_keep_the_luks_recovery_marker() {
        for path in [MKINITCPIO_CONFIG_PATH, KERNEL_CMDLINE_PATH, PENDING] {
            for env in [fixture(), interrupted(NEW, CMD)] {
                *env.edit_during_rebuild.borrow_mut() = Some((path.into(), "admin edit".into()));
                let error = migrate(&env).unwrap_err().to_string();
                assert!(error.contains(path), "{error}");
                let files = env.fs.borrow();
                assert_eq!(files[path], "admin edit");
                assert_eq!(files[MKINITCPIO_MIGRATION_BACKUP_PATH], OLD);
                assert_eq!(files[LUKS_CMDLINE_MIGRATION_BACKUP_PATH], CMD);
                for (other, expected) in [
                    (MKINITCPIO_CONFIG_PATH, NEW),
                    (KERNEL_CMDLINE_PATH, UPDATED),
                    (PENDING, VERSION),
                ] {
                    if other != path {
                        assert_eq!(files[other], expected);
                    }
                }
            }
        }
    }

    #[test]
    fn failed_rebuild_or_an_edit_during_rollback_keeps_the_marker() {
        let env = fixture();
        // Fail both the new build and the recovery build.
        env.fail_next(Op::RebuildAll);
        env.fail_next(Op::RebuildAll);
        let error = migrate(&env).unwrap_err().to_string();
        assert!(error.contains("rebuilding the original initramfs failed"));
        assert!(pending(&env).unwrap());

        let env = interrupted(NEW, "admin edit");
        let plan = LuksCommandLineMigration {
            original: CMD.into(),
            updated: UPDATED.into(),
        };
        assert!(
            recover_hook_migration(
                &env,
                OLD,
                NEW,
                Some(&plan),
                false,
                &kernel::RecoveryState::Restored
            )
            .is_err()
        );
        assert!(pending(&env).unwrap());
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn live_arguments_allow_apostrophes_but_keep_the_unlock_guards() {
        let env = fixture();
        let eligible = |live: String| {
            env.fs.borrow_mut().insert("/proc/cmdline".into(), live);
            plan_luks_migration(&env, CMD.into()).unwrap().is_some()
        };
        assert!(eligible(format!("# label=O'Brien {CMD}")));
        assert!(eligible(format!(r#"{CMD} tag="a"b"#)));
        for root in [
            r#""root="/dev/mapper/vault"#,
            r#""root="/dev/mapper/vault"""#,
            r#"root=""/dev/mapper/vault"""#,
        ] {
            assert!(
                !eligible(CMD.replace("root=/dev/mapper/vault", root)),
                "{root}"
            );
        }
        assert!(!eligible(CMD.replace("cryptdevice=", r#""cryptdevice=""#)));
        for extra in [
            "cryptkey=file",
            "rd.luks=0",
            "root=other",
            "--",
            r#""root"="other""#,
            "tag=\"unfinished",
        ] {
            assert!(!eligible(format!("{CMD} label=O'Brien {extra}")), "{extra}");
        }
        let env = interrupted(NEW, UPDATED);
        env.fs.borrow_mut().insert(
            "/proc/cmdline".into(),
            UPDATED.replace("rd.luks.name=", r#""rd.luks.name=""#),
        );
        assert!(migrate(&env).is_err());
        assert!(pending(&env).unwrap());
        assert!(env.operations.borrow().is_empty());
        env.fs.borrow_mut().insert(
            "/proc/cmdline".into(),
            UPDATED.replace("root=/dev/mapper/vault", r#"root="/dev/mapper/vault""#),
        );
        migrate(&env).unwrap();
        assert!(!pending(&env).unwrap());
    }

    #[test]
    fn resume_before_or_after_either_write_rebuilds_once() {
        for (hooks, cmd) in [(OLD, CMD), (NEW, CMD), (NEW, UPDATED), (OLD, UPDATED)] {
            let env = interrupted(hooks, cmd);
            migrate(&env).unwrap();
            assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], NEW);
            assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], UPDATED);
            assert_eq!(env.fs.borrow()[MKINITCPIO_MIGRATION_BACKUP_PATH], OLD);
            assert!(!pending(&env).unwrap());
            migrate(&env).unwrap();
            assert_eq!(
                env.operations
                    .borrow()
                    .iter()
                    .filter(|op| **op == Op::RebuildAll)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn a_reboot_into_the_exact_new_arguments_can_finish_recovery() {
        let env = interrupted(NEW, UPDATED);
        env.fs
            .borrow_mut()
            .insert("/proc/cmdline".into(), UPDATED.into());
        migrate(&env).unwrap();
        assert!(!pending(&env).unwrap());
        let fresh = fixture();
        fresh
            .fs
            .borrow_mut()
            .insert("/proc/cmdline".into(), UPDATED.into());
        assert!(plan_luks_migration(&fresh, CMD.into()).unwrap().is_none());
    }

    #[test]
    fn failed_command_line_write_on_retry_leaves_the_new_hooks_alone() {
        let env = interrupted(NEW, CMD);
        env.fail_next(install(KERNEL_CMDLINE_PATH));
        let error = migrate(&env).unwrap_err().to_string();
        assert!(error.contains("LUKS command line write failed"));
        assert!(error.contains("Do not reboot"));
        assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], NEW);
        assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], CMD);
        assert_eq!(*env.operations.borrow(), [install(KERNEL_CMDLINE_PATH)]);
        assert!(pending(&env).unwrap());
    }

    #[test]
    fn retry_refuses_administrator_changes_and_unrecognized_markers() {
        for (path, value) in [
            (KERNEL_CMDLINE_PATH, "rw custom"),
            (MKINITCPIO_CONFIG_PATH, "HOOKS=(custom)"),
            (PENDING, "unknown"),
        ] {
            let env = interrupted(NEW, CMD);
            env.fs.borrow_mut().insert(path.into(), value.into());
            assert!(migrate(&env).is_err());
            assert!(env.operations.borrow().is_empty());
            assert_eq!(env.fs.borrow()[path], value);
        }
    }

    fn install(path: &str) -> Op {
        Op::publish(path, 0o644)
    }

    #[test]
    fn command_line_commit_or_lost_reply_keeps_both_new_inputs_pending() {
        use crate::root_protocol::Failure;
        for failure in [
            Failure::Committed(Error::other("sync")),
            Failure::Unconfirmed(Error::other("lost reply")),
        ] {
            let env = fixture();
            *env.after_publish.borrow_mut() = Some((KERNEL_CMDLINE_PATH.into(), failure));
            assert!(
                migrate(&env)
                    .unwrap_err()
                    .to_string()
                    .contains("Do not reboot")
            );
            assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], NEW);
            assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], UPDATED);
            assert!(pending(&env).unwrap());
            migrate(&env).unwrap();
            assert!(!pending(&env).unwrap());
        }
    }

    #[test]
    fn failed_second_write_restores_hooks_and_retains_the_retry() {
        let env = fixture();
        env.fail_next(install(KERNEL_CMDLINE_PATH));
        assert!(migrate(&env).is_err());
        assert_eq!(env.fs.borrow()[MKINITCPIO_CONFIG_PATH], OLD);
        assert!(pending(&env).unwrap());
        let log = env.operations.borrow();
        let position = |path| log.iter().position(|cmd| *cmd == install(path)).unwrap();
        assert!(position(PENDING) < position(MKINITCPIO_CONFIG_PATH));
        drop(log);
        migrate(&env).unwrap();
        assert!(!pending(&env).unwrap());
    }

    #[test]
    fn ambiguous_sources_never_pass_luks_preflight() {
        for (file, text) in [
            ("/etc/crypttab.initramfs", "vault UUID=other - luks"),
            ("/etc/cmdline.d/options.conf", "rd.luks.options=discard"),
            ("/proc/cmdline", "root=/dev/other"),
        ] {
            let env = fixture();
            env.fs
                .borrow_mut()
                .dir(Path::new(file).parent().unwrap().to_str().unwrap().into());
            env.fs.borrow_mut().insert(file.into(), text.into());
            assert!(
                plan_luks_migration(&env, CMD.into()).unwrap().is_none(),
                "{file}"
            );
            assert!(env.operations.borrow().is_empty());
        }
        let env = fixture();
        env.mock_boot(BootQuery::GrubLocations, "/etc/default/grub:f");
        assert!(plan_luks_migration(&env, CMD.into()).unwrap().is_none());
        env.boot_outputs.borrow_mut().clear();
        assert!(plan_luks_migration(&env, CMD.into()).unwrap().is_none());
    }

    #[test]
    fn interrupted_migration_resumes_with_a_private_parent_and_backups() {
        let env = interrupted(NEW, CMD);
        let dir = Path::new("/etc/genoa/migrations");
        env.fs.borrow_mut().nodes.get_mut(dir).unwrap().mode = 0o700;
        for path in [
            MKINITCPIO_MIGRATION_BACKUP_PATH,
            LUKS_CMDLINE_MIGRATION_BACKUP_PATH,
        ] {
            env.fs
                .borrow_mut()
                .nodes
                .get_mut(Path::new(path))
                .unwrap()
                .mode = 0o600;
            assert_eq!(
                env.read_file_bytes(Path::new(path)).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
        assert!(pending(&env).unwrap());
        migrate(&env).unwrap();
        assert!(!pending(&env).unwrap());
        assert_eq!(env.fs.borrow().nodes[dir].mode, 0o700);
        assert_eq!(env.fs.borrow()[KERNEL_CMDLINE_PATH], UPDATED);
    }
}
