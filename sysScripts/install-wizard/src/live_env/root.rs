//! Bootstrap once from the running installer, then use a single authenticated
//! worker per operation. No sudoers exception: the worker installs executable
//! code, so authorization to invoke it is equivalent to full root access.
use super::command;
use crate::root_protocol::channel::Reply;
use crate::root_protocol::{self, Action, Failure, HELPER, Request};
use std::fs::{File, symlink_metadata};
use std::io::{Error, ErrorKind, Read, Result};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Stdio;

pub(super) fn request(action: Action, path: &Path, source: Option<File>) -> Result<bool> {
    let len = match &source {
        Some(file) => file.metadata()?.len(),
        None => 0,
    };
    let req = Request::new(action, path, len)?;
    transact(&req.args(), source)
}

pub(super) fn transact(args: &[String], source: Option<File>) -> Result<bool> {
    match exchange(args, source)? {
        Reply::Changed(changed) => Ok(changed),
        Reply::Contents(_) => Err(Failure::Unconfirmed(ErrorKind::InvalidData.into()).into_io()),
    }
}

pub(super) fn migration(file: crate::traits::MigrationFile) -> Result<Option<String>> {
    match exchange(
        &[
            root_protocol::VERSION.into(),
            "migration-read".into(),
            file.path().into(),
        ],
        None,
    )? {
        Reply::Contents(contents) if contents.as_ref().is_none_or(|s| s.len() <= file.limit()) => {
            Ok(contents)
        }
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

fn exchange(args: &[String], source: Option<File>) -> Result<Reply> {
    let mut cmd = command::system("sudo");
    cmd.args(["--", HELPER])
        .args(args)
        .stdin(source.map_or_else(Stdio::null, Stdio::from));
    root_protocol::channel::invoke(&mut cmd).map_err(|e| e.context(&args.join(" ")).into_io())
}

// Only the fixed bootstrap path needs to be searchable by the caller.
// No unprivileged metadata probes are made on worker request destinations.
fn prepare_directory(parent: &Path) -> Result<()> {
    let mut dirs = parent.ancestors().collect::<Vec<_>>();
    while let Some(dir) = dirs.pop() {
        let meta = match symlink_metadata(dir) {
            Ok(m) => m,
            // A minimal system may lack /usr/local/bin. Create one missing
            // component at a time. Plain mkdir fails if a directory appeared.
            Err(e) if e.kind() == ErrorKind::NotFound && dir.starts_with("/usr/local") => {
                command::run(
                    command::elevated("mkdir")
                        .args(["-m", "755", "--"])
                        .arg(dir),
                )?;
                let m = symlink_metadata(dir)?;
                if m.gid() != 0 || m.mode() & 0o7777 != 0o755 {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                File::open(dir.parent().ok_or(ErrorKind::InvalidInput)?)?.sync_all()?;
                m
            }
            Err(e) => return Err(e),
        };
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                format!("Untrusted helper directory {}", dir.display()),
            ));
        }
    }
    Ok(())
}

fn verified_copy(path: &Path) -> Result<Option<File>> {
    let m = match symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !m.is_file() || m.nlink() != 1 || m.uid() != 0 || m.gid() != 0 || m.mode() & 0o7777 != 0o755
    {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("Untrusted helper {}", path.display()),
        ));
    }
    let running = File::open("/proc/self/exe")?;
    let mut copy = super::open_regular(path)?;
    if copy.metadata()?.len() != running.metadata()?.len() {
        return Ok(None);
    }
    Ok(root_protocol::same_bytes(running, &mut copy)?.then_some(copy))
}

pub(super) fn prepare() -> Result<()> {
    let dest = Path::new(HELPER);
    let parent = dest.parent().ok_or(ErrorKind::InvalidInput)?;
    prepare_directory(parent)?;
    if verified_copy(dest)?.is_some() {
        return Ok(());
    }

    // Keep the previous worker intact until we have verified and synced its
    // replacement. No privileged command resolves a Cargo or checkout path.
    let mut nonce = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let stage = parent.join(format!(
        ".genoa-root-files.{:032x}",
        u128::from_ne_bytes(nonce)
    ));
    match symlink_metadata(&stage) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
    }
    let result = (|| {
        command::run(
            command::elevated("install")
                .args([
                    "-T",
                    "-o",
                    "root",
                    "-g",
                    "root",
                    "-m",
                    "755",
                    "--",
                    "/dev/stdin",
                ])
                .arg(&stage)
                .stdin(File::open("/proc/self/exe")?),
        )?;
        verified_copy(&stage)?
            .ok_or_else(|| Error::other("Helper differs from running installer"))?
            .sync_all()?;
        command::run(
            command::elevated("mv")
                .args(["-fT", "--"])
                .arg(&stage)
                .arg(dest),
        )
    })();
    if let Err(error) = result {
        if symlink_metadata(&stage).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            return Err(error);
        }
        if let Err(cleanup) = command::run(command::elevated("rm").args(["-f", "--"]).arg(&stage)) {
            return Err(Error::other(format!(
                "{error}. Cleanup of {} failed: {cleanup}",
                stage.display()
            )));
        }
        return Err(error);
    }
    File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| Error::other(Failure::Committed(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_copy_is_compared_byte_for_byte_and_untrusted_entries_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("helper");
        std::fs::write(&file, vec![42u8; 16385]).unwrap();
        let compare =
            |bytes: &[u8]| root_protocol::same_bytes(bytes, File::open(&file).unwrap()).unwrap();
        let mut bytes = vec![42u8; 16385];
        assert!(compare(&bytes));
        assert!(!compare(&bytes[..16384]));
        bytes[16384] = 43;
        assert!(!compare(&bytes));
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(verified_copy(&link).is_err());
        assert!(verified_copy(&file).is_err());
    }
}
