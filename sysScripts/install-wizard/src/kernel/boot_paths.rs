//! Only trust UKIs directly under EFI/Linux on a bootctl-discovered partition.
//! The ESP can be root-only, and may be distinct from the XBOOTLDR partition.
use crate::traits::*;
use std::io::{Error, Result};

pub(super) fn preferred(sys: &impl BootManager) -> Result<Option<String>> {
    discover(sys, Discovery::BootPath)
}

fn discover(sys: &impl BootManager, option: Discovery) -> Result<Option<String>> {
    let Some(output) = sys.bootctl_probe(option)? else {
        return Ok(None);
    };
    parse_root(&output).map(Some)
}

pub(crate) fn parse_root(output: &str) -> Result<String> {
    let root = output.trim_end_matches('\n');
    // This value also goes into a quoted shell assignment in the LTS preset.
    if !root.starts_with('/') || !root[1..].split('/').all(safe_name) {
        return Err(Error::other("Invalid bootctl partition path"));
    }
    Ok(root.to_owned())
}

pub(super) fn roots(sys: &(impl SystemProbe + BootManager)) -> Result<Vec<String>> {
    if !sys.command_exists("bootctl") {
        return Err(Error::other("UKI discovery requires /usr/bin/bootctl."));
    }
    let boot = preferred(sys)?;
    let esp = discover(sys, Discovery::EspPath)?;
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
pub(super) fn check_directory(sys: &impl BootManager, dir: &str, may_create: bool) -> Result<()> {
    let canonical = sys.boot_query(BootQuery::Canonical {
        dir: dir.into(),
        may_create,
    })?;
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

pub(crate) fn validate_image(path: &str, roots: &[String]) -> Result<()> {
    if path.ends_with(".efi") {
        validate_uki(path, roots)
    } else {
        validate_initramfs(path, roots)
    }
}

pub(crate) const BACKUP_DIR: &str = "/var/lib/genoa-boot-backups";

pub(crate) fn backup_name<'a>(path: &'a str, image: Option<&str>) -> Result<&'a str> {
    if let Some(name) = path
        .strip_prefix(BACKUP_DIR)
        .and_then(|s| s.strip_prefix('/'))
        && let Some((base, suffix)) = name.strip_prefix("genoa-").and_then(|n| n.rsplit_once('.'))
        && safe_name(base)
        && (base.ends_with(".efi") || base.ends_with(".img"))
        && image.is_none_or(|p| p.rsplit_once('/').is_some_and(|(_, leaf)| leaf == base))
        && suffix.len() == 32
        && suffix.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Ok(name);
    }
    Err(std::io::ErrorKind::InvalidInput.into())
}
