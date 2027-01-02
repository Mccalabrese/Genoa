use crate::kernel::{BootDirectory, BootImage, ImageBackup};
use std::io::Result as IoResult;
use std::path::{Path, PathBuf};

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

/// Observations available to the invoking user. No elevation or writes.
pub trait SystemProbe {
    fn current_dir(&self) -> IoResult<PathBuf>;
    fn read_link(&self, path: &Path) -> IoResult<PathBuf>;
    fn list_paths(&self, path: &Path) -> IoResult<Vec<PathBuf>>;
    fn command_exists(&self, cmd: &str) -> bool;
    fn read_file_to_string(&self, path: &Path) -> IoResult<String>;
    fn read_file_bytes(&self, path: &Path) -> IoResult<Vec<u8>>;
    /// Reject oversized records instead of accepting a truncated prefix.
    fn read_small_file(&self, path: &Path, max_bytes: usize) -> IoResult<String>;
    fn get_env_var(&self, key: &str) -> Option<String>;
    fn path_exists(&self, path: &Path) -> bool;
    fn path_is_dir(&self, path: &Path) -> bool;
    /// Return false only for a missing directory. Propagate lookup and type errors.
    fn directory_present(&self, path: &Path) -> IoResult<bool>;
    fn list_dir_file_names(&self, path: &Path) -> IoResult<Vec<String>>;
    fn is_symlink(&self, path: &Path) -> bool;
    /// Check the directory entry itself, without following a final symlink.
    fn is_regular_file(&self, path: &Path) -> IoResult<bool>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyPolicy {
    MissingOnly,
    NewerExecutable,
}

/// The rename is the commit point. A failure after it leaves the new
/// contents visible, with crash durability still uncertain.
#[derive(Debug)]
pub enum PublishError {
    BeforeCommit(std::io::Error),
    CommittedButNotDurable(std::io::Error),
}

impl PublishError {
    pub fn kind(&self) -> std::io::ErrorKind {
        match self {
            Self::BeforeCommit(e) | Self::CommittedButNotDurable(e) => e.kind(),
        }
    }
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BeforeCommit(e) => write!(f, "File was not published: {e}"),
            Self::CommittedButNotDurable(e) => {
                write!(f, "File was published but directory sync failed: {e}")
            }
        }
    }
}

impl std::error::Error for PublishError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BeforeCommit(e) | Self::CommittedButNotDurable(e) => Some(e),
        }
    }
}

// Preserve both the error kind and the commit phase across io::Result callers.
impl From<PublishError> for std::io::Error {
    fn from(e: PublishError) -> Self {
        Self::new(e.kind(), e)
    }
}

pub type PublishResult = Result<(), PublishError>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Publication {
    Managed,
    CreateOnly,
    Private,
    Copy {
        policy: CopyPolicy,
        mode: u32,
        modified: std::time::SystemTime,
    },
}

impl Publication {
    pub fn missing_only(self) -> bool {
        matches!(
            self,
            Self::Copy {
                policy: CopyPolicy::MissingOnly,
                ..
            }
        )
    }
    pub fn copy_mode(self) -> Option<u32> {
        match self {
            Self::Copy { mode, .. } => Some(mode & 0o777),
            _ => None,
        }
    }
}

// Path::file_name normalizes trailing slashes and "/.". Do not silently turn
// a directory-only spelling into permission to replace a regular file.
pub(crate) fn user_file_name(path: &Path) -> IoResult<&std::ffi::OsStr> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.ends_with(b"/") || bytes.ends_with(b"/.") || bytes.contains(&0) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    path.file_name()
        .ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
}

pub trait UserConfig {
    fn remove_user_file(&self, path: &Path) -> IoResult<()>;
    fn copy_user_file(&self, src: &Path, dest: &Path, policy: CopyPolicy) -> IoResult<bool>;
    fn create_user_link(&self, target: &Path, dest: &Path) -> IoResult<()>;
    /// Move an existing entry, including a dangling link, to a private sibling backup.
    fn backup_if_present(&self, dest: &Path) -> IoResult<Option<PathBuf>>;
    /// Atomically create or replace a writable, owned, single-link regular file.
    /// Never follow final links or fall back to truncation.
    fn publish_user_file(&self, path: &Path, content: &str) -> PublishResult;
    /// Publish a new file only. Any existing entry wins, including a dangling link.
    fn create_user_file(&self, path: &Path, content: &str) -> PublishResult;
    /// Same commit contract, with a private parent and mode 0600.
    fn write_private_string_to_file(&self, path: &Path, content: &str) -> PublishResult;
    /// Follow user links to an existing regular file and preserve the inode.
    /// A failure after truncation may leave partial contents.
    fn edit_user_file_in_place(&self, path: &Path, content: &str) -> IoResult<()>;
    fn create_dir_all(&self, path: &Path) -> IoResult<()>;
    fn create_private_dir_all(&self, path: &Path) -> IoResult<()>;
    fn ensure_private_dir(&self, path: &Path) -> IoResult<()>;
    fn private_file_needs_repair(&self, path: &Path) -> IoResult<bool>;
    fn remove_dir_all(&self, path: &Path) -> IoResult<()>;
    fn rename_path(&self, from: &Path, to: &Path) -> IoResult<()>;
}

/// Only installer user tools belong here. This guards the API against accidental
/// elevation. It does not sandbox code running under the installer user's UID.
pub(crate) fn validate_user_command(cmd: &str, args: &[&str]) -> IoResult<()> {
    let allowed = match cmd {
        "git" => matches!(
            args,
            [] | ["remote", "get-url", "origin"]
                | ["remote", "set-url", "origin", _]
                | ["clone", "https://github.com/tmux-plugins/tpm", _]
        ),
        "rustup" => matches!(
            args,
            ["default", "stable"]
                | ["component", "add", "rust-analyzer", "clippy"]
                | [
                    "run",
                    "stable",
                    "cargo",
                    "metadata",
                    "--no-deps",
                    "--format-version",
                    "1"
                ]
                | ["run", "stable", "cargo", "build", "--release", "-q"]
        ),
        "nvim" => matches!(
            args,
            [
                "--headless",
                "+Lazy! sync" | "+TSInstall css latex norg scss svelte typst vue",
                "+qa"
            ]
        ),
        "xdg-mime"
        | "xdg-settings"
        | "xdg-user-dirs-update"
        | "gsettings"
        | "sha256sum"
        | "pacman-conf"
        | "findmnt" => true,
        "systemctl" => matches!(
            args,
            ["--user", "daemon-reload"]
                | ["--user", "enable", "--now", "battery-daemon.service"]
                | ["is-enabled", "--quiet", _]
                | ["show", "--property=LoadState", "--value", "tlp.service"]
        ),
        "mkinitcpio" => matches!(args, ["-H", _]),
        _ => {
            let path = Path::new(cmd);
            path.is_absolute()
                && match args {
                    ["--initialize-release-trust"] => path.ends_with(".cargo/bin/updater"),
                    ["--render-managed-config"] => path.ends_with(".cargo/bin/genoa-settings"),
                    [] => path.ends_with(".tmux/plugins/tpm/bin/install_plugins"),
                    _ => false,
                }
        }
    };
    if !allowed || cmd.contains('\0') || args.iter().any(|arg| arg.contains('\0')) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Unsupported installer user command",
        ));
    }
    Ok(())
}

pub trait UserCommands {
    fn command_output_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> IoResult<String>;
    fn inhibit_sleep(&self, args: &[String]) -> IoResult<i32>;
    fn run_cmd(&self, cmd: &str, args: &[&str]) -> IoResult<()>;
    fn command_output(&self, cmd: &str, args: &[&str]) -> IoResult<String>;
    fn run_cmd_ignore_err(&self, cmd: &str, args: &[&str]) -> IoResult<()>;
    fn run_cmd_silently_ignore_err(&self, cmd: &str, args: &[&str]) -> IoResult<()>;
    fn run_cmd_in_dir(&self, dir: &Path, cmd: &str, args: &[&str]) -> IoResult<()>;
}

pub(crate) fn validate_packages(names: &[&str]) -> IoResult<()> {
    if names.is_empty()
        || names
            .iter()
            .any(|n| n.is_empty() || n.starts_with('-') || n.contains('\0'))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}
pub(crate) fn validate_service(action: ServiceAction, units: &[&str]) -> IoResult<()> {
    if (action == ServiceAction::Reload) != units.is_empty()
        || units
            .iter()
            .any(|s| s.is_empty() || s.starts_with('-') || s.contains(['/', '\0']))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}
pub trait PackageManager {
    fn packages(&self, action: PackageAction, names: &[&str]) -> IoResult<()>;
    fn refresh_package_databases(&self) -> IoResult<()>;
    fn replace_jack2(&self) -> IoResult<()>;
    /// The archive URL and digest are compiled in, never supplied by the caller.
    fn install_pinned_clepsydre(&self) -> IoResult<()>;
    fn prepare_legacy_nvidia(&self) -> IoResult<()>;
    fn install_legacy_nvidia(&self) -> IoResult<()>;
    /// Return false only for a confirmed miss. Propagate database and command errors.
    fn is_package_installed(&self, package: &str) -> IoResult<bool>;
    fn dependency_satisfied(&self, dependency: &str) -> IoResult<bool>;
}

pub const TLP_PENDING: &str = "/etc/.genoa-tlp-restart.pending";

/// Root-controlled parents and checked entry types. Boot partitions have
/// separate ownership and mount rules handled by BootManager.
pub trait RootFiles {
    /// Atomically retire a legacy link or publish a regular config. True
    /// means activation is still pending, even after a previous failed run.
    fn stage_tlp_config(&self, content: &str) -> IoResult<bool>;
    fn install_string_to_root_file(
        &self,
        dest_path: &Path,
        content: &str,
        mode: &str,
    ) -> IoResult<bool>;
    fn install_file_to_root(
        &self,
        source_path: &Path,
        dest_path: &Path,
        mode: &str,
    ) -> IoResult<()>;
    fn create_root_dir_all(&self, path: &Path) -> IoResult<()>;
    /// Remove a regular file at an absolute path. Return false only if absent.
    /// Reject symlinks (including dangling ones), directories and special files.
    fn remove_root_regular_file(&self, path: &Path) -> IoResult<bool>;
}

pub trait SystemServices {
    fn authenticate(&self) -> IoResult<()>;
    fn service(&self, action: ServiceAction, units: &[&str]) -> IoResult<()>;
    fn set_login_shell_to_zsh(&self) -> IoResult<()>;
    fn reboot(&self) -> IoResult<()>;
}

/// Capabilities needed to check, configure and activate TLP.
pub trait TlpEnvironment:
    SystemProbe + PackageManager + UserCommands + RootFiles + SystemServices
{
}

impl<T> TlpEnvironment for T where
    T: SystemProbe + PackageManager + UserCommands + RootFiles + SystemServices
{
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Discovery {
    Installed,
    BootPath,
    EspPath,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MigrationFile {
    LuksPending,
    NvidiaPending,
    InitramfsBackup,
    CmdlineBackup,
}
impl MigrationFile {
    pub const fn path(self) -> &'static str {
        use crate::session::*;
        match self {
            Self::LuksPending => "/etc/genoa/migrations/luks-initramfs.pending",
            Self::NvidiaPending => "/etc/genoa/migrations/nvidia-initramfs.pending",
            Self::InitramfsBackup => MKINITCPIO_MIGRATION_BACKUP_PATH,
            Self::CmdlineBackup => LUKS_CMDLINE_MIGRATION_BACKUP_PATH,
        }
    }
    pub fn parse(path: &str) -> IoResult<Self> {
        [
            Self::LuksPending,
            Self::NvidiaPending,
            Self::InitramfsBackup,
            Self::CmdlineBackup,
        ]
        .into_iter()
        .find(|file| file.path() == path)
        .ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
    }
    pub const fn limit(self) -> usize {
        match self {
            Self::NvidiaPending => 0,
            Self::LuksPending => 64,
            _ => 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum BootQuery {
    GrubLocations,
    GrubMenu,
    StubPath,
    Entries,
    SignerState,
    Mount(String),
    SameFile(String, String),
    Canonical { dir: String, may_create: bool },
    ImageKind(String),
    Identify(String),
    Verify(String),
    DeviceUuid(String),
    Crypttab,
}

impl BootQuery {
    /// Check every caller-provided operand before constructing elevated argv.
    pub(crate) fn validate(&self) -> IoResult<()> {
        use BootQuery::*;
        use std::io::ErrorKind::InvalidInput;
        let path = |name: &str| -> IoResult<()> {
            root_path(Path::new(name))?;
            if name.contains("//") || name.contains("/./") || name.contains(['\n', '\r']) {
                return Err(InvalidInput.into());
            }
            Ok(())
        };
        match self {
            Mount(name) | Canonical { dir: name, .. } | Identify(name) | Verify(name) => path(name),
            SameFile(a, b) => {
                path(a)?;
                path(b)
            }
            ImageKind(name) => {
                path(name)?;
                if name.contains(['*', '?', '[', '\\']) || !name[1..].contains('/') {
                    return Err(InvalidInput.into());
                }
                Ok(())
            }
            DeviceUuid(id) if !crate::session::is_canonical_uuid(id) => Err(InvalidInput.into()),
            DeviceUuid(_) | Crypttab | GrubLocations | GrubMenu | StubPath | Entries
            | SignerState => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Presets {
    All,
    Lts,
}

pub trait BootManager {
    /// None means the worker confirmed absence under trusted ancestors.
    fn read_migration(&self, file: MigrationFile) -> IoResult<Option<String>>;
    /// A negative bootctl discovery result is distinct from a failed probe.
    fn bootctl_probe(&self, probe: Discovery) -> IoResult<Option<String>>;
    fn boot_query(&self, query: BootQuery) -> IoResult<String>;
    fn ensure_boot_directory(&self, dir: BootDirectory<'_>) -> IoResult<()>;
    fn set_lts_default(&self) -> IoResult<()>;
    fn rebuild_initramfs(&self, scope: Presets) -> IoResult<()>;
    fn sign_image(&self, image: BootImage<'_>) -> IoResult<()>;
    /// Publish a complete, synced 0600 snapshot off the boot filesystem.
    fn backup_image(&self, image: BootImage<'_>) -> IoResult<String>;
    fn restore_image(&self, backup: &ImageBackup, image: BootImage<'_>) -> IoResult<()>;
    fn discard_backup(&self, backup: &ImageBackup) -> IoResult<()>;
    fn remove_new_image(&self, image: BootImage<'_>) -> IoResult<()>;
}

/// Root operations never accept a relative path, a parent traversal or the root itself.
pub(crate) fn root_path(path: &Path) -> IoResult<&str> {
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

pub(crate) fn root_mode(mode: &str) -> IoResult<u32> {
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
