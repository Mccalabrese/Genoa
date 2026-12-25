//! Snapshot only the exact outputs of the selected presets. Never unlink a
//! file that was present before the build or follow a replacement symlink.
use super::{RebuildError, RecoveryState, boot_paths};
use crate::traits::CmdExecutor;
use std::io::{Error, Result};

// Match exact names on native filesystems. A FAT mount can hold the
// conventional initramfs too, so the file extension cannot decide this.
pub(super) fn image_query<'a>(directory: &'a str, name: &'a str) -> Vec<&'a str> {
    let mut query = vec![
        "/usr/bin/find",
        directory,
        "-mindepth",
        "1",
        "-maxdepth",
        "1",
    ];
    query.extend(["(", "-name", name, "-o", "-iname", name]);
    query.extend(["(", "-fstype", "vfat", "-o", "-fstype", "exfat", ")", ")"]);
    query.extend(["-printf", "%y"]);
    query
}

// The ESP may be inaccessible to the desktop user. A successful find with
// empty output means a new image, while a failed lookup must stop the build.
pub(super) fn existing_image(sys: &impl CmdExecutor, path: &str) -> Result<bool> {
    let (directory, name) = path
        .rsplit_once('/')
        .ok_or_else(|| Error::other("Invalid boot image path"))?;
    let kind = sys.command_output("sudo", &image_query(directory, name))?;
    match kind.as_str() {
        "f" => Ok(true),
        "" => Ok(false),
        _ => Err(Error::other(format!(
            "Expected a regular boot image at {path}"
        ))),
    }
}

fn backup_image(sys: &impl CmdExecutor, image: &str) -> Result<String> {
    // A root-owned 0600 copy off the ESP leaves room for mkinitcpio to build.
    let (_, name) = image
        .rsplit_once('/')
        .ok_or_else(|| Error::other("Invalid boot image path"))?;
    let prefix = format!("/var/tmp/genoa-{name}.");
    let output =
        sys.command_output("sudo", &["/usr/bin/mktemp", &format!("{prefix}XXXXXXXXXX")])?;
    let backup = output.trim();
    let suffix = backup.strip_prefix(&prefix).unwrap_or("");
    if suffix.len() != 10 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::other(
            "Unexpected boot image backup path from mktemp",
        ));
    }
    if let Err(error) = sys.run_cmd("sudo", &["/usr/bin/cp", "-T", "--", image, backup]) {
        discard_backup(sys, backup);
        return Err(error);
    }
    Ok(backup.to_owned())
}

fn discard_backup(sys: &impl CmdExecutor, backup: &str) {
    if let Err(error) = sys.run_cmd("sudo", &["/usr/bin/rm", "--", backup]) {
        eprintln!("   ⚠️  Could not remove boot image backup {backup}: {error}");
    }
}

enum PreviousImage {
    Existing(String),
    Absent,
}

impl PreviousImage {
    fn capture(sys: &impl CmdExecutor, path: &str) -> Result<Self> {
        if existing_image(sys, path)? {
            Ok(Self::Existing(backup_image(sys, path)?))
        } else {
            Ok(Self::Absent)
        }
    }

    fn restore(&self, sys: &impl CmdExecutor, path: &str) -> Result<()> {
        let (dir, _) = path
            .rsplit_once('/')
            .ok_or_else(|| Error::other("Invalid image path"))?;
        boot_paths::check_directory(sys, dir, false)?;
        let present = existing_image(sys, path)?;
        match self {
            Self::Existing(copy) => sys.run_cmd("sudo", &["/usr/bin/cp", "-T", "--", copy, path]),
            Self::Absent if present => sys.run_cmd("sudo", &["/usr/bin/rm", "--", path]),
            Self::Absent => Ok(()),
        }
    }

    fn discard(self, sys: &impl CmdExecutor) {
        if let Self::Existing(copy) = self {
            discard_backup(sys, &copy);
        }
    }
}

pub(super) fn with_backups<'a>(
    sys: &impl CmdExecutor,
    paths: impl Iterator<Item = &'a String>,
    build_and_verify: impl FnOnce() -> Result<()>,
) -> std::result::Result<(), RebuildError> {
    let mut snapshots = Vec::new();
    for path in paths {
        match PreviousImage::capture(sys, path) {
            Ok(previous) => snapshots.push((path, previous)),
            Err(error) => {
                for (_, previous) in snapshots {
                    previous.discard(sys);
                }
                return Err(RebuildError::preflight(error));
            }
        }
    }

    let result = build_and_verify();
    let mut failures = Vec::new();
    for (path, previous) in snapshots {
        if result.is_err()
            && let Err(error) = previous.restore(sys, path)
        {
            failures.push(match previous {
                PreviousImage::Existing(copy) => format!("Restore {path} from {copy}: {error}"),
                PreviousImage::Absent => format!("Check new output {path}: {error}"),
            });
            continue;
        }
        previous.discard(sys);
    }
    result.map_err(|error| {
        let (recovery, message) = if failures.is_empty() {
            (RecoveryState::Restored, "Previous boot images restored.".to_owned())
        } else {
            (RecoveryState::RecoveryFailed, failures.join(" "))
        };
        RebuildError {
            recovery,
            error: Error::other(format!(
                "Secure Boot rebuild failed: {error}. {message} Do not reboot until the boot images are verified."
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_only_sibling_is_not_the_image_on_a_native_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("initramfs-linux.img");
        let sibling = dir.path().join("Initramfs-linux.img");
        std::fs::write(&sibling, "unrelated").unwrap();
        let query = image_query(dir.path().to_str().unwrap(), "initramfs-linux.img");
        let probe = || {
            let output = std::process::Command::new(query[0])
                .args(&query[1..])
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        assert!(probe().is_empty());
        std::fs::write(&path, "image").unwrap();
        assert_eq!(probe(), b"f");
        assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated");
    }
}
