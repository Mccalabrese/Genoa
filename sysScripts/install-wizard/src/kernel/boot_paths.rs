//! Only trust UKIs directly under EFI/Linux on a bootctl-discovered partition.
//! The ESP can be root-only, and may be distinct from the XBOOTLDR partition.
use crate::traits::CmdExecutor;
use std::io::{Error, Result};

pub(super) fn preferred(sys: &impl CmdExecutor) -> Result<Option<String>> {
    discover(sys, "--print-boot-path")
}

fn discover(sys: &impl CmdExecutor, option: &str) -> Result<Option<String>> {
    let Some(output) = sys.bootctl_probe(option)? else {
        return Ok(None);
    };
    let root = output.trim_end_matches('\n');
    // This value also goes into a quoted shell assignment in the LTS preset.
    if !root.starts_with('/') || !root[1..].split('/').all(safe_name) {
        return Err(Error::other(format!("Invalid bootctl {option} result")));
    }
    Ok(Some(root.to_owned()))
}

pub(super) fn roots(sys: &impl CmdExecutor) -> Result<Vec<String>> {
    if !sys.command_exists("/usr/bin/bootctl") {
        return Err(Error::other(
            "Secure Boot requires /usr/bin/bootctl to locate UKIs. No images rebuilt.",
        ));
    }
    let boot = preferred(sys)?;
    let esp = discover(sys, "--print-esp-path")?;
    let roots: Vec<_> = boot.into_iter().chain(esp).collect();
    if roots.is_empty() {
        return Err(Error::other(
            "bootctl could not locate either the boot partition or ESP. Refusing to guess UKI locations.",
        ));
    }
    Ok(roots)
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

pub(super) fn validate_uki(path: &str, roots: &[String]) -> Result<()> {
    if let Some((parent, file)) = path.rsplit_once('/')
        && file.ends_with(".efi")
        && safe_name(file)
        && let Some(root) = parent.strip_suffix("/EFI/Linux")
        && roots.iter().any(|allowed| allowed == root)
    {
        return Ok(());
    }
    Err(Error::other(format!(
        "UKI is outside the permitted boot directories or has an unsafe name: {path}"
    )))
}

// Resolve as root to catch symlinked ancestors even on a private ESP.
// Only initial LTS setup may need to create the EFI/Linux directory.
pub(super) fn check_directory(sys: &impl CmdExecutor, dir: &str, may_create: bool) -> Result<()> {
    let mode = if may_create { "-m" } else { "-e" };
    let canonical = sys.command_output("sudo", &["/usr/bin/realpath", mode, "--", dir])?;
    if canonical.trim_end_matches('\n') != dir {
        return Err(Error::other(format!(
            "Refusing redirected boot directory: {dir}"
        )));
    }
    Ok(())
}

pub(super) fn validate_initramfs(path: &str, roots: &[String]) -> Result<()> {
    // /boot may be an ordinary directory when only the ESP is mounted at /efi.
    if let Some((dir, name)) = path.rsplit_once('/')
        && (dir == "/boot" || roots.iter().any(|root| root == dir))
        && safe_name(name)
        && name.ends_with(".img")
    {
        return Ok(());
    }
    Err(Error::other(format!(
        "Cannot safely back up initramfs at {path}"
    )))
}
