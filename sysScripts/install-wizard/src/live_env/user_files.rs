//! Atomic publication and edits that must keep the original inode.
use super::private_dir;
use crate::traits::{Publication, PublishError, PublishResult};
use rustix::fs::{Mode, OFlags, open};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, Error, ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

// Open without truncating. Check the opened inode before modifying anything.
// O_NONBLOCK also prevents hanging on a FIFO substituted during the open.
fn writable_file(path: &Path, expected: &Metadata, follow: bool) -> io::Result<File> {
    if !expected.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    let file = File::from(open(path, flags, Mode::empty())?);
    let actual = file.metadata()?;
    if !actual.is_file() || !same_file(&actual, expected) {
        return Err(Error::other("Destination changed while opening file"));
    }
    Ok(file)
}

pub(super) fn edit_in_place(path: &Path, content: &str) -> io::Result<()> {
    let mut file = writable_file(path, &fs::metadata(path)?, true)?;
    file.set_len(0)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

pub(super) fn publish(path: &Path, content: &str, policy: Publication) -> PublishResult {
    publish_with(
        path,
        policy,
        |file| file.write_all(content.as_bytes()),
        File::sync_all,
    )
}

fn publish_with(
    path: &Path,
    policy: Publication,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    sync_dir: impl FnOnce(&File) -> io::Result<()>,
) -> PublishResult {
    let dir = stage_and_commit(path, policy, write).map_err(PublishError::BeforeCommit)?;
    sync_dir(&dir).map_err(PublishError::CommittedButNotDurable)
}

// Everything fallible after publication belongs in publish_with, above.
fn stage_and_commit(
    path: &Path,
    policy: Publication,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<File> {
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = if policy == Publication::Private {
        private_dir(parent)?
    } else {
        File::from(open(
            parent,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    };
    // Follow directory links used by Genoa dotfiles once. Keep the staging,
    // rename and directory sync on the same mount even if the path changes.
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let dest = anchored.join(name);
    let original = match fs::symlink_metadata(&dest) {
        Ok(_) if policy == Publication::CreateOnly => return Err(ErrorKind::AlreadyExists.into()),
        Ok(meta) => {
            if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o7000 != 0 {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Expected a single-link regular file without special mode bits",
                ));
            }
            if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o200 == 0 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            // Directory write permission alone cannot authorize replacement.
            Some((writable_file(&dest, &meta, false)?, meta))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix(".genoa-write-");
    if original.is_none() && policy != Publication::Private {
        // For a new managed file allow the user's umask to narrow readability.
        builder.permissions(Permissions::from_mode(0o644));
    }
    let mut stage = builder.tempfile_in(&anchored)?;
    write(stage.as_file_mut())?;
    if policy == Publication::Private {
        stage
            .as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
    } else if let Some((_, meta)) = &original {
        if meta.gid() != stage.as_file().metadata()?.gid() {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Cannot preserve destination group",
            ));
        }
        stage.as_file().set_permissions(meta.permissions())?;
    }
    stage.as_file().sync_all()?;
    if let Some((_file, previous)) = original {
        // Detect changes during staging. This does not serialize other writers.
        let current = fs::symlink_metadata(&dest)?;
        if !same_file(&current, &previous)
            || current.nlink() != 1
            || current.ctime() != previous.ctime()
            || current.ctime_nsec() != previous.ctime_nsec()
            || current.mode() != previous.mode()
            || current.uid() != previous.uid()
            || current.gid() != previous.gid()
        {
            return Err(Error::other("Destination changed during publication"));
        }
        stage.persist(&dest).map_err(|e| e.error)?;
    } else {
        stage.persist_noclobber(&dest).map_err(|e| e.error)?;
    }
    Ok(dir)
}
