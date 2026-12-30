use std::io::Result as IoResult;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ServiceAction {
    Enable,
    EnableNow,
    ForceEnable,
    Disable,
    DisableNow,
    Restart,
    Reload,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PackageAction {
    Install,
    Remove,
    RemoveDriverConflicts,
}

pub trait SystemProbe {
    fn command_exists(&self, cmd: &str) -> bool;
    fn read_file_to_string(&self, path: &std::path::Path) -> Result<String, std::io::Error>;
    fn read_file_bytes(&self, path: &std::path::Path) -> std::io::Result<Vec<u8>>;
    /// Reject oversized records instead of accepting a truncated prefix.
    fn read_small_file(&self, path: &std::path::Path, max_bytes: usize) -> std::io::Result<String>;
    fn get_env_var(&self, key: &str) -> Option<String>;
    fn path_exists(&self, path: &std::path::Path) -> bool;
    fn path_is_dir(&self, path: &std::path::Path) -> bool;
    /// Return false only for a missing directory. Propagate lookup and type errors.
    fn directory_present(&self, path: &std::path::Path) -> std::io::Result<bool>;
    fn list_dir_file_names(&self, path: &std::path::Path) -> Result<Vec<String>, std::io::Error>;
    fn is_symlink(&self, path: &std::path::Path) -> bool;
    /// Check the directory entry itself, without following a final symlink.
    fn is_regular_file(&self, path: &std::path::Path) -> std::io::Result<bool>;
}

pub trait UserConfig {
    fn write_string_to_file(&self, path: &str, content: &str) -> Result<(), std::io::Error>;
    fn write_private_string_to_file(
        &self,
        path: &std::path::Path,
        content: &str,
    ) -> Result<(), std::io::Error>;
    fn create_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error>;
    fn create_private_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error>;
    fn ensure_private_dir(&self, path: &std::path::Path) -> Result<(), std::io::Error>;
    fn private_file_needs_repair(&self, path: &std::path::Path) -> Result<bool, std::io::Error>;
    fn remove_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error>;
    fn rename_path(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<(), std::io::Error>;
}

/// Use bare system tool names, including the first argument to sudo.
/// LiveEnv resolves both under /usr/bin. Only unprivileged custom scripts
/// and probes outside that directory use explicit absolute paths.
pub trait UserCommands {
    fn command_output_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> IoResult<String>;
    fn inhibit_sleep(&self, executable: &Path, args: &[String]) -> IoResult<i32>;
    fn run_cmd(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error>;
    fn command_output(&self, cmd: &str, args: &[&str]) -> Result<String, std::io::Error>;
    fn run_cmd_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error>;
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> Result<(), std::io::Error>;
    fn run_cmd_in_dir(
        &self,
        dir: &std::path::Path,
        cmd: &str,
        args: &[&str],
    ) -> Result<(), std::io::Error>;
}

pub trait PackageManager {
    fn packages(&self, action: PackageAction, names: &[&str]) -> IoResult<()>;
    fn refresh_package_databases(&self) -> IoResult<()>;
    fn replace_jack2(&self) -> IoResult<()>;
    fn install_local_package(&self, path: &Path) -> IoResult<()>;
    fn prepare_legacy_nvidia(&self) -> IoResult<()>;
    fn install_legacy_nvidia(&self) -> IoResult<()>;
    /// Return false only for a confirmed miss. Propagate database and command errors.
    fn is_package_installed(&self, package: &str) -> std::io::Result<bool>;
    fn dependency_satisfied(&self, dependency: &str) -> std::io::Result<bool>;
}

pub trait RootFiles {
    fn remove_root_symlink(&self, path: &Path) -> IoResult<bool>;
    fn install_string_to_root_file(
        &self,
        dest_path: &std::path::Path,
        content: &str,
        mode: &str,
    ) -> Result<bool, std::io::Error>;
    fn install_file_to_root(
        &self,
        source_path: &std::path::Path,
        dest_path: &std::path::Path,
        mode: &str,
    ) -> Result<(), std::io::Error>;
    fn create_root_dir_all(&self, path: &std::path::Path) -> Result<(), std::io::Error>;
    /// Remove a regular file at an absolute path. Return false only if absent.
    /// Reject symlinks (including dangling ones), directories and special files.
    fn remove_root_regular_file(&self, path: &std::path::Path) -> std::io::Result<bool>;
}

pub trait SystemServices {
    fn authenticate(&self) -> IoResult<()>;
    fn service(&self, action: ServiceAction, units: &[&str]) -> IoResult<()>;
    fn set_login_shell_to_zsh(&self) -> IoResult<()>;
    fn reboot(&self) -> std::io::Result<()>;
}

pub trait BootManager {
    /// A negative bootctl discovery result is distinct from a failed probe.
    fn bootctl_probe(&self, option: &str) -> std::io::Result<Option<String>>;
}

/// Root operations never accept a relative path, a parent traversal or the root itself.
pub(crate) fn root_path(path: &std::path::Path) -> std::io::Result<&str> {
    use std::io::{Error, ErrorKind};
    if !path.is_absolute()
        || path.file_name().is_none()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("Invalid root path {}", path.display()),
        ));
    }
    path.to_str()
        .filter(|p| !p.ends_with('/') && !p.ends_with("/.") && !p.contains('\0'))
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Invalid root path"))
}

pub(crate) fn root_mode(mode: &str) -> std::io::Result<u32> {
    match mode {
        "600" => Ok(0o600),
        "644" => Ok(0o644),
        "755" => Ok(0o755),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Unsupported root file mode",
        )),
    }
}
