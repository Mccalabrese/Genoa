//! Bootstrap once from the running installer, then use a single authenticated
//! worker per operation. No sudoers exception: the worker installs executable
//! code, so authorization to invoke it is equivalent to full root access.
use super::command;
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
    let child = command::system("sudo")
        .args(["--", HELPER])
        .args(req.args())
        .stdin(source.map_or_else(Stdio::null, Stdio::from))
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let output = child
        .wait_with_output()
        .map_err(|e| Error::other(Failure::Unconfirmed(e)))?;
    let detail = Error::other(format!(
        "{action:?} at {} ({})",
        path.display(),
        output.status
    ));
    root_protocol::decode(output.status.success(), &output.stdout, detail).map_err(Error::other)
}

// Only the fixed bootstrap path needs to be searchable by the caller.
// No unprivileged metadata probes are made on worker request destinations.
fn check_directory(parent: &Path) -> Result<()> {
    let mut dirs = parent.ancestors().collect::<Vec<_>>();
    while let Some(dir) = dirs.pop() {
        let meta = symlink_metadata(dir)?;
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
    let mut running = File::open("/proc/self/exe")?;
    let mut copy = super::open_regular(path)?;
    if copy.metadata()?.len() != running.metadata()?.len() {
        return Ok(None);
    }
    let mut a = [0; 16384];
    let mut b = [0; 16384];
    loop {
        let n = running.read(&mut a)?;
        if n == 0 {
            return Ok(Some(copy));
        }
        copy.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(None);
        }
    }
}

pub(super) fn prepare() -> Result<()> {
    let dest = Path::new(HELPER);
    let parent = dest.parent().ok_or(ErrorKind::InvalidInput)?;
    check_directory(parent)?;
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
    if stage.try_exists()? {
        return Err(ErrorKind::AlreadyExists.into());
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
