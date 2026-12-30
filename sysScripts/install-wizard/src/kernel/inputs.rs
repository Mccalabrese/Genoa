//! Decide which boot inputs Genoa can manage without evaluating shell presets.
use super::secure_boot::{self, Image, Outputs};
use crate::traits::*;
use std::io::Result;
use std::path::Path;

pub const CMDLINE: &str = "/etc/kernel/cmdline";
const PRESETS: &str = "/etc/mkinitcpio.d";
pub(crate) const LOADER_INFO: &str =
    "/sys/firmware/efi/efivars/LoaderInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";

fn uses_mkinitcpio(sys: &impl SystemProbe) -> bool {
    let hook = Path::new("/etc/pacman.d/hooks/90-mkinitcpio-install.hook");
    sys.command_exists("mkinitcpio")
        && !sys.command_exists("dracut")
        && !sys.command_exists("booster")
        && !sys.is_symlink(hook)
        && !sys.path_exists(hook)
}

/// An ESP can contain several loaders. LoaderInfo identifies the one used
/// for this boot, while bootctl is-installed only checks files on the ESP.
pub fn manages_boot(sys: &(impl SystemProbe + UserCommands)) -> bool {
    if !uses_mkinitcpio(sys)
        || !sys
            .read_file_bytes(Path::new(LOADER_INFO))
            .is_ok_and(|bytes| systemd_boot_loader(&bytes))
    {
        return false;
    }
    match grub_config_present(sys) {
        Ok(present) => !present,
        Err(error) => {
            eprintln!(
                "   ⚠️  Could not check for GRUB configuration. Leaving boot settings alone: {error}"
            );
            false
        }
    }
}

// The installer user may not be able to traverse /boot. Only a successful
// search with no matches proves absence. Never follow a grub symlink.
pub(crate) const GRUB_LOCATIONS: &[&str] = &[
    "find",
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
pub(crate) const GRUB_MENU: &[&str] = &[
    "find",
    "/boot/grub",
    "-maxdepth",
    "1",
    "-iname",
    "grub.cfg",
    "-print",
    "-quit",
];

fn grub_config_present(sys: &impl UserCommands) -> Result<bool> {
    let matches = sys.command_output("sudo", GRUB_LOCATIONS)?;
    match matches.as_str() {
        "" => Ok(false),
        "/boot/grub:d" => Ok(!sys.command_output("sudo", GRUB_MENU)?.is_empty()),
        // /etc/default/grub, a symlink, or an unexpected layout.
        _ => Ok(true),
    }
}

fn systemd_boot_loader(bytes: &[u8]) -> bool {
    // efivarfs adds four attribute bytes before the NUL-terminated UTF-16LE value.
    let [_, _, _, _, name @ .., 0, 0] = bytes else {
        return false;
    };
    let (units, []) = name.as_chunks::<2>() else {
        return false;
    };
    let words = units.iter().copied().map(u16::from_le_bytes);
    let Ok(loader) = char::decode_utf16(words).collect::<std::result::Result<String, _>>() else {
        return false;
    };
    loader
        .strip_prefix("systemd-boot ")
        .is_some_and(|version| !version.is_empty() && !version.contains(char::is_control))
}

/// mkinitcpio.conf is sourced by Bash. Only edit a single, literal array
/// in a file made up of stock assignments. A declaration, sourced file or
/// shell expression elsewhere could change which hooks or modules are used.
pub fn initcpio_array(contents: &str, target: &str) -> Option<std::ops::Range<usize>> {
    if contents.contains(['\r', '\0']) {
        return None;
    }

    let mut found = None;
    let mut offset = 0;
    for line in contents.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let text = line.trim_start_matches([' ', '\t']);
        if text.starts_with('#') || text == "\n" || text.is_empty() {
            continue;
        }
        let (name, value) = text.split_once('=')?;
        let value = match value.split_once('#') {
            Some((prefix, _)) if prefix.ends_with([' ', '\t']) => prefix,
            Some(_) => return None,
            None => value,
        };
        let value = value.trim_end_matches([' ', '\t', '\n']);
        match name {
            "MODULES" | "HOOKS" | "BINARIES" | "FILES" | "COMPRESSION_OPTIONS" => {
                let words = value.strip_prefix('(')?.strip_suffix(')')?;
                let punctuation: &[u8] = match name {
                    "MODULES" | "HOOKS" => b" \t_-.",
                    _ => b" \t_-./:+=",
                };
                if !words
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
                {
                    return None;
                }
                if name == target {
                    let body = start + line.find('(')? + 1;
                    if found.replace(body..body + words.len()).is_some() {
                        return None;
                    }
                }
            }
            "COMPRESSION" | "MODULES_DECOMPRESS" => {
                let word = match value.chars().next()? {
                    quote @ ('\'' | '"') => value[1..].strip_suffix(quote)?,
                    _ => value,
                };
                if !word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    found
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CmdlinePolicy {
    /// Only UKIs consume these optional flags. Leave conventional entries alone.
    UkiDefaults,
    /// Changing the unlock hook affects every initramfs rebuilt by mkinitcpio.
    EncryptedRoot,
}

pub fn uki_default_images(
    sys: &(impl SystemProbe + UserCommands + BootManager),
) -> Result<Vec<String>> {
    cmdline_images(sys, CmdlinePolicy::UkiDefaults)
}

fn cmdline_images(
    sys: &(impl SystemProbe + UserCommands + BootManager),
    policy: CmdlinePolicy,
) -> Result<Vec<String>> {
    let drop_ins = Path::new("/etc/cmdline.d");
    let presets = Path::new(PRESETS);
    if !manages_boot(sys)
        || !sys.is_regular_file(Path::new(CMDLINE))?
        || sys.is_symlink(drop_ins)
        || (sys.directory_present(drop_ins)? && !sys.list_dir_file_names(drop_ins)?.is_empty())
        || sys.is_symlink(presets)
        || !sys.directory_present(presets)?
    {
        return Ok(Vec::new());
    }

    let mut images = Outputs::new();
    for name in sys.list_dir_file_names(presets)? {
        if name.starts_with('.') || !name.ends_with(".preset") {
            continue;
        }
        let path = presets.join(name);
        if !sys.is_regular_file(&path)? {
            return Ok(Vec::new());
        }
        let preset = sys.read_file_to_string(&path)?;
        let Some(outputs) = secure_boot::parse_images(&preset, Some(policy)) else {
            return Ok(Vec::new());
        };
        if let Err(error) = secure_boot::add_outputs(&mut images, outputs) {
            eprintln!("   ⚠️  {error}");
            return Ok(Vec::new());
        }
    }
    if let Err(error) = secure_boot::validate_outputs(sys, &images) {
        eprintln!("   ⚠️  {error}");
        return Ok(Vec::new());
    }
    Ok(images
        .into_iter()
        .filter_map(|(path, kind)| (kind == Image::Uki).then_some(path))
        .collect())
}

pub fn can_migrate_encrypted_root(
    sys: &(impl SystemProbe + UserCommands + BootManager),
) -> Result<bool> {
    let images = cmdline_images(sys, CmdlinePolicy::EncryptedRoot)?;
    Ok(booted_from_uki(sys, &images))
}

pub fn booted_from_uki(sys: &impl UserCommands, images: &[String]) -> bool {
    if images.is_empty() {
        return false;
    }
    let Ok(path) = sys.command_output("sudo", &["bootctl", "--print-stub-path"]) else {
        return false;
    };
    // bootctl resolves the stub to a Linux path. Never infer a mount from
    // an EFI suffix, which may exist on both the ESP and XBOOTLDR.
    let path = path.strip_suffix('\n').unwrap_or(&path);
    if !path.starts_with('/')
        || path.contains(['\n', '\r'])
        || path[1..]
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return false;
    }
    if images.iter().any(|image| image == path) {
        return true;
    }
    let mut candidates = images
        .iter()
        .filter(|image| image.eq_ignore_ascii_case(path));
    let Some(image) = candidates.next() else {
        return false;
    };
    candidates.next().is_none() && same_fat_image(sys, path, image)
}

fn same_fat_image(sys: &impl UserCommands, stub: &str, image: &str) -> bool {
    let Ok(mount) = sys.command_output(
        "sudo",
        &[
            "findmnt",
            "--noheadings",
            "--raw",
            "--output",
            "TARGET,FSTYPE",
            "--target",
            stub,
        ],
    ) else {
        return false;
    };
    let mut fields = mount.split_ascii_whitespace();
    let (Some(root), Some("vfat" | "exfat"), None) = (fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    // Only the part below the mount point can be case-insensitive.
    Path::new(stub).starts_with(root)
        && Path::new(image).starts_with(root)
        && sys
            .command_output("sudo", &["test", stub, "-ef", image])
            .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;

    #[test]
    fn only_manage_the_loader_that_started_this_boot() {
        let mut env = MockEnv::with_systemd_boot();
        assert!(manages_boot(&env));
        env.available_commands.insert("bootctl".into());
        env.command_outputs.borrow_mut().insert(
            ("sudo".into(), vec!["bootctl".into(), "is-installed".into()]),
            "yes\n".into(),
        );
        env.unreadable_files.insert(LOADER_INFO.into());
        assert!(!manages_boot(&env));
        env.unreadable_files.clear();
        env.mock_files.borrow_mut().remove(LOADER_INFO);
        assert!(!manages_boot(&env));
        for name in [
            "GRUB 2.12\0",
            "systemd-boot 261",
            "systemd-boot \0",
            "systemd-boot 261\0x\0",
        ] {
            let mut bytes = vec![6, 0, 0, 0];
            bytes.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
            env.mock_files
                .borrow_mut()
                .insert(LOADER_INFO.into(), String::from_utf8(bytes).unwrap());
            assert!(!manages_boot(&env), "{name:?}");
            assert!(crate::kernel::prepare_lts_uki(&env).unwrap().is_none());
        }
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn private_boot_requires_a_successful_grub_probe() {
        let mut env = MockEnv::with_systemd_boot();
        env.unreadable_files.insert("/boot".into());
        let sudo = "sudo";
        assert!(manages_boot(&env));

        for result in [
            "/etc/default/grub:l",
            "/boot/grub:l",
            "/boot/grub:f",
            "unexpected",
        ] {
            env.mock_output(sudo, GRUB_LOCATIONS, result);
            assert!(!manages_boot(&env), "{result}");
        }
        env.mock_output(sudo, GRUB_LOCATIONS, "/boot/grub:d");
        env.mock_output(sudo, GRUB_MENU, "");
        assert!(manages_boot(&env));
        env.mock_output(sudo, GRUB_MENU, "/boot/grub/grub.cfg\n");
        assert!(!manages_boot(&env));
        env.mock_output(sudo, GRUB_MENU, "");

        for args in [GRUB_MENU, GRUB_LOCATIONS] {
            env.failing_commands.borrow_mut().insert((
                sudo.into(),
                args.iter().map(|arg| (*arg).to_owned()).collect(),
            ));
            assert!(grub_config_present(&env).is_err());
            assert!(!manages_boot(&env));
            assert!(crate::kernel::prepare_lts_uki(&env).unwrap().is_none());
            assert!(crate::kernel::rebuild_all(&env).is_err());
            assert!(env.operations.borrow().is_empty());
            env.failing_commands.borrow_mut().clear();
        }
    }

    #[test]
    fn reject_bad_or_duplicate_uki_outputs_before_cmdline_edits() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw\n".into());
        let secondary = "/etc/mkinitcpio.d/linux-zen.preset";
        for output in [
            "bad",
            "/srv/backups/zen.efi",
            "/boot/EFI/Linux/../zen.efi",
            "/boot/EFI/Linux/arch-linux.efi",
            "/boot/EFI/Linux/ARCH-linux.efi",
        ] {
            env.mock_files.borrow_mut().insert(
                secondary.into(),
                format!(
                    "ALL_kver=/boot/vmlinuz-linux-zen\nPRESETS=(default)\ndefault_uki={output}\n"
                ),
            );
            assert!(uki_default_images(&env).unwrap().is_empty(), "{output}");
            assert!(!can_migrate_encrypted_root(&env).unwrap(), "{output}");
            crate::session::configure_quiet_boot(&env).unwrap();
            assert!(crate::kernel::rebuild_all(&env).is_err(), "{output}");
            assert_eq!(env.mock_files.borrow()[CMDLINE], "rw\n");
            assert!(env.operations.borrow().is_empty(), "{output}");
        }
    }

    #[test]
    fn cmdline_requires_a_discovered_partition_and_a_real_uki_directory() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw".into());
        env.mock_output("sudo", &["bootctl", "--print-boot-path"], "/other");
        assert!(uki_default_images(&env).unwrap().is_empty());
        env.mock_output("sudo", &["bootctl", "--print-esp-path"], "/boot");
        assert!(can_migrate_encrypted_root(&env).unwrap());

        env.mock_output(
            "sudo",
            &["realpath", "-e", "--", "/boot/EFI/Linux"],
            "/redirected",
        );
        assert!(uki_default_images(&env).unwrap().is_empty());
        assert!(!can_migrate_encrypted_root(&env).unwrap());
    }

    #[test]
    fn a_conventional_fallback_still_needs_an_unambiguous_preset() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw".into());
        let path = "/etc/mkinitcpio.d/linux.preset";
        let preset = "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default fallback)\ndefault_uki=/boot/EFI/Linux/arch-linux.efi\n";
        let fallback = "fallback_image=/boot/initramfs-linux-fallback.img\n";
        for extra in [
            "",
            "fallback_config=/etc/custom.conf",
            "fallback_cmdline=/etc/other",
            "fallback_options='--cmdline /etc/other'",
        ] {
            let output = if extra.is_empty() { "" } else { fallback };
            env.mock_files
                .borrow_mut()
                .insert(path.into(), format!("{preset}{output}{extra}"));
            assert!(uki_default_images(&env).unwrap().is_empty(), "{extra}");
        }
        env.mock_files.borrow_mut().insert(
            path.into(),
            format!("{preset}{fallback}fallback_options='-S autodetect'"),
        );
        assert_eq!(
            uki_default_images(&env).unwrap(),
            ["/boot/EFI/Linux/arch-linux.efi"]
        );
        assert!(!can_migrate_encrypted_root(&env).unwrap());
    }

    #[test]
    fn stub_case_variants_require_the_same_file_on_a_fat_mount() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw".into());
        let stub = "/boot/efi/linux/ARCH-linux.EFI";
        let image = "/boot/EFI/Linux/arch-linux.efi";
        let output = |args: &[&str], value: &str| {
            env.command_outputs.borrow_mut().insert(
                (
                    "sudo".into(),
                    args.iter().map(|s| (*s).to_owned()).collect(),
                ),
                value.into(),
            );
        };
        let bootctl = ["bootctl", "--print-stub-path"];
        let findmnt = [
            "findmnt",
            "--noheadings",
            "--raw",
            "--output",
            "TARGET,FSTYPE",
            "--target",
            stub,
        ];
        output(&bootctl, stub);
        output(&findmnt, "/boot vfat\n");
        assert!(!can_migrate_encrypted_root(&env).unwrap());
        output(&["test", stub, "-ef", image], "");
        assert!(can_migrate_encrypted_root(&env).unwrap());
        for mount in [
            "/boot ext4",
            "/BOOT vfat",
            "/boot vfat\n/efi vfat",
            "/boot/efi vfat",
        ] {
            output(&findmnt, mount);
            assert!(!can_migrate_encrypted_root(&env).unwrap(), "{mount}");
        }
        output(&findmnt, "/boot vfat");
        for path in [
            "/efi/EFI/Linux/arch-linux.efi",
            "/EFI/Linux/arch-linux.efi",
            "EFI/Linux/arch-linux.efi",
        ] {
            output(&bootctl, path);
            assert!(!can_migrate_encrypted_root(&env).unwrap(), "{path}");
        }
    }

    #[test]
    fn only_confirm_a_shared_source_for_all_active_entries() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw".into());
        let path = "/etc/mkinitcpio.d/linux.preset";
        let stock = env.mock_files.borrow()[path].clone();
        assert!(secure_boot::parse_images(
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default fallback)\ndefault_uki=/boot/EFI/Linux/linux.efi\nfallback_uki=/boot/EFI/Linux/fallback.efi\nfallback_options='-S autodetect'", Some(CmdlinePolicy::EncryptedRoot)
        ).is_some());
        assert!(can_migrate_encrypted_root(&env).unwrap());
        for extra in [
            "ALL_cmdline='/etc/alternate'",
            "default_cmdline=/etc/alternate",
            "default_options='--cmdline /etc/alternate'",
            "default_options='--no-cmdline'",
            "default_options='-S sd-encrypt'",
            "default_config='/etc/custom.conf'",
        ] {
            env.mock_files
                .borrow_mut()
                .insert(path.into(), format!("{stock}{extra}\n"));
            assert!(uki_default_images(&env).unwrap().is_empty(), "{extra}");
        }
        env.mock_files.borrow_mut().insert(
            path.into(),
            format!(
                "{stock}fallback_cmdline=/etc/unused\ndefault_options='--splash /boot/splash.bmp'"
            ),
        );
        assert!(can_migrate_encrypted_root(&env).unwrap());
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux-zen.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux-zen\nPRESETS=(default)\ndefault_image=/boot/zen.img"
                .into(),
        );
        assert!(!uki_default_images(&env).unwrap().is_empty());
        assert!(!can_migrate_encrypted_root(&env).unwrap());
    }

    #[test]
    fn alternative_generators_and_masked_hooks_disable_boot_edits() {
        for tool in ["dracut", "booster"] {
            let mut env = MockEnv::with_uki();
            env.available_commands.insert(tool.into());
            assert!(!uses_mkinitcpio(&env));
            assert!(crate::kernel::prepare_lts_uki(&env).unwrap().is_none());
            assert!(crate::kernel::rebuild_all(&env).is_err());
            assert!(env.operations.borrow().is_empty());
        }
        let env = MockEnv::with_uki();
        env.symlink_paths.borrow_mut().insert(
            "/etc/pacman.d/hooks/90-mkinitcpio-install.hook".into(),
            "/dev/null".into(),
        );
        assert!(!uses_mkinitcpio(&env));
    }
}
