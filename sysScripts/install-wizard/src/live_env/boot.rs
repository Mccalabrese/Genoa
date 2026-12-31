//! The only privileged boot command construction in the installer.
use super::{LiveEnv, bootctl_result, command, root};
use crate::kernel::{BootDirectory, BootImage, ImageBackup, LTS_PRESET_NAME, LTS_UKI_FILE_NAME};
use crate::root_protocol::VERSION;
use crate::traits::*;
use std::io::Read;
use std::io::{ErrorKind, Result};
const GRUB_LOCATIONS: &[&str] = &[
    "-H",
    "/etc/default",
    "/boot",
    "-maxdepth",
    "1",
    "-iname",
    "grub",
    "-printf",
    "%p:%y",
];
const GRUB_MENU: &[&str] = &[
    "/boot/grub",
    "-maxdepth",
    "1",
    "-iname",
    "grub.cfg",
    "-print",
    "-quit",
];

// Match exact names on native filesystems. A FAT mount can hold the
// conventional initramfs too, so the file extension cannot decide this.
fn image_query<'a>(directory: &'a str, name: &'a str) -> Vec<&'a str> {
    let mut query = vec![directory, "-mindepth", "1", "-maxdepth", "1"];
    query.extend(["(", "-name", name, "-o", "-iname", name]);
    query.extend(["(", "-fstype", "vfat", "-o", "-fstype", "exfat", ")", ")"]);
    query.extend(["-printf", "%y"]);
    query
}

impl BootManager for LiveEnv {
    fn read_migration(&self, file: MigrationFile) -> Result<Option<String>> {
        root::migration(file)
    }
    fn bootctl_probe(&self, probe: Discovery) -> Result<Option<String>> {
        let option = match probe {
            Discovery::Installed => "is-installed",
            Discovery::BootPath => "--print-boot-path",
            Discovery::EspPath => "--print-esp-path",
        };
        let output = command::elevated("bootctl")
            .arg(option)
            .env("LC_ALL", "C")
            .output()?;
        bootctl_result(option, output.status.code(), &output.stdout, &output.stderr)
    }
    fn boot_query(&self, query: BootQuery) -> Result<String> {
        query.validate()?;
        use BootQuery::*;
        let read =
            |program: &str, args: &[&str]| command::output(command::elevated(program).args(args));
        match query {
            GrubLocations => read("find", GRUB_LOCATIONS),
            GrubMenu => read("find", GRUB_MENU),
            StubPath => read("bootctl", &["--print-stub-path"]),
            Entries => read("bootctl", &["list"]),
            SignerState => read("sbctl", &["setup", "--print-state", "--json"]),
            Mount(path) => read(
                "findmnt",
                &[
                    "--noheadings",
                    "--raw",
                    "--output",
                    "TARGET,FSTYPE",
                    "--target",
                    &path,
                ],
            ),
            SameFile(a, b) => read("test", &[&a, "-ef", &b]),
            Canonical { dir, may_create } => read(
                "realpath",
                &[if may_create { "-m" } else { "-e" }, "--", &dir],
            ),
            ImageKind(path) => {
                let (dir, name) = path.rsplit_once('/').ok_or(ErrorKind::InvalidInput)?;
                read("find", &image_query(dir, name))
            }
            Identify(path) => read("bootctl", &["kernel-identify", &path]),
            Verify(path) => read("sbctl", &["verify", "--json", &path]),
            DeviceUuid(id) => read(
                "blkid",
                &[
                    "-s",
                    "UUID",
                    "-o",
                    "value",
                    &format!("/dev/disk/by-partuuid/{id}"),
                ],
            ),
            Crypttab => read("cat", &["--", crate::session::CRYPTTAB_PATH]),
        }
    }
    fn ensure_boot_directory(&self, dir: BootDirectory<'_>) -> Result<()> {
        command::run(command::elevated("mkdir").args(["-p", "--", dir.path()]))
    }
    fn set_lts_default(&self) -> Result<()> {
        command::run(command::elevated("bootctl").args(["set-default", LTS_UKI_FILE_NAME]))
    }
    fn rebuild_initramfs(&self, scope: Presets) -> Result<()> {
        let args: &[&str] = match scope {
            Presets::All => &["-P"],
            Presets::Lts => &["-p", LTS_PRESET_NAME],
        };
        command::run(command::elevated("mkinitcpio").args(args))
    }
    fn sign_image(&self, image: BootImage<'_>) -> Result<()> {
        command::run(command::elevated("sbctl").args([
            "sign",
            "--output",
            image.path(),
            image.path(),
        ]))
    }
    fn backup_image(&self, image: BootImage<'_>) -> Result<String> {
        let (_, name) = image
            .path()
            .rsplit_once('/')
            .ok_or(ErrorKind::InvalidInput)?;
        let mut nonce = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let path = format!(
            "{}/genoa-{name}.{:032x}",
            crate::kernel::boot_paths::BACKUP_DIR,
            u128::from_ne_bytes(nonce)
        );
        boot_operation("boot-backup", image.path(), &path)?;
        Ok(path)
    }
    fn restore_image(&self, backup: &ImageBackup, image: BootImage<'_>) -> Result<()> {
        boot_operation("boot-restore", image.path(), backup.path())
    }
    fn discard_backup(&self, backup: &ImageBackup) -> Result<()> {
        boot_operation("boot-discard", "", backup.path())
    }
    fn remove_new_image(&self, image: BootImage<'_>) -> Result<()> {
        boot_operation("boot-remove", image.path(), "")
    }
}

fn boot_operation(action: &str, image: &str, backup: &str) -> Result<()> {
    root::transact(
        &[VERSION.into(), action.into(), image.into(), backup.into()],
        None,
    )
    .map(drop)
}

// The worker independently checks bootctl's partitions without nesting sudo.
pub(crate) fn worker_boot_roots() -> Result<Vec<String>> {
    let mut roots = Vec::new();
    for option in ["--print-boot-path", "--print-esp-path"] {
        let output = command::system("bootctl")
            .arg(option)
            .env("LC_ALL", "C")
            .output()?;
        if let Some(path) =
            bootctl_result(option, output.status.code(), &output.stdout, &output.stderr)?
        {
            roots.push(crate::kernel::boot_paths::parse_root(&path)?);
        }
    }
    Ok(roots)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_only_sibling_is_not_the_image_on_a_native_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("initramfs-linux.img");
        let sibling = dir.path().join("Initramfs-linux.img");
        std::fs::write(&sibling, "unrelated").unwrap();
        let query = image_query(dir.path().to_str().unwrap(), "initramfs-linux.img");
        let probe = || {
            let output = command::system("find").args(&query).output().unwrap();
            assert!(output.status.success());
            output.stdout
        };
        assert!(probe().is_empty());
        std::fs::write(&path, "image").unwrap();
        assert_eq!(probe(), b"f");
        assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated");
    }
}
