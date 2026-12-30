//! Boot partitions may synthesize Unix modes. Require root-controlled paths
//! and files, but only demand exact 0600 permissions on native backups.
use super::*;
use crate::kernel::boot_paths::{backup_name, validate_image};

impl Root {
    fn boot_dir(&self, path: &Path) -> Result<File> {
        let mut dir = self.dir.try_clone()?;
        self.check_dir(&dir)?;
        for part in path
            .strip_prefix("/")
            .map_err(|_| ErrorKind::InvalidInput)?
        {
            dir = File::from(fs::openat(
                &dir,
                part,
                SAFE | OFlags::DIRECTORY | OFlags::RDONLY,
                Mode::empty(),
            )?);
            self.check_dir(&dir)?;
        }
        Ok(dir)
    }

    fn backup_dir(&self) -> Result<File> {
        let var = self.boot_dir(Path::new("/var"))?;
        let dir = File::from(fs::openat(
            &var,
            "tmp",
            SAFE | OFlags::DIRECTORY | OFlags::RDONLY,
            Mode::empty(),
        )?);
        // Only this fixed leaf may be writable by other users. Sticky mode
        // protects the root-owned, exclusively created files from replacement.
        let m = dir.metadata()?;
        if m.uid() != self.uid.as_raw() || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(dir)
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
            let dir = self.backup_dir()?;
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
        let dir = self.boot_dir(Path::new(folder))?;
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
        let tmp = self.backup_dir()?;
        let restoring = match op {
            "boot-backup" => false,
            "boot-restore" => true,
            _ => return Err(Error::from(ErrorKind::InvalidInput).into()),
        };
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
        sync_dir(dst_dir).map_err(Failure::Committed)?;
        Ok(true)
    }
}
