//! Only the worker can install the bundled dependency. Verify the private
//! staged copy with the compiled digest before handing it to Pacman.
use super::command;
use crate::root_protocol::{Failure, Outcome};
use std::fs::File;
use std::io::{self, Error, ErrorKind, Read, Seek};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Stdio;

pub(super) const MAX_SIZE: u64 = 256 * 1024 * 1024;

pub(crate) fn install_clepsydre_from_stdin(dir: &File) -> Outcome {
    install(
        dir,
        io::stdin().lock(),
        crate::update::CLEPSYDRE_PACKAGE_SHA256,
        |path| {
            command::run(
                command::system("pacman")
                    .args(["-U", "--needed", "--noconfirm", "--"])
                    .arg(path)
                    .stdin(Stdio::null()),
            )
        },
    )
}

fn install(
    dir: &File,
    input: impl Read,
    expected: &str,
    pacman: impl FnOnce(&Path) -> io::Result<()>,
) -> Outcome {
    let anchored = format!("/proc/self/fd/{}", dir.as_raw_fd());
    let mut archive = tempfile::Builder::new()
        .prefix("clepsydre-")
        .suffix(".pkg.tar.zst")
        .tempfile_in(&anchored)?;
    let size = io::copy(&mut input.take(MAX_SIZE + 1), archive.as_file_mut())?;
    if size == 0 || size > MAX_SIZE {
        return Err(Error::from(ErrorKind::InvalidData).into());
    }
    archive.as_file().sync_all()?;
    archive.as_file_mut().rewind()?;
    let digest =
        command::output(command::system("sha256sum").stdin(archive.as_file().try_clone()?))?;
    if digest.split_ascii_whitespace().next() != Some(expected) {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "Clepsydre package checksum mismatch",
        )
        .into());
    }
    // Pacman cannot use /proc/self/fd paths belonging to this process. Resolve
    // the verified root-only directory, never the caller's download location.
    let path = archive.path().canonicalize()?;
    let result = pacman(&path).map_err(Failure::Unconfirmed);
    if let Err(error) = archive.close() {
        eprintln!(
            "Failed to remove private package {}: {error}",
            path.display()
        );
    }
    result.map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mismatch_stops_before_pacman_and_cleans_stage() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in [&b"bad"[..], &b""[..]] {
            let result = install(
                &File::open(dir.path()).unwrap(),
                bytes,
                crate::update::CLEPSYDRE_PACKAGE_SHA256,
                |_| panic!("unverified package"),
            );
            assert!(matches!(result,Err(Failure::Rejected(e)) if e.kind()==ErrorKind::InvalidData));
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn pacman_only_receives_the_verified_copy_and_failed_transactions_are_uncertain() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input");
        std::fs::write(&file, b"abc").unwrap();
        let input = File::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, b"replacement").unwrap();
        let result = install(
            &File::open(dir.path()).unwrap(),
            input,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            |path| {
                assert_eq!(path.parent().unwrap(), dir.path());
                assert_eq!(path.metadata()?.mode() & 0o7777, 0o600);
                assert_eq!(std::fs::read(path)?, b"abc");
                Err(Error::other("pacman failed"))
            },
        );
        assert!(matches!(result, Err(Failure::Unconfirmed(_))));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
