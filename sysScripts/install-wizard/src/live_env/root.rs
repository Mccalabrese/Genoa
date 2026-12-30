//! Only operate below root-controlled directories. We assume other root processes
//! are trusted. These checks do not serialize competing administrators.
use super::command::{elevated, output as run};
use super::{regular_destination, root_mode, root_path};
use std::fs::{File, symlink_metadata};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

/// Walk from / so that no untrusted component can redirect a later lookup.
/// Only directory creation is allowed to encounter missing ancestors.
pub(super) fn check_parents(path: &Path, creating: bool) -> Result<()> {
    root_path(path)?;
    let mut parents = path.ancestors().skip(1).collect::<Vec<_>>();
    while let Some(dir) = parents.pop() {
        match symlink_metadata(dir) {
            Ok(m) if m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0 => {}
            Ok(_) => {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    format!("Untrusted root directory {}", dir.display()),
                ));
            }
            Err(e) if creating && e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn publish(source: File, dest: &Path, mode: &str) -> Result<()> {
    check_parents(dest, false)?;
    publish_with(source, dest, mode, (0, 0), elevated)
}

// Pass the open source on stdin. No elevated process resolves a user-owned
// build path or temporary filename. Use a sibling so rename stays on one mount.
fn publish_with(
    source: File,
    dest: &Path,
    mode: &str,
    owner: (u32, u32),
    command: fn(&str) -> Command,
) -> Result<()> {
    let bits = root_mode(mode)?;
    let len = source.metadata()?.len();
    let parent = dest.parent().ok_or(ErrorKind::InvalidInput)?;
    let template = parent.join(".genoa-install.XXXXXXXXXX");
    let output = run(command("mktemp").arg("--").arg(template))?;
    let stage = Path::new(output.strip_suffix('\n').ok_or(ErrorKind::InvalidData)?);
    if stage.parent() != Some(parent)
        || stage == dest
        || !stage
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|s| s.strip_prefix(".genoa-install."))
            .is_some_and(|s| s.len() == 10 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "Unexpected staging path",
        ));
    }
    let result = (|| {
        run(command("install")
            .args([
                "-T",
                "-m",
                mode,
                "-o",
                &owner.0.to_string(),
                "-g",
                &owner.1.to_string(),
                "--",
                "/dev/stdin",
            ])
            .arg(stage)
            .stdin(source))?;
        let meta = symlink_metadata(stage)?;
        if !meta.is_file()
            || meta.len() != len
            || meta.mode() & 0o7777 != bits
            || (meta.uid(), meta.gid()) != owner
        {
            return Err(Error::other(format!(
                "Incomplete installation of {}",
                dest.display()
            )));
        }
        run(command("sync").arg("--").arg(stage))?;
        regular_destination(dest)?;
        run(command("mv").args(["-fT", "--"]).arg(stage).arg(dest))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = run(command("rm").args(["-f", "--"]).arg(stage));
    }
    result?;
    run(command("sync").arg("--").arg(parent)).map_err(|e| {
        Error::other(format!(
            "Installed {} but failed to sync its directory: {e}",
            dest.display()
        ))
    })?;
    Ok(())
}

/// Removal never follows the last component. The caller specifies the only
/// acceptable entry type, keeping link retirement separate from regular files.
pub(super) fn remove(path: &Path, symlink: bool) -> Result<bool> {
    match check_parents(path, false) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        result => result?,
    }
    match symlink_metadata(path) {
        Ok(m) if (symlink && m.is_symlink()) || (!symlink && m.is_file()) => {}
        Ok(_) => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("Unexpected file type at {}", path.display()),
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    }
    run(elevated("rm").arg("--").arg(path))?;
    run(elevated("sync")
        .arg("--")
        .arg(path.parent().ok_or(ErrorKind::InvalidInput)?))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn local(program: &str) -> Command {
        super::super::command::system(program)
    }
    fn fail_before_rename(program: &str) -> Command {
        if program == "mv" {
            local("false")
        } else {
            local(program)
        }
    }
    #[test]
    fn staged_copy_survives_source_rename_and_preserves_old_file_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source");
        let dst = tmp.path().join("dest");
        fs::write(&src, [0, 255, 1]).unwrap();
        fs::write(&dst, "original").unwrap();
        let meta = fs::metadata(&dst).unwrap();
        let owner = (meta.uid(), meta.gid());
        assert!(
            publish_with(
                File::open(&src).unwrap(),
                &dst,
                "644",
                owner,
                fail_before_rename
            )
            .is_err()
        );
        assert_eq!(fs::read(&dst).unwrap(), b"original");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
        let input = File::open(&src).unwrap();
        fs::remove_file(&src).unwrap();
        fs::write(&src, "different").unwrap();
        publish_with(input, &dst, "755", owner, local).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), [0, 255, 1]);
        assert_eq!(fs::metadata(&dst).unwrap().mode() & 0o7777, 0o755);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
    #[test]
    fn no_privileged_writes_under_a_user_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_parents(&dir.path().join("dest"), false).is_err());
    }
}
