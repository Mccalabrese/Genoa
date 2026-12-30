//! Remember a successful quiet boot rebuild until the running kernel changes.
use crate::kernel::inputs;
use crate::{kernel_cmdline, traits::*};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

// /run is cleared at boot. A previous boot must never suppress a new repair.
const RECEIPT: &str = "/run/genoa-quiet-boot.sha256";
const DIGEST_LEN: usize = 64;

fn valid_digest(digest: &str) -> bool {
    digest.len() == DIGEST_LEN && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_receipt(sys: &impl SystemProbe, path: &Path) -> Result<Option<String>> {
    if sys.is_regular_file(path)? {
        match sys.read_small_file(path, DIGEST_LEN + 1) {
            Ok(text) if text.strip_suffix('\n').is_some_and(valid_digest) => return Ok(Some(text)),
            Err(error) if error.kind() != ErrorKind::InvalidData => return Err(error),
            _ => {}
        }
    } else if !sys.is_symlink(path) && !sys.path_exists(path) {
        return Ok(None);
    }
    Err(Error::other(format!(
        "Unexpected quiet boot receipt at {}. Leaving it untouched.",
        path.display()
    )))
}

pub(super) fn needs_rebuild(sys: &(impl SystemProbe + UserCommands), edited: bool) -> Result<bool> {
    // Check the destination before changing the input, even on a first install.
    let recorded = read_receipt(sys, Path::new(RECEIPT))?;
    match recorded {
        Some(digest) if !edited => Ok(digest != source_digest(sys)?),
        _ => Ok(true),
    }
}

/// A running kernel keeps its old arguments until reboot. Save only a digest
/// of the source that built successfully, never another copy of the cmdline.
pub(super) fn record_build(
    sys: &(impl SystemProbe + UserCommands + RootFiles),
    expected: &str,
) -> Result<()> {
    let path = Path::new(inputs::CMDLINE);
    let digest = source_digest(sys)?;
    if !sys.is_regular_file(path)? || sys.read_file_to_string(path)? != expected {
        return Err(Error::other(
            "Command line changed during build. Review before rebooting.",
        ));
    }
    read_receipt(sys, Path::new(RECEIPT))?;
    sys.install_string_to_root_file(Path::new(RECEIPT), &digest, "644")?;
    Ok(())
}

fn source_digest(sys: &(impl SystemProbe + UserCommands)) -> Result<String> {
    if !sys.is_regular_file(Path::new(inputs::CMDLINE))? {
        return Err(Error::other(
            "Expected a regular file at /etc/kernel/cmdline.",
        ));
    }
    let output = sys.command_output("sha256sum", &["--", inputs::CMDLINE])?;
    let digest = output.split_ascii_whitespace().next().unwrap_or_default();
    if !valid_digest(digest) {
        return Err(Error::other(
            "Could not fingerprint the kernel command line.",
        ));
    }
    Ok(format!("{digest}\n"))
}

pub(super) fn add_quiet_boot_parameters(
    content: &str,
) -> std::result::Result<Option<String>, String> {
    kernel_cmdline::append_defaults(content, &["quiet", "loglevel=3"])
}

pub(super) fn restore_input(
    sys: &(impl SystemProbe + RootFiles),
    expected: &str,
    original: &str,
    failure: &impl std::fmt::Display,
) -> Result<()> {
    let path = Path::new(inputs::CMDLINE);
    let recovery_error = |error| {
        Error::other(format!(
            "{failure}. Could not restore {}: {error}. Review before rebooting.",
            path.display()
        ))
    };
    if !sys.is_regular_file(path).map_err(recovery_error)?
        || sys.read_file_to_string(path).map_err(recovery_error)? != expected
    {
        return Err(recovery_error(Error::other(
            "file changed during the build",
        )));
    }
    sys.install_string_to_root_file(path, original, "644")
        .map_err(recovery_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;
    use crate::mock_env::Operation as Op;
    use crate::session::configure_quiet_boot;

    #[test]
    fn unexpected_receipts_stop_before_either_kind_of_rebuild() {
        for input in ["rw", "rw quiet loglevel=3"] {
            for symlink in [false, true] {
                let env = MockEnv::with_uki();
                env.mock_files
                    .borrow_mut()
                    .insert(inputs::CMDLINE.into(), input.into());
                env.mock_files
                    .borrow_mut()
                    .insert("/proc/cmdline".into(), "rw".into());
                if symlink {
                    env.symlink_paths
                        .borrow_mut()
                        .insert(RECEIPT.into(), "/missing".into());
                } else {
                    env.mock_dirs.borrow_mut().insert(RECEIPT.into());
                }
                let error = configure_quiet_boot(&env).unwrap_err();
                assert!(error.to_string().contains("Unexpected quiet boot receipt"));
                assert_eq!(env.mock_files.borrow()[inputs::CMDLINE], input);
                assert!(env.operations.borrow().is_empty());
            }
        }
    }

    #[test]
    fn invalid_receipt_contents_stop_edits_and_stale_image_repairs() {
        for input in ["rw", "rw quiet loglevel=3"] {
            let env = MockEnv::with_uki();
            env.mock_files
                .borrow_mut()
                .insert(inputs::CMDLINE.into(), input.into());
            env.mock_files
                .borrow_mut()
                .insert("/proc/cmdline".into(), "rw".into());
            for text in [
                "unrelated".to_owned(),
                "a".repeat(64),
                format!("{}\n", "a".repeat(63)),
                format!("{}\n", "g".repeat(64)),
                format!("{}\nextra", "a".repeat(64)),
            ] {
                env.mock_files
                    .borrow_mut()
                    .insert(RECEIPT.into(), text.clone());
                let error = configure_quiet_boot(&env).unwrap_err();
                assert!(error.to_string().contains("Unexpected quiet boot receipt"));
                assert_eq!(env.mock_files.borrow()[inputs::CMDLINE], input);
                assert_eq!(env.mock_files.borrow()[RECEIPT], text);
                assert!(env.operations.borrow().is_empty());
            }
        }
    }

    #[test]
    fn changed_source_is_never_recorded_as_built() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(inputs::CMDLINE.into(), "rw quiet loglevel=5".into());
        assert!(record_build(&env, "rw quiet loglevel=3").is_err());
        assert!(!env.mock_files.borrow().contains_key(RECEIPT));
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn receipt_replaced_during_build_is_left_alone() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(inputs::CMDLINE.into(), "rw".into());
        assert!(needs_rebuild(&env, true).unwrap());
        env.mock_files
            .borrow_mut()
            .insert(RECEIPT.into(), "unrelated".into());
        assert!(record_build(&env, "rw").is_err());
        assert_eq!(env.mock_files.borrow()[RECEIPT], "unrelated");
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn real_receipt_reads_reject_invalid_utf8_and_oversized_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path();
        let valid = format!("{}\n", "aB".repeat(32));
        std::fs::write(path, &valid).unwrap();
        assert_eq!(
            read_receipt(&crate::LiveEnv, path).unwrap(),
            Some(valid.clone())
        );
        for bytes in [vec![0xff; 65], format!("{valid}extra").into_bytes()] {
            std::fs::write(path, &bytes).unwrap();
            let error = read_receipt(&crate::LiveEnv, path).unwrap_err();
            assert!(error.to_string().contains("Unexpected quiet boot receipt"));
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn failed_rollback_keeps_the_build_failure_and_leaves_edits_alone() {
        let env = MockEnv::default();
        let restore = || restore_input(&env, "updated", "original", &"build failed");
        let error = restore().unwrap_err().to_string();
        assert!(error.contains("build failed") && error.contains(inputs::CMDLINE));
        env.mock_files
            .borrow_mut()
            .insert(inputs::CMDLINE.into(), "edited".into());
        assert!(restore().unwrap_err().to_string().contains("build failed"));
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn stale_repair_requires_the_running_uki_and_expires_on_reboot() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(inputs::CMDLINE.into(), "rw quiet loglevel=3".into());
        env.mock_files
            .borrow_mut()
            .insert("/proc/cmdline".into(), "rw".into());
        let stub = &["bootctl", "--print-stub-path"];
        for path in ["", "/boot/EFI/Linux/other.efi"] {
            env.mock_output("sudo", stub, path);
            configure_quiet_boot(&env).unwrap();
            assert!(env.operations.borrow().is_empty());
        }
        env.mock_output("sudo", stub, "/boot/EFI/Linux/arch-linux.efi");
        configure_quiet_boot(&env).unwrap();
        assert_eq!(
            env.mock_files.borrow()[RECEIPT],
            format!("{}\n", "a".repeat(64))
        );
        env.operations.borrow_mut().clear();
        env.cmd_log.borrow_mut().clear();
        configure_quiet_boot(&env).unwrap();
        assert!(env.operations.borrow().is_empty());

        // Simulate a new boot where the managed image still lacks quiet.
        env.mock_files.borrow_mut().remove(RECEIPT);
        configure_quiet_boot(&env).unwrap();
        assert_eq!(env.operations.borrow()[0], Op::RebuildAll);
    }

    #[test]
    fn failed_stale_repair_does_not_suppress_a_retry() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(inputs::CMDLINE.into(), "rw quiet loglevel=3".into());
        env.mock_files
            .borrow_mut()
            .insert("/proc/cmdline".into(), "rw".into());
        env.failing_commands
            .borrow_mut()
            .insert(("sudo".into(), vec!["mkinitcpio".into(), "-P".into()]));
        assert!(configure_quiet_boot(&env).is_err());
        assert!(!env.mock_files.borrow().contains_key(RECEIPT));
        env.failing_commands.borrow_mut().clear();
        configure_quiet_boot(&env).unwrap();
        assert!(env.mock_files.borrow().contains_key(RECEIPT));
    }
}
