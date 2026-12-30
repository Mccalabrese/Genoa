//! Snapshot only the exact outputs of the selected presets. Never unlink a
//! file that was present before the build or follow a replacement symlink.
use super::{RebuildError, RecoveryState, boot_paths};
use crate::traits::*;
use std::io::{Error, Result};

use super::{BootImage, ImageBackup};
// The ESP may be inaccessible to the desktop user. A successful find with
// empty output means a new image, while a failed lookup must stop the build.
pub(super) fn existing_image(sys: &impl BootManager, path: &str) -> Result<bool> {
    let kind = sys.boot_query(BootQuery::ImageKind(path.into()))?;
    match kind.as_str() {
        "f" => Ok(true),
        "" => Ok(false),
        _ => Err(Error::other(format!(
            "Expected a regular boot image at {path}"
        ))),
    }
}

fn backup_image(sys: &impl BootManager, image: &str) -> Result<ImageBackup> {
    // A root-owned 0600 copy off the ESP leaves room for mkinitcpio to build.
    let (_, name) = image
        .rsplit_once('/')
        .ok_or_else(|| Error::other("Invalid boot image path"))?;
    let prefix = format!("/var/tmp/genoa-{name}.");
    let output = sys.reserve_backup(BootImage(image))?;
    let backup = output.trim();
    let suffix = backup.strip_prefix(&prefix).unwrap_or("");
    if suffix.len() != 10 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::other(
            "Unexpected boot image backup path from mktemp",
        ));
    }
    let backup = ImageBackup(backup.into());
    if let Err(error) = sys.copy_to_backup(BootImage(image), &backup) {
        discard_backup(sys, &backup);
        return Err(error);
    }
    Ok(backup)
}

fn discard_backup(sys: &impl BootManager, backup: &ImageBackup) {
    if let Err(error) = sys.discard_backup(backup) {
        eprintln!(
            "   ⚠️  Could not remove boot image backup {}: {error}",
            backup.path()
        );
    }
}

enum PreviousImage {
    Existing(ImageBackup),
    Absent,
}

impl PreviousImage {
    fn capture(sys: &impl BootManager, path: &str) -> Result<Self> {
        if existing_image(sys, path)? {
            Ok(Self::Existing(backup_image(sys, path)?))
        } else {
            Ok(Self::Absent)
        }
    }

    fn restore(&self, sys: &impl BootManager, path: &str) -> Result<()> {
        let (dir, _) = path
            .rsplit_once('/')
            .ok_or_else(|| Error::other("Invalid image path"))?;
        boot_paths::check_directory(sys, dir, false)?;
        let present = existing_image(sys, path)?;
        match self {
            Self::Existing(copy) => sys.restore_image(copy, BootImage(path)),
            Self::Absent if present => sys.remove_new_image(BootImage(path)),
            Self::Absent => Ok(()),
        }
    }

    fn discard(self, sys: &impl BootManager) {
        if let Self::Existing(copy) = self {
            discard_backup(sys, &copy);
        }
    }
}

pub(super) fn with_backups<'a>(
    sys: &impl BootManager,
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
                PreviousImage::Existing(copy) => {
                    format!("Restore {path} from {}: {error}", copy.path())
                }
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
