//! One operation per invocation. The only production starting point is /.
//! Directory descriptors pin each lookup. Other privileged writers are trusted,
//! and rechecks catch concurrent changes without serializing administrators.
mod boot;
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
    let result = if installed && rustix::process::geteuid().is_root() {
        let args = std::env::args_os()
            .skip(1)
            .map(|s| {
                s.into_string()
                    .map_err(|_| Error::from(ErrorKind::InvalidInput))
            })
            .collect::<Result<Vec<_>>>();
        args.and_then(|args| root_protocol::channel::serve(&args, run))
    } else {
        Err(ErrorKind::PermissionDenied.into())
    };
    match result {
        Ok(code) => Some(code),
        Err(error) => {
            eprintln!("genoa-root-files: {error}");
            Some(1)
        }
    }
}

fn run(args: &[String]) -> root_protocol::channel::Outcome {
    use root_protocol::channel::Reply;
    let root = Root {
        dir: File::open("/")?,
        uid: Uid::ROOT,
        gid: Gid::ROOT,
    };
    if let [version, op] = args
        && version == VERSION
        && op == "install-clepsydre"
    {
        let dir = root.private_storage(Path::new("/var/lib/genoa-packages"), true)?;
        return crate::live_env::install_clepsydre_from_stdin(&dir).map(Reply::Changed);
    }
    if let [version, op, path] = args
        && version == VERSION
        && op == "migration-read"
    {
        let file = crate::traits::MigrationFile::parse(path)?;
        return Ok(Reply::Contents(root.read_migration(file)?));
    }
    if let [version, op, image, backup] = args
        && version == VERSION
        && op.starts_with("boot-")
    {
        let roots = if op == "boot-discard" {
            vec![]
        } else {
            crate::live_env::worker_boot_roots()?
        };
        return root
            .boot(op, image, backup, &roots, File::sync_all)
            .map(Reply::Changed);
    }
    let request = Request::parse(args)?;
    root.execute(&request, std::io::stdin().lock(), File::sync_all)
        .map(Reply::Changed)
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

    fn trusted_dir(&self, path: &Path) -> Result<File> {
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

    // Only fixed worker paths reach this function. Never adopt or repair
    // an existing private directory with unexpected ownership or permissions.
    fn private_storage(&self, path: &Path, create: bool) -> Result<File> {
        let parent = self.trusted_dir(path.parent().ok_or(ErrorKind::InvalidInput)?)?;
        let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
        let open = || {
            fs::openat(
                &parent,
                name,
                SAFE | OFlags::DIRECTORY | OFlags::RDONLY,
                Mode::empty(),
            )
            .map(File::from)
        };
        let dir = match open() {
            Ok(dir) => dir,
            Err(Errno::NOENT) if create => {
                fs::mkdirat(&parent, name, Mode::from_raw_mode(0o700))?;
                let dir = open()?;
                self.set_metadata(&dir, 0o700)?;
                dir.sync_all()?;
                parent.sync_all()?;
                dir
            }
            Err(e) => return Err(e.into()),
        };
        if !self.matches(&dir.metadata()?, 0o700) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(dir)
    }

    fn read_migration(&self, file: crate::traits::MigrationFile) -> Result<Option<String>> {
        let path = Path::new(file.path());
        let dir = match self.trusted_dir(path.parent().ok_or(ErrorKind::InvalidInput)?) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
        let Some(meta) = regular_entry(&dir, name)? else {
            return Ok(None);
        };
        if meta.uid() != self.uid.as_raw() || meta.mode() & 0o7022 != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let input = File::from(fs::openat(
            &dir,
            name,
            SAFE | OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )?);
        check_snapshot(Some(&meta), Some(&input.metadata()?))?;
        let mut text = String::new();
        (&input)
            .take(file.limit() as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > file.limit() {
            return Err(ErrorKind::InvalidData.into());
        }
        check_snapshot(Some(&meta), regular_entry(&dir, name)?.as_ref())?;
        Ok(Some(text))
    }

    fn walk(
        &self,
        req: &Request<'_>,
        created: &mut bool,
        sync_dir: fn(&File) -> Result<()>,
    ) -> Result<Option<File>> {
        let ensure = req.action == Action::Ensure;
        let target = if ensure {
            req.path
        } else {
            req.path.parent().ok_or(ErrorKind::InvalidInput)?
        };
        let mut dir = self.dir.try_clone()?;
        self.check_dir(&dir)?;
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
                    fs::mkdirat(&dir, part, Mode::from_raw_mode(0o700))?;
                    // Never adopt a pre-existing directory, including a raced mkdir.
                    *created = true;
                    let child = open()?;
                    self.set_metadata(&child, 0o755)?;
                    child.sync_all()?;
                    sync_dir(&dir)?;
                    child
                }
                Err(Errno::NOENT) if req.action == Action::Remove => {
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            };
            self.check_dir(&child)?;
            dir = child;
        }
        Ok(Some(dir))
    }

    fn execute(
        &self,
        req: &Request<'_>,
        source: impl Read,
        sync_dir: fn(&File) -> Result<()>,
    ) -> Outcome {
        let mut created = false;
        let Some(dir) = self.walk(req, &mut created, sync_dir).map_err(|e| {
            if created {
                Failure::Committed(e)
            } else {
                Failure::Rejected(e)
            }
        })?
        else {
            return Ok(false);
        };
        if req.action == Action::Ensure {
            return Ok(created);
        }
        let name = req
            .path
            .file_name()
            .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
        let old = inspect(&dir, name, req.action)?;
        match req.action {
            Action::Publish(_) | Action::Tlp => {
                let mode = if let Action::Publish(mode) = req.action {
                    mode
                } else {
                    0o644
                };
                let mut bytes = Vec::new();
                source.take(req.len + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != req.len {
                    return Err(Error::other("Root payload length mismatch").into());
                }
                if let Some(m) = &old
                    && m.is_file()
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
                    check_snapshot(Some(m), Some(&file.metadata()?))?;
                    if root_protocol::same_bytes(bytes.as_slice(), &file)? {
                        check_snapshot(Some(m), Some(&file.metadata()?))?;
                        check_snapshot(Some(m), inspect(&dir, name, req.action)?.as_ref())?;
                        return if req.action == Action::Tlp {
                            Ok(self.tlp_pending(&dir, false)?)
                        } else {
                            Ok(false)
                        };
                    }
                }
                if req.action == Action::Tlp {
                    // Record the need to activate before replacing the old entry.
                    self.tlp_pending(&dir, true)?;
                }
                self.publish(&dir, name, mode, &bytes, old.as_ref())?;
            }
            Action::Remove => {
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

    fn tlp_pending(&self, etc: &File, create: bool) -> Result<bool> {
        let name = Path::new(crate::traits::TLP_PENDING)
            .file_name()
            .ok_or(ErrorKind::InvalidInput)?;
        if let Some(meta) = regular_entry(etc, name)? {
            if !self.matches(&meta, 0o600) || meta.len() != 0 {
                return Err(ErrorKind::InvalidData.into());
            }
            return Ok(true);
        }
        if create {
            self.publish(etc, name, 0o600, &[], None)?;
            etc.sync_all()?;
        }
        Ok(create)
    }

    fn publish(
        &self,
        dir: &File,
        name: &OsStr,
        mode: u32,
        bytes: &[u8],
        old: Option<&Metadata>,
    ) -> Result<()> {
        staged_replace(dir, name, old, bytes.len() as u64, |file| {
            file.write_all(bytes)?;
            self.set_metadata(file, mode)
        })
    }
}

fn staged_replace(
    dir: &File,
    name: &OsStr,
    old: Option<&Metadata>,
    len: u64,
    write: impl FnOnce(&mut File) -> Result<()>,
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
        write(&mut file)?;
        file.sync_all()?;
        let m = file.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.len() != len {
            return Err(Error::other("Incomplete root stage"));
        }
        let current = if old.is_some_and(Metadata::is_symlink) {
            // Only the fixed TLP destination admits a legacy symlink snapshot.
            inspect(dir, name, Action::Tlp)?
        } else {
            regular_entry(dir, name)?
        };
        check_snapshot(Some(&m), regular_entry(dir, OsStr::new(&stage))?.as_ref())?;
        check_snapshot(old, current.as_ref())?;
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

fn regular_entry(dir: &File, name: &OsStr) -> Result<Option<Metadata>> {
    let entry = inspect(dir, name, Action::Remove)?;
    if entry.as_ref().is_some_and(|m| m.nlink() != 1) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(entry)
}

fn check_snapshot(expected: Option<&Metadata>, current: Option<&Metadata>) -> Result<()> {
    let identity = |m: &Metadata| {
        (
            m.dev(),
            m.ino(),
            m.mode(),
            m.nlink(),
            m.uid(),
            m.gid(),
            m.len(),
            m.ctime(),
            m.ctime_nsec(),
            m.mtime(),
            m.mtime_nsec(),
        )
    };
    if expected.map(identity) != current.map(identity) {
        return Err(Error::other("Destination changed during publication"));
    }
    Ok(())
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
        Action::Tlp => (m.is_symlink() || m.is_file()) && m.nlink() == 1,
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
mod tests;
