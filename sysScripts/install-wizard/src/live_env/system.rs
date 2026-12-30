use super::{LiveEnv, command};
use crate::traits::*;
use genoa_package_manager::{LEGACY_NVIDIA_AUR_PACKAGES, ensure_pinned_yay, install_aur_packages};
use std::{
    io::{ErrorKind, Result},
    path::Path,
    process::Stdio,
};
impl PackageManager for LiveEnv {
    fn is_package_installed(&self, package: &str) -> Result<bool> {
        command::pacman("-Q", package)
    }
    fn dependency_satisfied(&self, dependency: &str) -> Result<bool> {
        command::pacman("-T", dependency)
    }
    fn packages(&self, action: PackageAction, names: &[&str]) -> Result<()> {
        if names.is_empty() || names.iter().any(|n| n.is_empty() || n.starts_with('-')) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let flags: &[&str] = match action {
            PackageAction::Install => &["-S", "--needed", "--noconfirm"],
            PackageAction::Remove => &["-R", "--noconfirm"],
            PackageAction::RemoveDriverConflicts => &["-Rdd", "--noconfirm"],
        };
        command::run(
            command::elevated("pacman")
                .args(flags)
                .arg("--")
                .args(names),
        )
    }
    fn refresh_package_databases(&self) -> Result<()> {
        command::run(command::elevated("pacman").arg("-Sy"))
    }
    fn replace_jack2(&self) -> Result<()> {
        command::run(command::elevated("pacman").args([
            "-S",
            "--needed",
            "--noconfirm",
            "--ask=4",
            "pipewire-jack",
        ]))
    }
    fn install_local_package(&self, path: &Path) -> Result<()> {
        if !path.is_absolute() || !self.is_regular_file(path)? {
            return Err(ErrorKind::InvalidInput.into());
        }
        command::run(
            command::elevated("pacman")
                .args(["-U", "--needed", "--noconfirm", "--"])
                .arg(path),
        )
    }
    fn prepare_legacy_nvidia(&self) -> Result<()> {
        ensure_pinned_yay("legacy NVIDIA support")
    }
    fn install_legacy_nvidia(&self) -> Result<()> {
        install_aur_packages(LEGACY_NVIDIA_AUR_PACKAGES)?;
        let _ = install_aur_packages(&["lib32-nvidia-580xx-utils"]);
        Ok(())
    }
}
impl SystemServices for LiveEnv {
    fn authenticate(&self) -> Result<()> {
        command::run(command::system("sudo").arg("-v"))
    }
    fn reboot(&self) -> Result<()> {
        command::run(&mut command::elevated("reboot"))
    }
    fn service(&self, action: ServiceAction, units: &[&str]) -> Result<()> {
        use ServiceAction::*;
        if (action == Reload) != units.is_empty()
            || units
                .iter()
                .any(|s| s.is_empty() || s.starts_with('-') || s.contains('/'))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let flags: &[&str] = match action {
            Enable => &["enable"],
            EnableNow => &["enable", "--now"],
            ForceEnable => &["enable", "--force"],
            Disable => &["disable"],
            DisableNow => &["disable", "--now"],
            Restart => &["restart"],
            Reload => &["daemon-reload"],
        };
        let mut cmd = command::elevated("systemctl");
        if matches!(action, Disable | DisableNow) {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        command::run(cmd.args(flags).args(units))
    }
    fn set_login_shell_to_zsh(&self) -> Result<()> {
        let account = command::output(command::system("id").arg("-un"))?;
        let name = account.trim();
        if name.is_empty() || name == "root" || name.starts_with('-') {
            return Err(ErrorKind::InvalidInput.into());
        }
        command::run(command::elevated("chsh").args(["-s", "/usr/bin/zsh", name]))
    }
}
