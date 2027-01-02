//! Boot partitions may synthesize Unix modes. Require root-controlled paths
//! and files, but only demand exact 0600 permissions on native backups.
use super::*;
use crate::kernel::boot_paths::{backup_name, validate_image};

impl Root {
    fn backup_dir(&self, create: bool) -> Result<File> {
        self.private_storage(Path::new(crate::kernel::boot_paths::BACKUP_DIR), create)
    }

    fn boot_entry(&self, dir: &File, name: &OsStr, backup: bool) -> Result<Option<Metadata>> {
        let entry = regular_entry(dir, name)?;
        if let Some(m) = &entry
            && (m.uid() != self.uid.as_raw()
                || m.mode() & 0o7022 != 0
                || (backup && !self.matches(m, 0o600)))
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(entry)
    }

    pub(super) fn boot(
        &self,
        op: &str,
        image: &str,
        backup: &str,
        roots: &[String],
        sync_dir: fn(&File) -> Result<()>,
    ) -> Outcome {
        if op == "boot-discard" && image.is_empty() {
            let name = OsStr::new(backup_name(backup, None)?);
            let dir = self.backup_dir(false)?;
            self.boot_entry(&dir, name, true)?
                .ok_or_else(|| Error::from(ErrorKind::NotFound))?;
            fs::unlinkat(&dir, name, AtFlags::empty()).map_err(Error::from)?;
            sync_dir(&dir).map_err(Failure::Committed)?;
            return Ok(true);
        }
        validate_image(image, roots)?;
        let (folder, leaf) = image
            .rsplit_once('/')
            .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
        let dir = self.trusted_dir(Path::new(folder))?;
        let name = OsStr::new(leaf);
        let previous = self.boot_entry(&dir, name, false)?;
        if op == "boot-remove" && backup.is_empty() {
            if previous.is_none() {
                return Ok(false);
            }
            fs::unlinkat(&dir, name, AtFlags::empty()).map_err(Error::from)?;
            sync_dir(&dir).map_err(Failure::Committed)?;
            return Ok(true);
        }
        let saved = OsStr::new(backup_name(backup, Some(image))?);
        let restoring = match op {
            "boot-backup" => false,
            "boot-restore" => true,
            _ => return Err(Error::from(ErrorKind::InvalidInput).into()),
        };
        let tmp = self.backup_dir(!restoring)?;
        let (src_dir, src, dst_dir, dst, old, source) = if restoring {
            (
                &tmp,
                saved,
                &dir,
                name,
                previous,
                self.boot_entry(&tmp, saved, true)?,
            )
        } else {
            // Never overwrite another backup, even on a random-name collision.
            (&dir, name, &tmp, saved, None, previous)
        };
        let source = source.ok_or_else(|| Error::from(ErrorKind::NotFound))?;
        let input = File::from(
            fs::openat(
                src_dir,
                src,
                SAFE | OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY,
                Mode::empty(),
            )
            .map_err(Error::from)?,
        );
        check_snapshot(Some(&source), Some(&input.metadata()?))?;
        staged_replace(dst_dir, dst, old.as_ref(), source.len(), |stage| {
            // ENOSPC is a failed restore. Never fall back to truncating the image.
            std::io::copy(&mut (&input).take(source.len().saturating_add(1)), stage)?;
            check_snapshot(Some(&source), Some(&input.metadata()?))?;
            check_snapshot(Some(&source), regular_entry(src_dir, src)?.as_ref())?;
            if !restoring {
                self.set_metadata(stage, 0o600)?;
            } else {
                let m = stage.metadata()?;
                if m.uid() != self.uid.as_raw() || m.mode() & 0o7022 != 0 {
                    return Err(ErrorKind::PermissionDenied.into());
                }
            }
            Ok(())
        })?;
        if let Err(error) = sync_dir(dst_dir) {
            // Recovery still needs the snapshot if restoring a boot image
            // failed. A new snapshot, however, precedes the entire build.
            if restoring {
                return Err(Failure::Committed(error));
            }
            if let Err(cleanup) = fs::unlinkat(dst_dir, dst, AtFlags::empty()) {
                return Err(Failure::Committed(Error::other(format!(
                    "Backup sync failed: {error}. Retained {backup}: {cleanup}"
                ))));
            }
            if let Err(cleanup) = dst_dir.sync_all() {
                return Err(Failure::Unconfirmed(Error::other(format!(
                    "Backup sync failed: {error}. Could not confirm removal of {backup}: {cleanup}"
                ))));
            }
            return Err(error.into());
        }
        Ok(true)
    }
}
