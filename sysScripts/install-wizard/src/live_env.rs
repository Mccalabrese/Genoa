use crate::traits::*;
use rustix::fs::{Mode, OFlags, open};
use std::env::var;
use std::fs;
use std::fs::{
    DirBuilder, File, Permissions, create_dir_all, metadata, read, read_dir, read_to_string,
    symlink_metadata, write,
};
use std::io::{Error, ErrorKind, Write};
use std::io::{Read, Seek};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tempfile::Builder as TempFileBuilder;
mod boot;
mod command;
mod root;

pub struct LiveEnv;

impl SystemProbe for LiveEnv {
    fn current_dir(&self) -> std::io::Result<PathBuf> {
        std::env::current_dir()
    }
    fn read_link(&self, path: &Path) -> std::io::Result<PathBuf> {
        fs::read_link(path)
    }
    fn list_paths(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
        read_dir(path)?
            .map(|entry| entry.map(|e| e.path()))
            .collect()
    }
    fn command_exists(&self, cmd: &str) -> bool {
        command::executable(cmd).is_some_and(|path| is_executable(&path))
    }
    fn read_file_to_string(&self, path: &Path) -> Result<String, Error> {
        read_to_string(path)
    }
    fn read_file_bytes(&self, path: &Path) -> Result<Vec<u8>, Error> {
        read(path)
    }
    fn read_small_file(&self, path: &Path, max_bytes: usize) -> std::io::Result<String> {
        let mut contents = String::new();
        File::open(path)?
            .take(max_bytes.saturating_add(1) as u64)
            .read_to_string(&mut contents)?;
        if contents.len() > max_bytes {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(contents)
    }
    fn get_env_var(&self, key: &str) -> Option<String> {
        var(key).ok()
    }
    fn path_exists(&self, path: &std::path::Path) -> bool {
        path.exists()
    }
    fn path_is_dir(&self, path: &std::path::Path) -> bool {
        path.is_dir()
    }
    fn directory_present(&self, path: &Path) -> Result<bool, Error> {
        match metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(Error::new(
                ErrorKind::NotADirectory,
                format!("{} is not a directory", path.display()),
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::new(
                e.kind(),
                format!("Cannot inspect {}: {e}", path.display()),
            )),
        }
    }
    fn list_dir_file_names(&self, path: &Path) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        for entry in read_dir(path)? {
            let entry = entry?;
            names.push(entry.file_name().into_string().map_err(|_| {
                Error::new(
                    ErrorKind::InvalidData,
                    format!("Invalid UTF-8 entry in {}", path.display()),
                )
            })?);
        }
        names.sort();
        Ok(names)
    }
    fn is_symlink(&self, path: &Path) -> bool {
        path.is_symlink()
    }
    fn is_regular_file(&self, path: &Path) -> std::io::Result<bool> {
        match symlink_metadata(path) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
}

fn backup_existing_destination(dest: &Path) -> Result<PathBuf, std::io::Error> {
    let parent = dest.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("symlink destination has no parent: {}", dest.display()),
        )
    })?;
    let file_name = dest.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("symlink destination has no file name: {}", dest.display()),
        )
    })?;

    // tempfile creates this directory atomically. Its random name means a
    // prior backup can never be overwritten by a later installer pass.
    let backup_dir = TempFileBuilder::new()
        .prefix(".genoa-backup-")
        .tempdir_in(parent)?
        .keep();
    let backup = backup_dir.join(file_name);
    if let Err(error) = fs::rename(dest, &backup) {
        let _ = fs::remove_dir(&backup_dir);
        return Err(std::io::Error::other(format!(
            "failed to back up {} to {}: {error}",
            dest.display(),
            backup.display()
        )));
    }
    Ok(backup)
}

impl UserConfig for LiveEnv {
    fn remove_user_file(&self, path: &Path) -> std::io::Result<()> {
        fs::remove_file(path)
    }
    fn create_user_link(&self, target: &Path, dest: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, dest)
    }
    fn backup_if_present(&self, dest: &Path) -> std::io::Result<Option<PathBuf>> {
        match symlink_metadata(dest) {
            Ok(_) => backup_existing_destination(dest).map(Some),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn copy_user_file(&self, src: &Path, dest: &Path, policy: CopyPolicy) -> std::io::Result<bool> {
        let meta = metadata(src)?;
        if !meta.is_file() {
            return Ok(false);
        }
        if policy == CopyPolicy::NewerExecutable {
            if meta.mode() & 0o111 == 0 {
                return Ok(false);
            }
            match metadata(dest) {
                Ok(existing) if existing.modified()? >= meta.modified()? => return Ok(false),
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        // Stage next to the destination. Never truncate a link target or remove
        // an installed binary until its replacement is complete.
        let parent = dest.parent().ok_or(ErrorKind::InvalidInput)?;
        if policy == CopyPolicy::MissingOnly && symlink_metadata(dest).is_ok() {
            return Ok(false);
        }
        let mut stage = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = File::open(src)?;
        std::io::copy(&mut input, stage.as_file_mut())?;
        stage
            .as_file()
            .set_permissions(input.metadata()?.permissions())?;
        stage.as_file().sync_all()?;
        if policy == CopyPolicy::MissingOnly {
            match stage.persist_noclobber(dest) {
                Ok(_) => {}
                Err(e) if e.error.kind() == ErrorKind::AlreadyExists => return Ok(false),
                Err(e) => return Err(e.error),
            }
        } else {
            stage.persist(dest).map_err(|e| e.error)?;
        }
        Ok(true)
    }

    fn write_string_to_file(&self, path: &str, content: &str) -> Result<(), std::io::Error> {
        let dest = Path::new(path);
        // Preserve user-managed symlink and hard-link semantics. A replacement
        // would break their link to the dotfiles checkout.
        match symlink_metadata(dest) {
            Ok(m)
                if m.is_file()
                    && m.nlink() == 1
                    && m.uid() == rustix::process::geteuid().as_raw()
                    && m.mode() & 0o7000 == 0 =>
            {
                let dir = dest
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                if temp.as_file().metadata()?.gid() != m.gid() {
                    return write(path, content);
                }
                temp.write_all(content.as_bytes())?;
                temp.as_file().set_permissions(m.permissions())?;
                temp.as_file().sync_all()?;
                temp.persist(dest).map_err(|e| e.error)?;
                File::open(dir)?.sync_all()
            }
            Ok(_) => write(path, content),
            Err(e) if e.kind() == ErrorKind::NotFound => write(path, content),
            Err(e) => Err(e),
        }
    }
    fn write_private_string_to_file(&self, path: &Path, content: &str) -> Result<(), Error> {
        let parent = path
            .parent()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Missing config parent"))?;
        let dir = private_dir(parent)?;
        // Keep both the temporary file and rename relative to this pinned directory.
        let anchored = std::path::PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let dest = anchored.join(path.file_name().ok_or(ErrorKind::InvalidInput)?);
        match symlink_metadata(&dest) {
            Ok(m) if !m.is_file() || m.uid() != rustix::process::geteuid().as_raw() => {
                return Err(ErrorKind::PermissionDenied.into());
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut temp_file = TempFileBuilder::new()
            .prefix(".config.toml.")
            .permissions(Permissions::from_mode(0o600))
            .tempfile_in(&anchored)?;
        temp_file.write_all(content.as_bytes())?;
        temp_file.as_file().sync_all()?;
        temp_file.persist(dest).map_err(|e| e.error)?;
        dir.sync_all()
    }
    fn create_dir_all(&self, path: &Path) -> Result<(), Error> {
        create_dir_all(path)
    }
    fn create_private_dir_all(&self, path: &Path) -> Result<(), Error> {
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700).create(path)
    }
    fn ensure_private_dir(&self, path: &Path) -> Result<(), Error> {
        match private_dir(path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.create_private_dir_all(path)?;
                private_dir(path).map(drop)
            }
            Err(e) => Err(e),
        }
    }
    fn private_file_needs_repair(&self, path: &Path) -> Result<bool, Error> {
        let metadata = symlink_metadata(path)?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(Error::other(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error::other(format!(
                "{} is not owned by the active user",
                path.display()
            )));
        }
        Ok(metadata.permissions().mode() & 0o077 != 0)
    }
    fn remove_dir_all(&self, path: &std::path::Path) -> Result<(), Error> {
        std::fs::remove_dir_all(path)
    }
    fn rename_path(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<(), std::io::Error> {
        std::fs::rename(from, to)
    }
}

impl UserCommands for LiveEnv {
    fn command_output_in_dir(
        &self,
        dir: &Path,
        cmd: &str,
        args: &[&str],
    ) -> std::io::Result<String> {
        command::output(command::build(cmd, args)?.current_dir(dir))
    }
    fn inhibit_sleep(&self, args: &[String]) -> std::io::Result<i32> {
        let status = command::system("systemd-inhibit")
            .args([
                "--what=sleep",
                "--mode=block",
                "--who=Genoa",
                "--why=Genoa is updating the system",
                "--",
            ])
            .arg(std::env::current_exe()?)
            .args(args)
            .status()?;
        Ok(status.code().unwrap_or(1))
    }

    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), Error> {
        command::run(&mut command::build(cmd, args)?)
    }
    fn command_output(&self, cmd: &str, args: &[&str]) -> std::io::Result<String> {
        command::output(&mut command::build(cmd, args)?)
    }
    fn run_cmd_ignore_err(&self, cmd: &str, args: &[&str]) -> std::io::Result<()> {
        let _ = command::build(cmd, args)?.status();
        Ok(())
    }
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> std::io::Result<()> {
        let _ = command::build(cmd, args)?
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Ok(())
    }
    fn run_cmd_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> std::io::Result<()> {
        command::run(command::build(cmd, args)?.current_dir(dir))
    }
}

mod system;

impl RootFiles for LiveEnv {
    fn install_string_to_root_file(
        &self,
        dest: &Path,
        content: &str,
        mode: &str,
    ) -> std::io::Result<bool> {
        let bits = root_mode(mode)?;
        root::check_parents(dest, false)?;
        if root_contents_match(dest, content, bits)? {
            return Ok(false);
        }
        let mut temp = tempfile::tempfile()?;
        temp.write_all(content.as_bytes())?;
        temp.rewind()?;
        root::publish(temp, dest, mode)?;
        Ok(true)
    }
    fn install_file_to_root(&self, source: &Path, dest: &Path, mode: &str) -> std::io::Result<()> {
        root_mode(mode)?;
        root::check_parents(dest, false)?;
        regular_destination(dest)?;
        let input = open_regular(source)?;
        root::publish(input, dest, mode)
    }
    fn create_root_dir_all(&self, path: &Path) -> std::io::Result<()> {
        root::check_parents(path, true)?;
        let name = root_path(path)?;
        match symlink_metadata(path) {
            Ok(meta) if !meta.is_dir() => return Err(ErrorKind::NotADirectory.into()),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        command::run(
            command::elevated("install")
                .args(["-d", "-m", "755", "-o", "root", "-g", "root", "--", name]),
        )
    }
    fn remove_root_regular_file(&self, path: &Path) -> std::io::Result<bool> {
        root::remove(path, false)
    }
    fn remove_root_symlink(&self, path: &Path) -> std::io::Result<bool> {
        root::remove(path, true)
    }
}

fn private_dir(path: &Path) -> std::io::Result<File> {
    let dir = File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = dir.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("{} is not owned by the active user", path.display()),
        ));
    }
    if meta.mode() & 0o7777 != 0o700 {
        dir.set_permissions(Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

fn open_regular(path: &Path) -> std::io::Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("Expected regular file at {}", path.display()),
        ));
    }
    Ok(file)
}

fn regular_destination(path: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(Error::new(
            ErrorKind::InvalidInput,
            format!("Expected a regular file at {}", path.display()),
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn root_contents_match(path: &Path, content: &str, mode: u32) -> std::io::Result<bool> {
    let Some(meta) = regular_destination(path)? else {
        return Ok(false);
    };
    if meta.uid() != 0
        || meta.gid() != 0
        || meta.mode() & 0o7777 != mode
        || meta.len() != content.len() as u64
    {
        return Ok(false);
    }
    match open_regular(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(meta.len().saturating_add(1))
                .read_to_end(&mut bytes)?;
            Ok(bytes == content.as_bytes())
        }
        // The installer runs unprivileged and cannot compare root-only backups.
        Err(e) if e.kind() == ErrorKind::PermissionDenied && mode == 0o600 => Ok(false),
        Err(e) => Err(e),
    }
}

// sudo and bootctl can both exit 1. Only accept explicit negative replies.
// A changed or localized diagnostic must fail closed rather than hide an error.
fn bootctl_result(
    option: &str,
    status: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> std::io::Result<Option<String>> {
    if status == Some(0) {
        return String::from_utf8(stdout.to_vec())
            .map(Some)
            .map_err(|e| Error::new(ErrorKind::InvalidData, e));
    }
    let diagnostic = String::from_utf8_lossy(stderr);
    if status == Some(1)
        && ((option == "is-installed" && stdout.trim_ascii() == b"no")
            || diagnostic
                .lines()
                .any(|line| line.starts_with("Couldn't find EFI system partition.")))
    {
        return Ok(None);
    }
    Err(Error::other(format!(
        "sudo bootctl {option} failed: {}",
        diagnostic.trim()
    )))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = metadata(path) else {
        return false;
    };
    metadata.is_file()
        && rustix::fs::accessat(
            rustix::fs::CWD,
            path,
            rustix::fs::Access::EXEC_OK,
            rustix::fs::AtFlags::EACCESS,
        )
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn make_executable(path: &Path) {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn firmware_probes_preserve_raw_bytes_and_distinguish_missing_paths() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("variable");
        assert!(LiveEnv.directory_present(dir.path()).unwrap());
        assert!(!LiveEnv.directory_present(&path).unwrap());
        assert_eq!(
            LiveEnv.read_file_bytes(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );

        let bytes = [0xff, 0, 0, 0, 1];
        fs::write(&path, bytes).unwrap();
        assert_eq!(LiveEnv.read_file_bytes(&path).unwrap(), bytes);
        assert_eq!(
            LiveEnv.directory_present(&path).unwrap_err().kind(),
            ErrorKind::NotADirectory
        );
    }

    #[test]
    fn bootctl_exit_one_is_not_sufficient_evidence_of_absence() {
        assert!(
            bootctl_result("is-installed", Some(1), b"no\n", b"")
                .unwrap()
                .is_none()
        );
        let absent = b"Couldn't find EFI system partition. It is recommended to mount it to /boot/ or /efi/.";
        assert!(
            bootctl_result("--print-boot-path", Some(1), b"", absent)
                .unwrap()
                .is_none()
        );
        for option in ["is-installed", "--print-boot-path", "--print-esp-path"] {
            for diagnostic in ["sudo: authentication failed", "Permission denied", ""] {
                assert!(bootctl_result(option, Some(1), b"", diagnostic.as_bytes()).is_err());
            }
        }
    }

    #[test]
    fn command_lookup_uses_the_system_directory() {
        assert!(LiveEnv.command_exists("install"));
        assert!(!LiveEnv.command_exists("./install"));
    }

    #[test]
    fn test_command_exists_absolute_path() {
        let temp_dir = TempDir::new().unwrap();
        let cmd_path = temp_dir.path().join("notexec");
        fs::write(&cmd_path, "noop").unwrap();

        let env = LiveEnv;
        let cmd = cmd_path.to_str().unwrap();
        assert!(!env.command_exists(cmd));

        make_executable(&cmd_path);
        assert!(env.command_exists(cmd));
    }

    #[test]
    fn cleanup_excludes_symlinks_and_special_files() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        let link = dir.path().join("link");
        let dangling = dir.path().join("dangling");
        let missing = dir.path().join("missing");
        let fifo = dir.path().join("fifo");
        fs::write(&file, "test").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        std::os::unix::fs::symlink(&missing, &dangling).unwrap();
        assert!(
            command::system("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );

        assert!(LiveEnv.is_regular_file(&file).unwrap());
        assert!(!LiveEnv.is_regular_file(&missing).unwrap());
        assert!(!LiveEnv.remove_root_regular_file(&missing).unwrap());
        for path in [dir.path(), &link, &dangling, &fifo] {
            assert!(!LiveEnv.is_regular_file(path).unwrap());
            let error = LiveEnv.remove_root_regular_file(path).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
            assert!(fs::symlink_metadata(path).is_ok());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "test");
    }

    #[test]
    fn private_config_paths_exclude_group_and_other_users() {
        let temp_dir = TempDir::new().unwrap();
        let config_dir = temp_dir.path().join("config/rust-dotfiles");
        let config_path = config_dir.join("config.toml");
        let env = LiveEnv;

        env.create_private_dir_all(&config_dir).unwrap();
        env.write_private_string_to_file(&config_path, "api_key = \"secret\"\n")
            .unwrap();

        assert_eq!(
            fs::metadata(&config_dir).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(
            fs::metadata(&config_path).unwrap().permissions().mode() & 0o077,
            0
        );
    }

    #[test]
    fn existing_private_paths_are_repaired_without_changing_their_contents() {
        let temp_dir = TempDir::new().unwrap();
        let config_dir = temp_dir.path().join("config/rust-dotfiles");
        let config_path = config_dir.join("config.toml");
        fs::create_dir_all(&config_dir).unwrap();
        fs::set_permissions(&config_dir, Permissions::from_mode(0o755)).unwrap();
        fs::write(&config_path, "api_key = \"secret\"\n").unwrap();
        fs::set_permissions(&config_path, Permissions::from_mode(0o644)).unwrap();
        let env = LiveEnv;

        env.ensure_private_dir(&config_dir).unwrap();
        assert!(env.private_file_needs_repair(&config_path).unwrap());
        let contents = fs::read_to_string(&config_path).unwrap();
        env.write_private_string_to_file(&config_path, &contents)
            .unwrap();

        assert_eq!(fs::read_to_string(&config_path).unwrap(), contents);
        assert_eq!(
            fs::metadata(&config_dir).unwrap().permissions().mode() & 0o077,
            0
        );
        assert!(!env.private_file_needs_repair(&config_path).unwrap());
    }
}

#[cfg(test)]
mod root_tests {
    use super::*;
    #[test]
    fn linked_user_configs_keep_their_link_and_regular_writes_keep_their_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        let link = tmp.path().join("link");
        write(&file, "first").unwrap();
        std::fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
        LiveEnv
            .write_string_to_file(file.to_str().unwrap(), "second")
            .unwrap();
        assert_eq!(metadata(&file).unwrap().mode() & 0o777, 0o640);
        std::os::unix::fs::symlink(&file, &link).unwrap();
        LiveEnv
            .write_string_to_file(link.to_str().unwrap(), "third")
            .unwrap();
        assert!(link.is_symlink());
        assert_eq!(read_to_string(&file).unwrap(), "third");
    }
    #[test]
    fn invalid_directory_entries_never_look_empty() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path().join(std::ffi::OsString::from_vec(vec![255])),
            "data",
        )
        .unwrap();
        assert_eq!(
            LiveEnv.list_dir_file_names(dir.path()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
    #[test]
    fn private_directories_reject_links_and_repair_missing_owner_bits() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        let link = tmp.path().join("other");
        LiveEnv.ensure_private_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        std::fs::set_permissions(&dir, Permissions::from_mode(0o500)).unwrap();
        assert!(LiveEnv.ensure_private_dir(&link).is_err());
        assert_eq!(metadata(&dir).unwrap().mode() & 0o777, 0o500);
        LiveEnv.ensure_private_dir(&dir).unwrap();
        assert_eq!(metadata(&dir).unwrap().mode() & 0o777, 0o700);
    }
    #[test]
    fn root_installs_reject_special_entries_and_metadata_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("wrapper");
        write(&file, "same").unwrap();
        std::fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        assert!(!root_contents_match(&file, "same", 0o755).unwrap());
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        for dest in [
            tmp.path(),
            &link,
            Path::new("relative"),
            Path::new("/etc/../tmp/file"),
        ] {
            assert!(
                LiveEnv
                    .install_string_to_root_file(dest, "same", "755")
                    .is_err()
            );
            assert!(LiveEnv.install_file_to_root(&file, dest, "755").is_err());
        }
        assert!(LiveEnv.install_file_to_root(&link, &file, "755").is_err());
    }
}
