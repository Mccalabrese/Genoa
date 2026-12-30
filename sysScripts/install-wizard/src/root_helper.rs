//! One operation per invocation. The only production starting point is /.
//! Directory descriptors pin each lookup. Other privileged writers are trusted,
//! and rechecks catch concurrent changes without serializing administrators.
use crate::root_protocol::{self, Action, Failure, HELPER, Outcome, Request, VERSION};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use rustix::process::{Gid, Uid};
use std::ffi::OsStr;
use std::fs::{File, Metadata, Permissions};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

// The installed copy has exactly one entry point. Never enter the ordinary
// installer from it, and never run a worker out of the user's build tree.
pub fn dispatch() -> Option<i32> {
    let installed = std::env::current_exe().is_ok_and(|p| p == Path::new(HELPER));
    if !installed && std::env::args_os().nth(1).as_deref() != Some(OsStr::new(VERSION)) {
        return None;
    }
    let outcome = if installed && rustix::process::geteuid().is_root() {
        run()
    } else {
        Err(Error::from(ErrorKind::PermissionDenied).into())
    };
    if let Err(error) = &outcome {
        eprintln!("genoa-root-files: {error}");
    }
    println!("{}", root_protocol::reply(&outcome));
    Some(i32::from(outcome.is_err()))
}

fn run() -> Outcome {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| Error::from(ErrorKind::InvalidInput))
        })
        .collect::<Result<Vec<_>>>()?;
    let request = Request::parse(&args)?;
    let root = Root {
        dir: File::open("/")?,
        uid: Uid::ROOT,
        gid: Gid::ROOT,
    };
    root.execute(&request, std::io::stdin().lock(), File::sync_all)
}

struct Root {
    dir: File,
    uid: Uid,
    gid: Gid,
}

const SAFE: OFlags = OFlags::NOFOLLOW.union(OFlags::CLOEXEC);

impl Root {
    fn check_dir(&self, dir: &File) -> Result<()> {
        let m = dir.metadata()?;
        if !m.is_dir() || m.uid() != self.uid.as_raw() || m.mode() & 0o022 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Untrusted root directory",
            ));
        }
        Ok(())
    }

    fn set_metadata(&self, file: &File, mode: u32) -> Result<()> {
        fs::fchown(file, Some(self.uid), Some(self.gid))?;
        file.set_permissions(Permissions::from_mode(mode))?;
        if !self.matches(&file.metadata()?, mode) {
            return Err(Error::other("Unexpected ownership or mode"));
        }
        Ok(())
    }

    fn matches(&self, m: &Metadata, mode: u32) -> bool {
        m.uid() == self.uid.as_raw() && m.gid() == self.gid.as_raw() && m.mode() & 0o7777 == mode
    }

    fn execute(
        &self,
        req: &Request<'_>,
        source: impl Read,
        sync_dir: fn(&File) -> Result<()>,
    ) -> Outcome {
        let ensure = req.action == Action::Ensure;
        let target = if ensure {
            req.path
        } else {
            req.path
                .parent()
                .ok_or(ErrorKind::InvalidInput)
                .map_err(Error::from)?
        };
        let mut dir = self.dir.try_clone()?;
        self.check_dir(&dir)?;
        let mut created = false;
        for part in target
            .strip_prefix("/")
            .map_err(|_| Error::from(ErrorKind::InvalidInput))?
        {
            let open = || {
                fs::openat(
                    &dir,
                    part,
                    SAFE | OFlags::DIRECTORY | OFlags::RDONLY,
                    Mode::empty(),
                )
                .map(File::from)
            };
            let child = match open() {
                Ok(child) => child,
                Err(Errno::NOENT) if ensure => {
                    fs::mkdirat(&dir, part, Mode::from_raw_mode(0o700)).map_err(Error::from)?;
                    // Never adopt a pre-existing directory, including a raced mkdir.
                    let child = open().map_err(Error::from).map_err(Failure::Committed)?;
                    self.set_metadata(&child, 0o755)
                        .and_then(|()| child.sync_all())
                        .and_then(|()| sync_dir(&dir))
                        .map_err(Failure::Committed)?;
                    created = true;
                    child
                }
                Err(Errno::NOENT) if matches!(req.action, Action::Remove | Action::Unlink) => {
                    return Ok(false);
                }
                Err(e) => return Err(Error::from(e).into()),
            };
            self.check_dir(&child)?;
            dir = child;
        }
        if ensure {
            return Ok(created);
        }
        let name = req
            .path
            .file_name()
            .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
        let old = inspect(&dir, name, req.action)?;
        match req.action {
            Action::Publish(mode) => {
                let mut bytes = Vec::new();
                source.take(req.len + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != req.len {
                    return Err(Error::other("Root payload length mismatch").into());
                }
                if let Some(m) = &old
                    && self.matches(m, mode)
                    && m.len() == req.len
                {
                    let file = File::from(
                        fs::openat(
                            &dir,
                            name,
                            SAFE | OFlags::RDONLY | OFlags::NONBLOCK,
                            Mode::empty(),
                        )
                        .map_err(Error::from)?,
                    );
                    let mut existing = Vec::new();
                    file.take(req.len + 1).read_to_end(&mut existing)?;
                    if bytes == existing {
                        return Ok(false);
                    }
                }
                self.publish(&dir, name, mode, &bytes, old.as_ref())?;
            }
            Action::Remove | Action::Unlink => {
                if old.is_none() {
                    return Ok(false);
                }
                fs::unlinkat(&dir, name, AtFlags::empty()).map_err(Error::from)?;
            }
            Action::Ensure => unreachable!(),
        }
        sync_dir(&dir).map_err(Failure::Committed)?;
        Ok(true)
    }

    fn publish(
        &self,
        dir: &File,
        name: &OsStr,
        mode: u32,
        bytes: &[u8],
        old: Option<&Metadata>,
    ) -> Result<()> {
        // mkstemp semantics relative to the pinned directory. No stage name
        // crosses the privilege boundary. The file starts private.
        let mut random = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let stage = format!(".genoa-install.{:032x}", u128::from_ne_bytes(random));
        let mut file = File::from(fs::openat(
            dir,
            stage.as_str(),
            SAFE | OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY,
            Mode::from_raw_mode(0o600),
        )?);
        let result = (|| -> Result<()> {
            file.write_all(bytes)?;
            self.set_metadata(&file, mode)?;
            file.sync_all()?;
            let m = file.metadata()?;
            if !m.is_file() || m.nlink() != 1 || m.len() != bytes.len() as u64 {
                return Err(Error::other("Incomplete root stage"));
            }
            let current = inspect(dir, name, Action::Publish(mode))?;
            let identity = |m: &Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
            if current.as_ref().map(identity) != old.map(identity) {
                return Err(Error::other("Root destination changed during publication"));
            }
            if old.is_some() {
                fs::renameat(dir, stage.as_str(), dir, name)?;
            } else {
                fs::renameat_with(dir, stage.as_str(), dir, name, RenameFlags::NOREPLACE)?;
            }
            Ok(())
        })();
        if let Err(error) = &result
            && let Err(cleanup) = fs::unlinkat(dir, stage.as_str(), AtFlags::empty())
        {
            return Err(Error::other(format!(
                "{error}. Cleanup of {stage} failed: {cleanup}"
            )));
        }
        result
    }
}

fn inspect(dir: &File, name: &OsStr, action: Action) -> Result<Option<Metadata>> {
    // O_PATH inspects the link itself and cannot activate a device or FIFO.
    let file = match fs::openat(dir, name, SAFE | OFlags::PATH, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    let accepted = match action {
        Action::Unlink => m.is_symlink(),
        Action::Remove => m.is_file(),
        Action::Publish(_) => m.is_file() && m.nlink() == 1,
        Action::Ensure => false,
    };
    if !accepted {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Unexpected root destination type or link count",
        ));
    }
    Ok(Some(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn fixture() -> (tempfile::TempDir, Root) {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root {
            dir: File::open(tmp.path()).unwrap(),
            uid: rustix::process::geteuid(),
            gid: rustix::process::getegid(),
        };
        (tmp, root)
    }

    #[test]
    fn private_backup_is_idempotent_below_restricted_parents() {
        let (tmp, root) = fixture();
        let folder = Path::new("/etc/genoa/migrations");
        let ensure = Request::new(Action::Ensure, folder, 0).unwrap();
        assert!(
            root.execute(&ensure, std::io::empty(), File::sync_all)
                .unwrap()
        );
        for (path, mode) in [("etc", 0o750), ("etc/genoa/migrations", 0o700)] {
            let path = tmp.path().join(path);
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o755);
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            assert!(
                !root
                    .execute(&ensure, std::io::empty(), File::sync_all)
                    .unwrap()
            );
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, mode);
        }
        let path = folder.join("kernel-cmdline.pre-systemd-initramfs-v1");
        let request = Request::new(Action::Publish(0o600), &path, 3).unwrap();
        for (bytes, changed) in [("old", true), ("old", false), ("new", true)] {
            assert_eq!(
                root.execute(&request, bytes.as_bytes(), File::sync_all)
                    .unwrap(),
                changed
            );
        }
        let file = tmp.path().join(path.strip_prefix("/").unwrap());
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o600);
        assert_eq!(fs::read(file).unwrap(), b"new");
    }
}
