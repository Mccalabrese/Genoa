use crate::traits::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{Error, ErrorKind};
use std::path::Path;

fn key(path: &Path) -> std::io::Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Invalid path"))
}

fn move_entries<T>(entries: &mut HashMap<String, T>, from: &Path, to: &Path) {
    let moves: Vec<_> = entries
        .keys()
        .filter_map(|k| {
            let suffix = Path::new(k).strip_prefix(from).ok()?;
            let dest = if suffix.as_os_str().is_empty() {
                to.to_owned()
            } else {
                to.join(suffix)
            };
            Some((k.clone(), dest.to_string_lossy().into_owned()))
        })
        .collect();
    for (old, new) in moves {
        if let Some(value) = entries.remove(&old) {
            entries.insert(new, value);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Operation {
    PublishRootFile {
        destination: std::path::PathBuf,
        mode: u32,
    },
    CreateRootDirectory(std::path::PathBuf),
    RemoveRootFile(std::path::PathBuf),
    RemoveRootSymlink(std::path::PathBuf),
    RebuildAll,
    Command(String, Vec<String>),
}

impl Operation {
    pub fn publish(dest: impl Into<std::path::PathBuf>, mode: u32) -> Self {
        Self::PublishRootFile {
            destination: dest.into(),
            mode,
        }
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub struct MockEnv {
    pub operations: RefCell<Vec<Operation>>,
    failures: RefCell<HashSet<Operation>>,
    pub binary_files: RefCell<HashMap<String, Vec<u8>>>,
    pub modes: RefCell<HashMap<String, u32>>,
    pub owners: RefCell<HashMap<String, (u32, u32)>>,
    pub absent_bootctl: RefCell<HashSet<String>>,
    pub working_dirs: RefCell<Vec<std::path::PathBuf>>,
    pub env_vars: std::collections::HashMap<String, String>,
    pub available_commands: HashSet<String>,
    pub unreadable_files: HashSet<String>,
    pub installed_packages: HashSet<String>,
    pub failing_commands: RefCell<HashSet<(String, Vec<String>)>>,
    pub cmd_log: RefCell<Vec<(String, Vec<String>)>>,
    pub command_outputs: RefCell<std::collections::HashMap<(String, Vec<String>), String>>,
    pub mock_files: RefCell<std::collections::HashMap<String, String>>,
    pub edit_during_rebuild: RefCell<Option<(String, String)>>,
    pub mock_dirs: RefCell<HashSet<String>>,
    pub symlink_paths: RefCell<std::collections::HashMap<String, String>>,
}

impl MockEnv {
    pub fn fail_next(&self, op: Operation) {
        self.failures.borrow_mut().insert(op);
    }
    fn record(&self, op: Operation) -> std::io::Result<()> {
        let fail = self.failures.borrow_mut().remove(&op);
        self.operations.borrow_mut().push(op);
        if fail {
            return Err(Error::other("Injected operation failure"));
        }
        Ok(())
    }

    fn package_probe(&self, option: &str, target: &str) -> std::io::Result<bool> {
        let key = (
            "pacman".into(),
            vec![option.into(), "--".into(), target.into()],
        );
        if self.failing_commands.borrow().contains(&key) {
            return Err(Error::other("Pacman query failed"));
        }
        Ok(self.installed_packages.contains(target))
    }

    pub fn with_mkinitcpio() -> Self {
        let mut env = Self::default();
        env.available_commands.insert("mkinitcpio".into());
        env
    }

    pub fn with_systemd_boot() -> Self {
        let env = Self::with_mkinitcpio();
        env.absent_bootctl.borrow_mut().extend([
            "is-installed".into(),
            "--print-esp-path".into(),
            "--print-boot-path".into(),
        ]);
        crate::kernel::mock_firmware(&env, 0);
        env.mock_output("sudo", crate::kernel::inputs::GRUB_LOCATIONS, "");
        env.mock_output(
            "sha256sum",
            &["--", crate::kernel::inputs::CMDLINE],
            &"a".repeat(64),
        );
        let mut bytes = vec![6, 0, 0, 0];
        bytes.extend(
            "systemd-boot 263\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        env.mock_files.borrow_mut().insert(
            crate::kernel::inputs::LOADER_INFO.into(),
            String::from_utf8(bytes).unwrap(),
        );
        env
    }

    pub fn mock_output(&self, cmd: &str, args: &[&str], output: &str) {
        self.command_outputs.borrow_mut().insert(
            (
                cmd.into(),
                args.iter().map(|arg| (*arg).to_owned()).collect(),
            ),
            output.into(),
        );
    }

    pub fn with_conventional_image() -> Self {
        let env = Self::with_systemd_boot();
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default)\ndefault_image=/boot/initramfs-linux.img\n".into(),
        );
        env
    }

    pub fn with_uki() -> Self {
        let mut env = Self::with_systemd_boot();
        env.available_commands.insert("bootctl".into());
        env.mock_output("sudo", &["bootctl", "--print-boot-path"], "/boot");
        for dir in ["/boot", "/boot/EFI/Linux"] {
            env.mock_output("sudo", &["realpath", "-e", "--", dir], dir);
        }
        env.mock_dirs
            .borrow_mut()
            .insert("/etc/mkinitcpio.d".into());
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=('default')\ndefault_uki=/boot/EFI/Linux/arch-linux.efi\n".into(),
        );
        env.command_outputs.borrow_mut().insert(
            (
                "sudo".into(),
                vec!["bootctl".into(), "--print-stub-path".into()],
            ),
            "/boot/EFI/Linux/arch-linux.efi\n".into(),
        );
        env
    }
}

impl SystemProbe for MockEnv {
    fn command_exists(&self, cmd: &str) -> bool {
        self.available_commands.contains(cmd)
    }
    fn read_file_to_string(&self, path: &std::path::Path) -> Result<String, std::io::Error> {
        String::from_utf8(self.read_file_bytes(path)?)
            .map_err(|e| Error::new(ErrorKind::InvalidData, e))
    }
    fn read_file_bytes(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        let name = key(path)?;
        if self.unreadable_files.contains(name) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if let Some(data) = self.binary_files.borrow().get(name) {
            return Ok(data.clone());
        }
        self.mock_files
            .borrow()
            .get(name)
            .map(|s| s.as_bytes().to_vec())
            .ok_or_else(|| ErrorKind::NotFound.into())
    }
    fn read_small_file(&self, path: &std::path::Path, max_bytes: usize) -> std::io::Result<String> {
        let contents = self.read_file_to_string(path)?;
        if contents.len() > max_bytes {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(contents)
    }
    fn get_env_var(&self, key: &str) -> Option<String> {
        self.env_vars.get(key).cloned()
    }
    fn path_exists(&self, path: &std::path::Path) -> bool {
        self.is_regular_file(path).unwrap_or(false)
            || self.path_is_dir(path)
            || self
                .symlink_paths
                .borrow()
                .get(path.to_str().unwrap_or_default())
                .is_some_and(|p| {
                    self.mock_files.borrow().contains_key(p)
                        || self.mock_dirs.borrow().contains(p)
                        || self.binary_files.borrow().contains_key(p)
                })
    }
    fn path_is_dir(&self, path: &Path) -> bool {
        let Ok(name) = key(path) else {
            return false;
        };
        let prefix = format!("{}/", name.trim_end_matches('/'));
        self.mock_dirs.borrow().contains(name)
            || self
                .mock_files
                .borrow()
                .keys()
                .chain(self.binary_files.borrow().keys())
                .chain(self.symlink_paths.borrow().keys())
                .chain(self.mock_dirs.borrow().iter())
                .any(|p| p.starts_with(&prefix))
    }
    fn directory_present(&self, path: &std::path::Path) -> std::io::Result<bool> {
        if path
            .to_str()
            .is_some_and(|p| self.unreadable_files.contains(p))
        {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }

        if self.path_is_dir(path) {
            Ok(true)
        } else if self.path_exists(path) {
            Err(std::io::ErrorKind::NotADirectory.into())
        } else {
            Ok(false)
        }
    }
    fn list_dir_file_names(&self, path: &std::path::Path) -> Result<Vec<String>, std::io::Error> {
        let path_str = path
            .to_str()
            .ok_or_else(|| std::io::Error::other("Invalid directory path"))?;
        let prefix = format!("{}/", path_str.trim_end_matches('/'));
        if self.unreadable_files.contains(path_str) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        if !self.directory_present(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        let files = self.mock_files.borrow();
        let mut names = Vec::new();

        for key in files
            .keys()
            .chain(self.binary_files.borrow().keys())
            .chain(self.mock_dirs.borrow().iter())
            .chain(self.symlink_paths.borrow().keys())
        {
            if let Some(remainder) = key.strip_prefix(&prefix)
                && let Some(name) = remainder.split('/').next()
                && !name.is_empty()
            {
                names.push(name.to_string());
            }
        }

        names.sort();
        names.dedup();
        Ok(names)
    }
    fn is_symlink(&self, path: &std::path::Path) -> bool {
        path.to_str()
            .map(|p| self.symlink_paths.borrow().contains_key(p))
            .unwrap_or(false)
    }
    fn is_regular_file(&self, path: &std::path::Path) -> std::io::Result<bool> {
        Ok(!self.is_symlink(path)
            && path.to_str().is_some_and(|p| {
                self.mock_files.borrow().contains_key(p)
                    || self.binary_files.borrow().contains_key(p)
            }))
    }
}

impl UserConfig for MockEnv {
    fn write_string_to_file(&self, path: &str, content: &str) -> Result<(), std::io::Error> {
        self.binary_files.borrow_mut().remove(path);
        self.mock_files
            .borrow_mut()
            .insert(path.to_string(), content.to_string());
        Ok(())
    }
    fn write_private_string_to_file(
        &self,
        path: &std::path::Path,
        content: &str,
    ) -> Result<(), std::io::Error> {
        let path = path
            .to_str()
            .ok_or_else(|| std::io::Error::other("Invalid private file path"))?;
        self.write_string_to_file(path, content)?;
        self.modes.borrow_mut().insert(path.into(), 0o600);
        self.owners.borrow_mut().insert(path.into(), (1000, 1000));
        Ok(())
    }
    fn create_dir_all(&self, path: &Path) -> std::io::Result<()> {
        for dir in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            if self.is_regular_file(dir)? || self.is_symlink(dir) {
                return Err(ErrorKind::NotADirectory.into());
            }
        }
        for dir in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            self.mock_dirs.borrow_mut().insert(key(dir)?.into());
        }
        Ok(())
    }
    fn create_private_dir_all(&self, path: &Path) -> std::io::Result<()> {
        let new: Vec<_> = path
            .ancestors()
            .filter(|p| !p.as_os_str().is_empty() && !self.path_exists(p))
            .collect();
        self.create_dir_all(path)?;
        for dir in new {
            self.modes.borrow_mut().insert(key(dir)?.into(), 0o700);
        }
        Ok(())
    }
    fn ensure_private_dir(&self, path: &Path) -> std::io::Result<()> {
        let name = key(path)?;
        if self
            .owners
            .borrow()
            .get(name)
            .is_some_and(|owner| owner.0 != 1000)
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.create_private_dir_all(path)?;
        self.modes.borrow_mut().insert(name.into(), 0o700);
        Ok(())
    }
    fn private_file_needs_repair(&self, path: &Path) -> std::io::Result<bool> {
        let name = key(path)?;
        if self.is_symlink(path) || self.path_is_dir(path) {
            return Err(ErrorKind::InvalidInput.into());
        }
        if !self.is_regular_file(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        if self
            .owners
            .borrow()
            .get(name)
            .is_some_and(|owner| owner.0 != 1000)
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(self
            .modes
            .borrow()
            .get(name)
            .is_some_and(|mode| mode & 0o077 != 0))
    }
    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
        if self.is_symlink(path) {
            self.symlink_paths.borrow_mut().remove(key(path)?);
            return Ok(());
        }
        if !self.directory_present(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        let keep = |k: &String| !Path::new(k).starts_with(path);
        self.mock_files.borrow_mut().retain(|k, _| keep(k));
        self.binary_files.borrow_mut().retain(|k, _| keep(k));
        self.symlink_paths.borrow_mut().retain(|k, _| keep(k));
        self.modes.borrow_mut().retain(|k, _| keep(k));
        self.owners.borrow_mut().retain(|k, _| keep(k));
        self.mock_dirs.borrow_mut().retain(keep);
        Ok(())
    }
    fn rename_path(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        key(from)?;
        key(to)?;
        if !self.path_exists(from) && !self.is_symlink(from) {
            return Err(ErrorKind::NotFound.into());
        }
        if from == to {
            return Ok(());
        }
        if to.starts_with(from) {
            return Err(ErrorKind::InvalidInput.into());
        }
        if self.path_is_dir(to)
            && (!self.path_is_dir(from) || !self.list_dir_file_names(to)?.is_empty())
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if self.path_is_dir(from) && self.is_regular_file(to)? {
            return Err(ErrorKind::NotADirectory.into());
        }
        let dest = key(to)?;
        self.mock_files.borrow_mut().remove(dest);
        self.binary_files.borrow_mut().remove(dest);
        self.symlink_paths.borrow_mut().remove(dest);
        self.modes.borrow_mut().remove(dest);
        self.owners.borrow_mut().remove(dest);
        move_entries(&mut self.mock_files.borrow_mut(), from, to);
        move_entries(&mut self.binary_files.borrow_mut(), from, to);
        move_entries(&mut self.symlink_paths.borrow_mut(), from, to);
        move_entries(&mut self.modes.borrow_mut(), from, to);
        move_entries(&mut self.owners.borrow_mut(), from, to);
        let mut dirs = self.mock_dirs.borrow_mut();
        *dirs = dirs
            .drain()
            .map(|d| match Path::new(&d).strip_prefix(from) {
                Ok(suffix) if suffix.as_os_str().is_empty() => dest.to_owned(),
                Ok(suffix) => to.join(suffix).to_string_lossy().into_owned(),
                Err(_) => d,
            })
            .collect();
        Ok(())
    }
}

impl UserCommands for MockEnv {
    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        crate::live_env::command::build(cmd, args)?;
        let command = (
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        self.record(match (cmd, args) {
            ("sudo", ["mkinitcpio", "-P"]) => Operation::RebuildAll,
            ("sudo", ["rm", "-f", "/etc/tlp.conf"]) => {
                Operation::RemoveRootSymlink("/etc/tlp.conf".into())
            }
            _ => Operation::Command(command.0.clone(), command.1.clone()),
        })?;
        self.cmd_log.borrow_mut().push(command.clone());
        if self.failing_commands.borrow().contains(&command) {
            return Err(std::io::Error::other(format!(
                "Mocked command failed: {cmd} {args:?}"
            )));
        }
        if cmd == "sudo"
            && let ["rm", "-f", path] = args
        {
            self.symlink_paths.borrow_mut().remove(*path);
            self.mock_files.borrow_mut().remove(*path);
        }
        if cmd == "sudo"
            && args == ["mkinitcpio", "-P"]
            && let Some((path, text)) = self.edit_during_rebuild.take()
        {
            self.mock_files.borrow_mut().insert(path, text);
        }
        Ok(())
    }
    fn command_output(&self, cmd: &str, args: &[&str]) -> Result<String, std::io::Error> {
        crate::live_env::command::build(cmd, args)?;
        let key = (
            cmd.to_string(),
            args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
        );
        if self.failing_commands.borrow().contains(&key) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        self.command_outputs
            .borrow()
            .get(&key)
            .cloned()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("No mocked output for {cmd} {args:?}"),
                )
            })
    }
    fn run_cmd_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        let _ = self.run_cmd(cmd, args);
        Ok(())
    }
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        let _ = self.run_cmd(cmd, args);
        Ok(())
    }
    fn run_cmd_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> std::io::Result<()> {
        self.working_dirs.borrow_mut().push(dir.to_owned());
        if !self.directory_present(dir)? {
            return Err(ErrorKind::NotFound.into());
        }
        self.run_cmd(cmd, args)
    }
}

impl PackageManager for MockEnv {
    fn is_package_installed(&self, package: &str) -> std::io::Result<bool> {
        self.package_probe("-Q", package)
    }
    fn dependency_satisfied(&self, dependency: &str) -> std::io::Result<bool> {
        self.package_probe("-T", dependency)
    }
}

impl RootFiles for MockEnv {
    fn install_string_to_root_file(
        &self,
        dest_path: &std::path::Path,
        content: &str,
        mode: &str,
    ) -> Result<bool, std::io::Error> {
        let path_str = root_path(dest_path)?;
        let bits = root_mode(mode)?;
        if self.is_symlink(dest_path) || self.path_is_dir(dest_path) {
            return Err(ErrorKind::InvalidInput.into());
        }
        if let Some(existing_content) = self.mock_files.borrow().get(path_str)
            && existing_content == content
            && self
                .owners
                .borrow()
                .get(path_str)
                .is_none_or(|o| *o == (0, 0))
            && self.modes.borrow().get(path_str).is_none_or(|m| *m == bits)
        {
            return Ok(false);
        }
        self.record(Operation::publish(dest_path, bits))?;
        self.write_string_to_file(path_str, content)?;
        self.owners.borrow_mut().insert(path_str.into(), (0, 0));
        self.modes.borrow_mut().insert(path_str.into(), bits);
        Ok(true)
    }
    fn install_file_to_root(
        &self,
        source_path: &std::path::Path,
        dest_path: &std::path::Path,
        mode: &str,
    ) -> Result<(), std::io::Error> {
        if !self.is_regular_file(source_path)? {
            return Err(ErrorKind::NotFound.into());
        }
        let bytes = self.read_file_bytes(source_path)?;
        let dest = root_path(dest_path)?;
        let bits = root_mode(mode)?;
        if self.is_symlink(dest_path) || self.path_is_dir(dest_path) {
            return Err(ErrorKind::InvalidInput.into());
        }
        self.record(Operation::publish(dest_path, bits))?;
        self.owners.borrow_mut().insert(dest.into(), (0, 0));
        self.modes.borrow_mut().insert(dest.into(), bits);
        match String::from_utf8(bytes) {
            Ok(text) => self.write_string_to_file(dest, &text)?,
            Err(e) => {
                self.mock_files.borrow_mut().remove(dest);
                self.binary_files
                    .borrow_mut()
                    .insert(dest.into(), e.into_bytes());
            }
        }
        Ok(())
    }
    fn create_root_dir_all(&self, path: &Path) -> std::io::Result<()> {
        self.record(Operation::CreateRootDirectory(root_path(path)?.into()))?;
        let changed: Vec<_> = path
            .ancestors()
            .filter(|dir| *dir == path || !self.path_exists(dir))
            .collect();
        self.create_dir_all(path)?;
        for dir in changed {
            self.modes.borrow_mut().insert(key(dir)?.into(), 0o755);
            self.owners.borrow_mut().insert(key(dir)?.into(), (0, 0));
        }
        Ok(())
    }
    fn remove_root_regular_file(&self, path: &std::path::Path) -> std::io::Result<bool> {
        let path_str = root_path(path)?;
        if self.is_symlink(path) || self.path_is_dir(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Refusing to remove non-regular file: {}", path.display()),
            ));
        }
        if !self.is_regular_file(path)? {
            return Ok(false);
        }
        self.record(Operation::RemoveRootFile(path.into()))?;
        self.mock_files.borrow_mut().remove(path_str);
        self.binary_files.borrow_mut().remove(path_str);
        self.modes.borrow_mut().remove(path_str);
        self.owners.borrow_mut().remove(path_str);
        Ok(true)
    }
}

impl SystemServices for MockEnv {
    fn reboot(&self) -> std::io::Result<()> {
        self.run_cmd("sudo", &["reboot"])
    }
}

impl BootManager for MockEnv {
    fn bootctl_probe(&self, option: &str) -> std::io::Result<Option<String>> {
        let key = ("sudo".into(), vec!["bootctl".into(), option.into()]);
        if self.failing_commands.borrow().contains(&key) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        if let Some(output) = self.command_outputs.borrow().get(&key) {
            Ok(Some(output.clone()))
        } else if self.absent_bootctl.borrow().contains(option) {
            Ok(None)
        } else {
            Err(Error::new(
                ErrorKind::NotFound,
                format!("Unconfigured bootctl probe {option}"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn removal_only_reports_absence_for_missing_files() {
        let env = MockEnv::default();
        env.mock_files
            .borrow_mut()
            .insert("/file".into(), "test".into());
        env.create_dir_all(Path::new("/dir")).unwrap();
        env.symlink_paths
            .borrow_mut()
            .insert("/link".into(), "/file".into());

        for path in ["relative", "/dir", "/link"] {
            let error = env.remove_root_regular_file(Path::new(path)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        }
        assert!(env.operations.borrow().is_empty());

        let file = Path::new("/file");
        assert!(env.remove_root_regular_file(file).unwrap());
        assert!(!env.remove_root_regular_file(file).unwrap());
        let dangling = env
            .remove_root_regular_file(Path::new("/link"))
            .unwrap_err();
        assert_eq!(dangling.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(env.operations.borrow().len(), 1);
    }
    #[test]
    fn rename_moves_files_and_directory_contents_without_double_borrowing() {
        let env = MockEnv::default();
        env.write_string_to_file("/a", "text").unwrap();
        env.rename_path(Path::new("/a"), Path::new("/b")).unwrap();
        assert_eq!(env.read_file_to_string(Path::new("/b")).unwrap(), "text");
        assert!(env.rename_path(Path::new("/a"), Path::new("/c")).is_err());
        env.create_dir_all(Path::new("/tree/sub")).unwrap();
        env.write_string_to_file("/tree/sub/a", "text").unwrap();
        env.symlink_paths
            .borrow_mut()
            .insert("/tree/link".into(), "/b".into());
        env.rename_path(Path::new("/tree"), Path::new("/new"))
            .unwrap();
        assert_eq!(
            env.list_dir_file_names(Path::new("/new")).unwrap(),
            ["link", "sub"]
        );
        assert_eq!(
            env.read_file_to_string(Path::new("/new/sub/a")).unwrap(),
            "text"
        );
        env.remove_dir_all(Path::new("/new")).unwrap();
        assert!(!env.is_symlink(Path::new("/new/link")));
        assert!(env.remove_dir_all(Path::new("/new")).is_err());
    }
    #[test]
    fn missing_inputs_and_failed_commands_do_not_succeed() {
        let env = MockEnv::default();
        let path = Path::new("/missing");
        assert!(env.list_dir_file_names(path).is_err());
        assert!(env.private_file_needs_repair(path).is_err());
        assert!(
            env.install_file_to_root(path, Path::new("/dest"), "755")
                .is_err()
        );
        assert!(env.bootctl_probe("is-installed").is_err());
        env.create_dir_all(Path::new("/app")).unwrap();
        env.failing_commands
            .borrow_mut()
            .insert(("cargo".into(), vec![]));
        assert!(env.run_cmd_in_dir(Path::new("/app"), "cargo", &[]).is_err());
        assert_eq!(env.working_dirs.borrow()[0], Path::new("/app"));
    }
    #[test]
    fn binary_fixtures_preserve_non_utf8_bytes() {
        let env = MockEnv::default();
        let path = Path::new("/firmware");
        env.binary_files
            .borrow_mut()
            .insert("/firmware".into(), vec![255, 0, 1]);
        assert_eq!(env.read_file_bytes(path).unwrap(), [255, 0, 1]);
        assert_eq!(
            env.read_file_to_string(path).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn root_install_repairs_metadata_and_never_overwrites_a_directory() {
        let env = MockEnv::default();
        let file = Path::new("/app");
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        assert!(
            !env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        for mode in ["600", "755"] {
            assert!(env.install_string_to_root_file(file, "data", mode).unwrap());
        }
        env.owners.borrow_mut().insert("/app".into(), (0, 5));
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        env.create_root_dir_all(Path::new("/usr/libexec/app"))
            .unwrap();
        assert_eq!(env.modes.borrow()["/usr/libexec"], 0o755);
        assert!(
            env.install_file_to_root(file, Path::new("/usr/libexec"), "755")
                .is_err()
        );
    }
}
