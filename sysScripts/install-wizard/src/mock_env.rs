use crate::kernel::{BootDirectory, BootImage, ImageBackup};
use crate::traits::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Result as IoResult;
use std::io::{Error, ErrorKind};
use std::path::Path;

fn key(path: &Path) -> std::io::Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Invalid path"))
}

mod fs;
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Operation {
    PublishUserFile(std::path::PathBuf),
    SyncUserDirectory(std::path::PathBuf),
    EditUserFile(std::path::PathBuf),
    PublishRootFile {
        destination: std::path::PathBuf,
        mode: u32,
    },
    CreateRootDirectory(std::path::PathBuf),
    RemoveRootFile(std::path::PathBuf),
    RemoveRootSymlink(std::path::PathBuf),
    RebuildAll,
    RebuildLts,
    SetLtsDefault,
    CreateBootDirectory(String),
    Sign(String),
    Backup(String),
    Restore(String),
    RemoveNewImage(String),
    DiscardBackup(String),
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

#[derive(Default)]
pub struct MockEnv {
    pub operations: RefCell<Vec<Operation>>,
    failures: RefCell<Vec<Operation>>,
    pub after_publish: RefCell<Option<(std::path::PathBuf, crate::root_protocol::Failure)>>,
    pub fs: RefCell<fs::FileSystem>,
    pub discovery: RefCell<HashMap<Discovery, IoResult<Option<String>>>>,
    pub boot_outputs: RefCell<HashMap<BootQuery, String>>,
    pub cwd: Option<std::path::PathBuf>,
    pub failed_package_queries: HashSet<String>,
    pub working_dirs: RefCell<Vec<std::path::PathBuf>>,
    pub env_vars: std::collections::HashMap<String, String>,
    pub available_commands: HashSet<String>,
    pub unreadable_files: HashSet<String>,
    pub installed_packages: HashSet<String>,
    pub failing_commands: RefCell<HashSet<(String, Vec<String>)>>,
    pub command_outputs: RefCell<std::collections::HashMap<(String, Vec<String>), String>>,
    pub edit_during_rebuild: RefCell<Option<(String, String)>>,
}

impl MockEnv {
    pub fn user_commands(&self) -> Vec<(String, Vec<String>)> {
        self.operations
            .borrow()
            .iter()
            .filter_map(|op| match op {
                Operation::Command(name, args) => Some((name.clone(), args.clone())),
                _ => None,
            })
            .collect()
    }
    pub fn fail_next(&self, op: Operation) {
        self.failures.borrow_mut().push(op);
    }
    fn record(&self, op: Operation) -> std::io::Result<()> {
        let mut failures = self.failures.borrow_mut();
        let fail = failures.iter().position(|next| next == &op);
        self.operations.borrow_mut().push(op);
        if let Some(i) = fail {
            failures.remove(i);
            return Err(Error::other("Injected operation failure"));
        }
        Ok(())
    }

    fn package_probe(&self, target: &str) -> IoResult<bool> {
        if self.failed_package_queries.contains(target) {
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
        for probe in [
            Discovery::Installed,
            Discovery::BootPath,
            Discovery::EspPath,
        ] {
            env.discovery.borrow_mut().insert(probe, Ok(None));
        }
        crate::kernel::mock_firmware(&env, 0);
        env.mock_boot(BootQuery::GrubLocations, "");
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

    pub fn mock_boot(&self, query: BootQuery, value: &str) {
        self.boot_outputs.borrow_mut().insert(query, value.into());
    }
    pub fn discover(&self, probe: Discovery, value: &str) {
        self.discovery
            .borrow_mut()
            .insert(probe, Ok(Some(value.into())));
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
        env.discover(Discovery::BootPath, "/boot");
        for dir in ["/boot", "/boot/EFI/Linux"] {
            env.mock_boot(
                BootQuery::Canonical {
                    dir: dir.into(),
                    may_create: false,
                },
                dir,
            );
        }
        env.fs.borrow_mut().dir("/etc/mkinitcpio.d".into());
        env.fs.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=('default')\ndefault_uki=/boot/EFI/Linux/arch-linux.efi\n".into(),
        );
        env.mock_boot(BootQuery::StubPath, "/boot/EFI/Linux/arch-linux.efi\n");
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
        validate_user_command(cmd, args)?;
        self.working_dirs.borrow_mut().push(dir.into());
        if !self.directory_present(dir)? {
            return Err(ErrorKind::NotFound.into());
        }
        self.command_output(cmd, args)
    }
    fn inhibit_sleep(&self, _: &[String]) -> std::io::Result<i32> {
        self.record(Operation::InhibitSleep)?;
        Ok(0)
    }

    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        validate_user_command(cmd, args)?;
        let command = (
            cmd.to_string(),
            args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        self.record(Operation::Command(command.0.clone(), command.1.clone()))?;
        if self.failing_commands.borrow().contains(&command) {
            return Err(std::io::Error::other(format!(
                "Mocked command failed: {cmd} {args:?}"
            )));
        }
        Ok(())
    }
    fn command_output(&self, cmd: &str, args: &[&str]) -> Result<String, std::io::Error> {
        validate_user_command(cmd, args)?;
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
        validate_user_command(cmd, args)?;
        let _ = self.run_cmd(cmd, args);
        Ok(())
    }
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error> {
        validate_user_command(cmd, args)?;
        let _ = self.run_cmd(cmd, args);
        Ok(())
    }
    fn run_cmd_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> std::io::Result<()> {
        validate_user_command(cmd, args)?;
        self.working_dirs.borrow_mut().push(dir.to_owned());
        if !self.directory_present(dir)? {
            return Err(ErrorKind::NotFound.into());
        }
        self.run_cmd(cmd, args)
    }
}

impl PackageManager for MockEnv {
    fn packages(&self, action: PackageAction, names: &[&str]) -> std::io::Result<()> {
        validate_packages(names)?;
        self.record(Operation::packages(action, names))
    }
    fn refresh_package_databases(&self) -> std::io::Result<()> {
        self.record(Operation::RefreshPackages)
    }
    fn replace_jack2(&self) -> std::io::Result<()> {
        self.record(Operation::ReplaceJack2)
    }
    fn install_local_package(&self, path: &Path) -> std::io::Result<()> {
        validate_local_package(self, path)?;
        self.record(Operation::LocalPackage(path.into()))
    }
    fn prepare_legacy_nvidia(&self) -> std::io::Result<()> {
        self.record(Operation::PrepareNvidia)
    }
    fn install_legacy_nvidia(&self) -> std::io::Result<()> {
        self.record(Operation::InstallNvidia)
    }

    fn is_package_installed(&self, package: &str) -> std::io::Result<bool> {
        self.package_probe(package)
    }
    fn dependency_satisfied(&self, dependency: &str) -> std::io::Result<bool> {
        self.package_probe(dependency)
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
        validate_service(action, units)?;
        self.record(Operation::service(action, units))
    }
    fn set_login_shell_to_zsh(&self) -> std::io::Result<()> {
        self.record(Operation::LoginShell)
    }
}

impl BootManager for MockEnv {
    fn bootctl_probe(&self, probe: Discovery) -> IoResult<Option<String>> {
        match self.discovery.borrow().get(&probe) {
            Some(Ok(value)) => Ok(value.clone()),
            Some(Err(e)) => Err(e.kind().into()),
            None => Err(Error::new(
                ErrorKind::NotFound,
                format!("Unconfigured discovery {probe:?}"),
            )),
        }
    }
    fn boot_query(&self, query: BootQuery) -> IoResult<String> {
        query.validate()?;
        if let BootQuery::Read(file) = query {
            return self
                .fs
                .borrow()
                .get(file.path())
                .cloned()
                .ok_or_else(|| ErrorKind::NotFound.into());
        }
        self.boot_outputs
            .borrow()
            .get(&query)
            .cloned()
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("Unconfigured boot query {query:?}"),
                )
            })
    }
    fn ensure_boot_directory(&self, dir: BootDirectory<'_>) -> IoResult<()> {
        self.record(Operation::CreateBootDirectory(dir.path().into()))
    }
    fn set_lts_default(&self) -> IoResult<()> {
        self.record(Operation::SetLtsDefault)
    }
    fn rebuild_initramfs(&self, scope: Presets) -> IoResult<()> {
        self.record(match scope {
            Presets::All => Operation::RebuildAll,
            Presets::Lts => Operation::RebuildLts,
        })?;
        if let Some((path, text)) = self.edit_during_rebuild.take() {
            self.fs.borrow_mut().insert(path, text);
        }
        Ok(())
    }
    fn sign_image(&self, image: BootImage<'_>) -> IoResult<()> {
        self.record(Operation::Sign(image.path().into()))
    }
    fn reserve_backup(&self, image: BootImage<'_>) -> IoResult<String> {
        let (_, name) = image
            .path()
            .rsplit_once('/')
            .ok_or(ErrorKind::InvalidInput)?;
        Ok(self.fs.borrow_mut().reserve_image_backup(name))
    }
    fn copy_to_backup(&self, image: BootImage<'_>, backup: &ImageBackup) -> IoResult<()> {
        self.record(Operation::Backup(image.path().into()))?;
        // A mock snapshot records its source so swapping two backups fails.
        let mut fs = self.fs.borrow_mut();
        let snapshot = fs.get_mut(backup.path()).ok_or(ErrorKind::NotFound)?;
        *snapshot = image.path().into();
        Ok(())
    }
    fn restore_image(&self, backup: &ImageBackup, image: BootImage<'_>) -> IoResult<()> {
        self.record(Operation::Restore(image.path().into()))?;
        if self.fs.borrow().get(backup.path()).map(String::as_str) != Some(image.path()) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.mock_boot(BootQuery::ImageKind(image.path().into()), "f");
        Ok(())
    }
    fn discard_backup(&self, backup: &ImageBackup) -> IoResult<()> {
        self.record(Operation::DiscardBackup(backup.path().into()))?;
        self.fs.borrow_mut().remove(backup.path());
        Ok(())
    }
    fn remove_new_image(&self, image: BootImage<'_>) -> IoResult<()> {
        self.record(Operation::RemoveNewImage(image.path().into()))?;
        self.mock_boot(BootQuery::ImageKind(image.path().into()), "");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn removal_only_reports_absence_for_missing_files() {
        let env = MockEnv::default();
        let name = "/etc/systemd/system/cloudflared-dns.service";
        let file = Path::new(name);
        env.fs.borrow_mut().dir(name.into());
        assert_eq!(
            env.remove_root_regular_file(file).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        env.fs.borrow_mut().link(name.into(), "/missing".into());
        assert_eq!(
            env.remove_root_regular_file(file).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert!(env.operations.borrow().is_empty());
        env.fs.borrow_mut().insert(name.into(), "test".into());
        assert!(env.remove_root_regular_file(file).unwrap());
        assert!(!env.remove_root_regular_file(file).unwrap());
        assert_eq!(env.operations.borrow().len(), 1);
    }
    #[test]
    fn rename_moves_files_and_directory_contents_without_double_borrowing() {
        let env = MockEnv::default();
        env.fs.borrow_mut().insert("/a".into(), "text".into());
        env.rename_path(Path::new("/a"), Path::new("/b")).unwrap();
        assert_eq!(env.read_file_to_string(Path::new("/b")).unwrap(), "text");
        assert!(env.rename_path(Path::new("/a"), Path::new("/c")).is_err());
        env.create_dir_all(Path::new("/tree/sub")).unwrap();
        env.publish_user_file(Path::new("/tree/sub/a"), "text")
            .unwrap();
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
            env.install_file_to_root(path, Path::new("/usr/local/bin/genoa-lock"), "755")
                .is_err()
        );
        assert!(env.bootctl_probe(Discovery::Installed).is_err());
        env.create_dir_all(Path::new("/app")).unwrap();
        env.failing_commands
            .borrow_mut()
            .insert(("git".into(), vec![]));
        assert!(env.run_cmd_in_dir(Path::new("/app"), "git", &[]).is_err());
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
        let file = Path::new("/usr/local/bin/genoa-lock");
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        assert!(
            !env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        env.fs.borrow_mut().nodes.get_mut(file).unwrap().mode = 0o600;
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        env.fs
            .borrow_mut()
            .nodes
            .get_mut(Path::new("/usr/local/bin/genoa-lock"))
            .unwrap()
            .gid = 5;
        assert!(
            env.install_string_to_root_file(file, "data", "755")
                .unwrap()
        );
        env.create_root_dir_all(Path::new("/usr/libexec/genoa"))
            .unwrap();
        assert_eq!(env.fs.borrow().nodes[Path::new("/usr/libexec")].mode, 0o755);
        env.fs
            .borrow_mut()
            .dir("/usr/libexec/genoa/cf-toggle-helper".into());
        assert!(
            env.install_file_to_root(
                file,
                Path::new("/usr/libexec/genoa/cf-toggle-helper"),
                "755"
            )
            .is_err()
        );
    }
}
