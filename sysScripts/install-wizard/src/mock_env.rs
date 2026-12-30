use crate::traits::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{Error, ErrorKind};
use std::path::Path;

fn key(path: &Path) -> std::io::Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Invalid path"))
}

mod fs;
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
    Service(ServiceAction, Vec<String>),
    Packages(PackageAction, Vec<String>),
    RefreshPackages,
    ReplaceJack2,
    LocalPackage(std::path::PathBuf),
    PrepareNvidia,
    InstallNvidia,
    LoginShell,
    Authenticate,
    Reboot,
    InhibitSleep,
    Command(String, Vec<String>),
}

impl Operation {
    pub fn service(action: ServiceAction, units: &[&str]) -> Self {
        Self::Service(action, units.iter().map(|u| u.to_string()).collect())
    }
    pub fn packages(action: PackageAction, names: &[&str]) -> Self {
        Self::Packages(action, names.iter().map(|u| u.to_string()).collect())
    }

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
    pub fs: RefCell<fs::FileSystem>,
    pub absent_bootctl: RefCell<HashSet<String>>,
    pub working_dirs: RefCell<Vec<std::path::PathBuf>>,
    pub env_vars: std::collections::HashMap<String, String>,
    pub available_commands: HashSet<String>,
    pub unreadable_files: HashSet<String>,
    pub installed_packages: HashSet<String>,
    pub failing_commands: RefCell<HashSet<(String, Vec<String>)>>,
    pub cmd_log: RefCell<Vec<(String, Vec<String>)>>,
    pub command_outputs: RefCell<std::collections::HashMap<(String, Vec<String>), String>>,
    pub edit_during_rebuild: RefCell<Option<(String, String)>>,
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
        env.fs.borrow_mut().insert(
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
        env.fs.borrow_mut().insert(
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
        env.fs.borrow_mut().dir("/etc/mkinitcpio.d".into());
        env.fs.borrow_mut().insert(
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

impl UserCommands for MockEnv {
    fn command_output_in_dir(
        &self,
        dir: &Path,
        cmd: &str,
        args: &[&str],
    ) -> std::io::Result<String> {
        self.working_dirs.borrow_mut().push(dir.into());
        if !self.directory_present(dir)? {
            return Err(ErrorKind::NotFound.into());
        }
        self.command_output(cmd, args)
    }
    fn inhibit_sleep(&self, _: &Path, _: &[String]) -> std::io::Result<i32> {
        self.record(Operation::InhibitSleep)?;
        Ok(0)
    }

    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        crate::live_env::command::build(cmd, args)?;
        let command = (
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        self.record(match (cmd, args) {
            ("sudo", ["mkinitcpio", "-P"]) => Operation::RebuildAll,
            _ => Operation::Command(command.0.clone(), command.1.clone()),
        })?;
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
            self.fs.borrow_mut().insert(path, text);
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
        if cmd == "sudo"
            && let ["cat", "--", path] = args
            && self.is_regular_file(Path::new(path))?
        {
            return self
                .fs
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| ErrorKind::InvalidData.into());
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
    fn packages(&self, action: PackageAction, names: &[&str]) -> std::io::Result<()> {
        self.record(Operation::packages(action, names))
    }
    fn refresh_package_databases(&self) -> std::io::Result<()> {
        self.record(Operation::RefreshPackages)
    }
    fn replace_jack2(&self) -> std::io::Result<()> {
        self.record(Operation::ReplaceJack2)
    }
    fn install_local_package(&self, path: &Path) -> std::io::Result<()> {
        self.record(Operation::LocalPackage(path.into()))
    }
    fn prepare_legacy_nvidia(&self) -> std::io::Result<()> {
        self.record(Operation::PrepareNvidia)
    }
    fn install_legacy_nvidia(&self) -> std::io::Result<()> {
        self.record(Operation::InstallNvidia)
    }

    fn is_package_installed(&self, package: &str) -> std::io::Result<bool> {
        self.package_probe("-Q", package)
    }
    fn dependency_satisfied(&self, dependency: &str) -> std::io::Result<bool> {
        self.package_probe("-T", dependency)
    }
}

impl SystemServices for MockEnv {
    fn authenticate(&self) -> std::io::Result<()> {
        self.record(Operation::Authenticate)
    }
    fn reboot(&self) -> std::io::Result<()> {
        self.record(Operation::Reboot)
    }
    fn service(&self, action: ServiceAction, units: &[&str]) -> std::io::Result<()> {
        self.record(Operation::service(action, units))
    }
    fn set_login_shell_to_zsh(&self) -> std::io::Result<()> {
        self.record(Operation::LoginShell)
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
        env.fs.borrow_mut().insert("/file".into(), "test".into());
        env.create_dir_all(Path::new("/dir")).unwrap();
        env.fs.borrow_mut().link("/link".into(), "/file".into());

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
        env.fs.borrow_mut().link("/tree/link".into(), "/b".into());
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
        env.fs
            .borrow_mut()
            .binary("/firmware".into(), vec![255, 0, 1]);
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
        env.fs
            .borrow_mut()
            .nodes
            .get_mut(Path::new("/app"))
            .unwrap()
            .gid = 5;
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        env.create_root_dir_all(Path::new("/usr/libexec/app"))
            .unwrap();
        assert_eq!(env.fs.borrow().nodes[Path::new("/usr/libexec")].mode, 0o755);
        assert!(
            env.install_file_to_root(file, Path::new("/usr/libexec"), "755")
                .is_err()
        );
    }
}
