use crate::traits::CmdExecutor;
use std::cell::RefCell;
use std::collections::HashSet;

#[allow(dead_code)]
#[derive(Default)]
pub struct MockEnv {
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
    pub fn with_mkinitcpio() -> Self {
        let mut env = Self::default();
        env.available_commands.insert("mkinitcpio".into());
        env
    }

    pub fn with_systemd_boot() -> Self {
        let env = Self::with_mkinitcpio();
        crate::kernel::mock_firmware(&env, 0);
        env.mock_output("/usr/bin/sudo", crate::kernel::inputs::GRUB_LOCATIONS, "");
        env.mock_output(
            "/usr/bin/sha256sum",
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
        env.available_commands.insert("/usr/bin/bootctl".into());
        env.mock_output("sudo", &["bootctl", "--print-boot-path"], "/boot");
        for dir in ["/boot", "/boot/EFI/Linux"] {
            env.mock_output("sudo", &["/usr/bin/realpath", "-e", "--", dir], dir);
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
                vec!["/usr/bin/bootctl".into(), "--print-stub-path".into()],
            ),
            "/boot/EFI/Linux/arch-linux.efi\n".into(),
        );
        env
    }
}

impl CmdExecutor for MockEnv {
    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        let command = (
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        self.cmd_log.borrow_mut().push(command.clone());
        if self.failing_commands.borrow().contains(&command) {
            return Err(std::io::Error::other(format!(
                "Mocked command failed: {cmd} {args:?}"
            )));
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
    fn bootctl_probe(&self, option: &str) -> std::io::Result<Option<String>> {
        let key = ("sudo".into(), vec!["bootctl".into(), option.into()]);
        if self.failing_commands.borrow().contains(&key) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(self.command_outputs.borrow().get(&key).cloned())
    }
    fn run_cmd_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        self.cmd_log.borrow_mut().push((
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect(),
        ));
        Ok(())
    }
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        self.cmd_log.borrow_mut().push((
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect(),
        ));
        Ok(())
    }
    fn run_cmd_in_dir(
        &self,
        _dir: &std::path::Path,
        cmd: &str,
        args: &[&str],
    ) -> Result<(), std::io::Error> {
        self.cmd_log.borrow_mut().push((
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect(),
        ));
        Ok(())
    }
    fn command_exists(&self, cmd: &str) -> bool {
        self.available_commands.contains(cmd)
    }
    fn is_package_installed(&self, package: &str) -> bool {
        self.installed_packages.contains(package)
    }
    fn read_file_to_string(&self, path: &std::path::Path) -> Result<String, std::io::Error> {
        let path_str = path.to_str().unwrap();
        if self.unreadable_files.contains(path_str) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        if let Some(content) = self.mock_files.borrow().get(path_str) {
            Ok(content.clone())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("File '{}' not found in mock environment", path_str),
            ))
        }
    }
    fn read_file_bytes(&self, path: &std::path::Path) -> std::io::Result<Vec<u8>> {
        self.read_file_to_string(path).map(String::into_bytes)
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
        path.to_str()
            .map(|s| {
                self.mock_files.borrow().contains_key(s) || self.mock_dirs.borrow().contains(s)
            })
            .unwrap_or(false)
    }
    fn path_is_dir(&self, path: &std::path::Path) -> bool {
        let Some(path_str) = path.to_str() else {
            return false;
        };
        if self.mock_dirs.borrow().contains(path_str) {
            return true;
        }
        let prefix = format!("{}/", path_str.trim_end_matches('/'));
        self.mock_files
            .borrow()
            .keys()
            .any(|key| key.starts_with(&prefix))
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
    fn create_dir_all(&self, _path: &std::path::Path) -> Result<(), std::io::Error> {
        if let Some(path_str) = _path.to_str() {
            self.mock_dirs.borrow_mut().insert(path_str.to_string());
        }
        Ok(())
    }
    fn create_private_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error> {
        self.create_dir_all(path)
    }
    fn ensure_private_dir(&self, path: &std::path::Path) -> Result<(), std::io::Error> {
        self.create_private_dir_all(path)
    }
    fn private_file_needs_repair(&self, _path: &std::path::Path) -> Result<bool, std::io::Error> {
        Ok(false)
    }
    fn write_string_to_file(&self, path: &str, content: &str) -> Result<(), std::io::Error> {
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
        self.write_string_to_file(path, content)
    }
    fn remove_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error> {
        let Some(path_str) = path.to_str() else {
            return Ok(());
        };
        let prefix = format!("{}/", path_str.trim_end_matches('/'));
        self.mock_files
            .borrow_mut()
            .retain(|key, _| !key.starts_with(&prefix));
        self.mock_dirs
            .borrow_mut()
            .retain(|dir| !dir.starts_with(&prefix) && dir != path_str);
        Ok(())
    }
    fn rename_path(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<(), std::io::Error> {
        let Some(from_str) = from.to_str() else {
            return Ok(());
        };
        let Some(to_str) = to.to_str() else {
            return Ok(());
        };
        if let Some(content) = self.mock_files.borrow_mut().remove(from_str) {
            self.mock_files
                .borrow_mut()
                .insert(to_str.to_string(), content);
            return Ok(());
        }
        if self.mock_dirs.borrow().contains(from_str) {
            self.mock_dirs.borrow_mut().remove(from_str);
            self.mock_dirs.borrow_mut().insert(to_str.to_string());
        }
        let prefix = format!("{}/", from_str.trim_end_matches('/'));
        let new_prefix = format!("{}/", to_str.trim_end_matches('/'));
        let mut moves = Vec::new();
        for key in self.mock_files.borrow().keys() {
            if key.starts_with(&prefix) {
                let suffix = &key[prefix.len()..];
                moves.push((key.clone(), format!("{}{}", new_prefix, suffix)));
            }
        }
        for (old_key, new_key) in moves {
            if let Some(content) = self.mock_files.borrow_mut().remove(&old_key) {
                self.mock_files.borrow_mut().insert(new_key, content);
            }
        }
        let mut dir_moves = Vec::new();
        {
            let dirs = self.mock_dirs.borrow();
            for dir in dirs.iter() {
                if dir.starts_with(&prefix) {
                    let suffix = &dir[prefix.len()..];
                    dir_moves.push((dir.clone(), format!("{}{}", new_prefix, suffix)));
                }
            }
        }
        for (old_dir, new_dir) in dir_moves {
            if self.mock_dirs.borrow_mut().remove(&old_dir) {
                self.mock_dirs.borrow_mut().insert(new_dir);
            }
        }
        Ok(())
    }
    fn install_string_to_root_file(
        &self,
        dest_path: &std::path::Path,
        content: &str,
        mode: &str,
    ) -> Result<bool, std::io::Error> {
        let path_str = dest_path.to_str().unwrap();
        if let Some(existing_content) = self.mock_files.borrow().get(path_str)
            && existing_content == content
        {
            return Ok(false);
        }
        self.run_cmd(
            "sudo",
            &[
                "install",
                "-m",
                mode,
                "-o",
                "root",
                "-g",
                "root",
                "/tmp/mock_file",
                path_str,
            ],
        )?;
        self.mock_files
            .borrow_mut()
            .insert(path_str.to_string(), content.to_string());
        Ok(true)
    }
    fn install_file_to_root(
        &self,
        source_path: &std::path::Path,
        dest_path: &std::path::Path,
        mode: &str,
    ) -> Result<(), std::io::Error> {
        self.cmd_log.borrow_mut().push((
            "sudo".to_string(),
            vec![
                "install".to_string(),
                "-m".to_string(),
                mode.to_string(),
                "-o".to_string(),
                "root".to_string(),
                "-g".to_string(),
                "root".to_string(),
                source_path.to_string_lossy().to_string(),
                dest_path.to_string_lossy().to_string(),
            ],
        ));
        Ok(())
    }
    fn create_root_dir_all(&self, _path: &std::path::Path) -> Result<(), std::io::Error> {
        if let Some(path_str) = _path.to_str() {
            self.mock_dirs.borrow_mut().insert(path_str.to_string());
        }
        Ok(())
    }
    fn list_dir_file_names(&self, path: &std::path::Path) -> Result<Vec<String>, std::io::Error> {
        let path_str = path
            .to_str()
            .ok_or_else(|| std::io::Error::other("Invalid directory path"))?;
        let prefix = format!("{}/", path_str.trim_end_matches('/'));
        if self.unreadable_files.contains(path_str) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let files = self.mock_files.borrow();
        let mut names = Vec::new();

        for key in files.keys() {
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
            && path
                .to_str()
                .is_some_and(|p| self.mock_files.borrow().contains_key(p)))
    }
    fn remove_root_regular_file(&self, path: &std::path::Path) -> std::io::Result<bool> {
        if !path.is_absolute() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Root file path must be absolute: {}", path.display()),
            ));
        }
        let path_str = path.to_str().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Path contains invalid UTF-8",
            )
        })?;
        if self.is_symlink(path) || self.path_is_dir(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Refusing to remove non-regular file: {}", path.display()),
            ));
        }
        if !self.mock_files.borrow().contains_key(path_str) {
            return Ok(false);
        }
        self.run_cmd("sudo", &["/usr/bin/rm", "--", path_str])?;
        self.mock_files.borrow_mut().remove(path_str);
        Ok(true)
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
        assert!(env.cmd_log.borrow().is_empty());

        let file = Path::new("/file");
        assert!(env.remove_root_regular_file(file).unwrap());
        assert!(!env.remove_root_regular_file(file).unwrap());
        let dangling = env
            .remove_root_regular_file(Path::new("/link"))
            .unwrap_err();
        assert_eq!(dangling.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(env.cmd_log.borrow().len(), 1);
    }
}
