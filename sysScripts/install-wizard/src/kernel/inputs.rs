//! Decide which boot inputs Genoa can manage without evaluating shell presets.
use super::secure_boot;
use crate::traits::CmdExecutor;
use std::io::Result;
use std::path::Path;

pub const CMDLINE: &str = "/etc/kernel/cmdline";
const PRESETS: &str = "/etc/mkinitcpio.d";

pub fn uses_mkinitcpio(sys: &impl CmdExecutor) -> bool {
    let hook = Path::new("/etc/pacman.d/hooks/90-mkinitcpio-install.hook");
    sys.command_exists("mkinitcpio")
        && !sys.command_exists("dracut")
        && !sys.command_exists("booster")
        && !sys.is_symlink(hook)
        && !sys.path_exists(hook)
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

/// Return the UKIs built from the single editable file. A conventional image
/// alongside a UKI is fine, but a standalone initramfs has an external cmdline.
pub fn cmdline_images(sys: &impl CmdExecutor) -> Result<Vec<String>> {
    let drop_ins = Path::new("/etc/cmdline.d");
    let presets = Path::new(PRESETS);
    if !uses_mkinitcpio(sys)
        || !sys.is_regular_file(Path::new(CMDLINE))?
        || sys.path_exists(Path::new("/etc/default/grub"))
        || sys.is_symlink(drop_ins)
        || (sys.path_exists(drop_ins)
            && (!sys.path_is_dir(drop_ins) || !sys.list_dir_file_names(drop_ins)?.is_empty()))
        || !sys.path_is_dir(presets)
        || sys.is_symlink(presets)
    {
        return Ok(Vec::new());
    }

    let mut images = Vec::new();
    for name in sys.list_dir_file_names(presets)? {
        if name.starts_with('.') || !name.ends_with(".preset") {
            continue;
        }
        let path = presets.join(name);
        if !sys.is_regular_file(&path)? {
            return Ok(Vec::new());
        }
        let preset = sys.read_file_to_string(&path)?;
        let Some(outputs) = secure_boot::default_cmdline_images(&preset) else {
            return Ok(Vec::new());
        };
        images.extend(outputs.into_iter().map(str::to_owned));
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;

    #[test]
    fn only_confirm_a_shared_source_for_all_active_entries() {
        let env = MockEnv::with_uki();
        env.mock_files
            .borrow_mut()
            .insert(CMDLINE.into(), "rw".into());
        let path = "/etc/mkinitcpio.d/linux.preset";
        let stock = env.mock_files.borrow()[path].clone();
        assert!(secure_boot::default_cmdline_images(
            "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default fallback)\ndefault_uki=/boot/EFI/Linux/linux.efi\nfallback_uki=/boot/EFI/Linux/fallback.efi\nfallback_options='-S autodetect'"
        ).is_some());
        assert_eq!(cmdline_images(&env).unwrap().len(), 1);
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
            assert!(cmdline_images(&env).unwrap().is_empty(), "{extra}");
        }
        env.mock_files.borrow_mut().insert(
            path.into(),
            format!(
                "{stock}fallback_cmdline=/etc/unused\ndefault_options='--splash /boot/splash.bmp'"
            ),
        );
        assert_eq!(cmdline_images(&env).unwrap().len(), 1);
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.d/linux-zen.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux-zen\nPRESETS=(default)\ndefault_image=/boot/zen.img"
                .into(),
        );
        assert!(cmdline_images(&env).unwrap().is_empty());
    }

    #[test]
    fn alternative_generators_and_masked_hooks_disable_boot_edits() {
        for tool in ["dracut", "booster"] {
            let mut env = MockEnv::with_uki();
            env.available_commands.insert(tool.into());
            assert!(!uses_mkinitcpio(&env));
            assert!(crate::kernel::prepare_lts_uki(&env).unwrap().is_none());
            assert!(crate::kernel::rebuild_all(&env).is_err());
            assert!(env.cmd_log.borrow().is_empty());
        }
        let env = MockEnv::with_uki();
        env.symlink_paths.borrow_mut().insert(
            "/etc/pacman.d/hooks/90-mkinitcpio-install.hook".into(),
            "/dev/null".into(),
        );
        assert!(!uses_mkinitcpio(&env));
    }
}
