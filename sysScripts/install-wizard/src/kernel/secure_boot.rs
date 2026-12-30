//! Output validation and Secure Boot signing for installer-initiated mkinitcpio builds.
//! Never source a preset, scan the ESP for files to sign, or infer an image
//! name from the running kernel. Only active outputs of this build qualify.

use super::inputs::CmdlinePolicy;
use super::{LTS_PRESET_PATH, Rebuild, RebuildError, boot_paths, rollback};
use crate::traits::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

const EFI: &str = "/sys/firmware/efi";
const EFIVARS: &str = "/sys/firmware/efi/efivars";
pub(super) const SECURE_BOOT_VAR: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const PRESETS: &str = "/etc/mkinitcpio.d";

pub(super) fn is_uefi(sys: &impl SystemProbe) -> Result<bool> {
    sys.directory_present(Path::new(EFI))
}

pub(super) fn enabled(sys: &(impl SystemProbe + UserCommands)) -> Result<bool> {
    Ok(is_uefi(sys)? && enabled_on_uefi(sys)?)
}

pub(super) fn enabled_on_uefi(sys: &(impl SystemProbe + UserCommands)) -> Result<bool> {
    let bytes = match sys.read_file_bytes(Path::new(SECURE_BOOT_VAR)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            confirm_missing_variable(sys)?;
            return Ok(false);
        }
        Err(e) => {
            return Err(Error::new(
                e.kind(),
                format!("Cannot read {SECURE_BOOT_VAR}: {e}"),
            ));
        }
    };

    // efivarfs prefixes the one-byte SecureBoot value with four attribute bytes.
    match bytes.as_slice() {
        [_, _, _, _, 0] => Ok(false),
        [_, _, _, _, 1] => Ok(true),
        _ => Err(Error::new(
            ErrorKind::InvalidData,
            "Unexpected Secure Boot firmware value. Refusing to rebuild.",
        )),
    }
}

// An unmounted efivarfs hides every variable. A firmware read can also fail
// after lookup, so require the entry to be absent from the mounted directory.
fn confirm_missing_variable(sys: &(impl SystemProbe + UserCommands)) -> Result<()> {
    let fs = sys
        .command_output("findmnt", &["-nro", "FSTYPE", "-M", EFIVARS])
        .map_err(|e| Error::other(format!("Cannot verify efivarfs at {EFIVARS}: {e}")))?;
    if fs.trim() != "efivarfs" {
        return Err(Error::other(format!("Expected efivarfs at {EFIVARS}")));
    }

    let names = sys.list_dir_file_names(Path::new(EFIVARS))?;
    if names
        .iter()
        .any(|name| Path::new(SECURE_BOOT_VAR).ends_with(name))
    {
        return Err(Error::other(format!(
            "{SECURE_BOOT_VAR} exists but could not be read"
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Image {
    Uki,
    Initramfs,
}

pub(super) type Outputs = BTreeMap<String, Image>;

pub(super) fn targets(
    sys: &(impl SystemProbe + UserCommands + BootManager),
    scope: &Rebuild<'_>,
) -> Result<Outputs> {
    let paths = match scope {
        Rebuild::Lts(_) => vec![Path::new(LTS_PRESET_PATH).to_owned()],
        Rebuild::All => sys
            .list_dir_file_names(Path::new(PRESETS))?
            .into_iter()
            .filter(|name| !name.starts_with('.') && name.ends_with(".preset"))
            .map(|name| Path::new(PRESETS).join(name))
            .collect(),
    };
    let mut images = Outputs::new();
    for path in paths {
        if !sys.is_regular_file(&path)? {
            return Err(Error::other(format!(
                "Expected a regular preset at {}",
                path.display()
            )));
        }
        let preset = sys.read_file_to_string(&path)?;
        let Some(outputs) = preset_images(&preset) else {
            return Err(Error::other(format!(
                "Cannot safely determine the active images in {}. Review this preset before rebuilding.",
                path.display()
            )));
        };
        add_outputs(&mut images, outputs)?;
    }
    if images.is_empty() {
        return Err(Error::other("No active boot image destinations found."));
    }
    if let Rebuild::Lts(uki) = scope
        && !uki
            .path
            .to_str()
            .is_some_and(|path| images.get(path) == Some(&Image::Uki))
    {
        return Err(Error::other(
            "The active LTS preset does not produce the requested boot entry.",
        ));
    }
    validate_outputs(sys, &images)?;
    Ok(images)
}

// A duplicate can overwrite another kernel during mkinitcpio -P, even
// without Secure Boot. Compare case-insensitively for FAT partitions.
pub(super) fn add_outputs(images: &mut Outputs, outputs: Vec<(&str, Image)>) -> Result<()> {
    for (output, kind) in outputs {
        if images
            .keys()
            .any(|existing| existing.eq_ignore_ascii_case(output))
        {
            return Err(Error::other(format!(
                "Multiple presets write the same image: {output}"
            )));
        }
        images.insert(output.to_owned(), kind);
    }
    Ok(())
}

pub(super) fn validate_outputs(
    sys: &(impl SystemProbe + UserCommands + BootManager),
    images: &Outputs,
) -> Result<()> {
    // With no UKIs we use the conventional mkinitcpio recovery path.
    if images.values().any(|kind| *kind == Image::Uki) {
        let roots = boot_paths::roots(sys)?;
        let mut checked = BTreeSet::new();
        for (path, kind) in images {
            match kind {
                Image::Uki => boot_paths::validate_uki(path, &roots)?,
                Image::Initramfs => boot_paths::validate_initramfs(path, &roots)?,
            }
            let (directory, _) = path
                .rsplit_once('/')
                .ok_or_else(|| Error::other("Invalid boot image path"))?;
            if checked.insert(directory) {
                boot_paths::check_directory(sys, directory, false)?;
            }
        }
    }
    Ok(())
}

// The stock presets are shell assignments. Accept literal values only. A
// computed path or an option overriding -U would make our signing list unsafe.
fn literal(value: &str) -> Option<&str> {
    let value = value.trim();
    if let Some(quote @ ('\'' | '"')) = value.chars().next() {
        let (inner, tail) = value[1..].split_once(quote)?;
        if !tail.is_empty()
            && !(tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#'))
        {
            return None;
        }
        return Some(inner);
    }
    let (word, tail) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    (tail.trim().is_empty() || tail.trim_start().starts_with('#')).then_some(word)
}

fn preset_images(preset: &str) -> Option<Vec<(&str, Image)>> {
    parse_images(preset, None)
}

// Signing inventories all outputs regardless of their command line source.
pub(super) fn parse_images(
    preset: &str,
    policy: Option<CmdlinePolicy>,
) -> Option<Vec<(&str, Image)>> {
    let require_default_cmdline = policy.is_some();
    let mut fields = BTreeMap::new();
    let mut active = None;
    for line in preset.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line.split_once('=')?;
        if !identifier(name) {
            return None;
        }
        if name == "PRESETS" {
            let (names, tail) = value.strip_prefix('(')?.split_once(')')?;
            if active.is_some() || !(tail.trim().is_empty() || tail.trim_start().starts_with('#')) {
                return None;
            }
            active = Some(names);
            continue;
        }
        let value = literal(value)?;
        if value.contains(['$', '`', '\\', ';', '(', ')', '<', '>', '|', '&'])
            || fields.insert(name, value).is_some()
        {
            return None;
        }
    }

    let mut images = Vec::new();
    let names = active?;
    if names.trim().is_empty() {
        return None;
    }
    for raw in names.split_whitespace() {
        let name = literal(raw)?;
        if !identifier(name) {
            return None;
        }
        let field = |suffix: &str| fields.get(format!("{name}_{suffix}").as_str()).copied();
        let kver = field("kver")
            .filter(|s| !s.is_empty())
            .or_else(|| fields.get("ALL_kver").copied());
        if kver.is_none_or(str::is_empty) {
            return None;
        }
        let options = field("options").unwrap_or("");
        if !supported_options(options, require_default_cmdline) {
            return None;
        }
        if require_default_cmdline {
            let cmdline = field("cmdline")
                .filter(|s| !s.is_empty())
                .or_else(|| fields.get("ALL_cmdline").copied());
            let config = field("config")
                .filter(|s| !s.is_empty())
                .or_else(|| fields.get("ALL_config").copied());
            if cmdline.is_some_and(|path| !path.is_empty() && path != super::inputs::CMDLINE)
                || config.is_some_and(|path| !path.is_empty() && path != "/etc/mkinitcpio.conf")
            {
                return None;
            }
        }
        // mkinitcpio accepts the legacy _efi_image only if _uki is unset.
        let uki = field("uki")
            .or_else(|| field("efi_image"))
            .filter(|s| !s.is_empty());
        let image = field("image").filter(|s| !s.is_empty());
        if require_default_cmdline && uki.is_none() && image.is_none() {
            return None;
        }
        // A separate .img may also be booted with external arguments, even
        // when the same preset writes a UKI. Don't change its unlock hooks.
        if policy == Some(CmdlinePolicy::EncryptedRoot) && image.is_some() {
            return None;
        }
        if let Some(path) = uki {
            images.push((path, Image::Uki));
        }
        if let Some(path) = image {
            images.push((path, Image::Initramfs));
        }
    }
    Some(images)
}

#[test]
fn signing_and_cmdline_discovery_agree_on_the_legacy_uki_fallback() {
    let base = "ALL_kver=/boot/vmlinuz-linux\nPRESETS=(default)\ndefault_image=/boot/linux.img\ndefault_efi_image=/boot/legacy.efi\n";
    for (setting, expected) in [
        ("", Some("/boot/legacy.efi")),
        (r#"default_uki="""#, None),
        ("default_uki=/boot/current.efi", Some("/boot/current.efi")),
    ] {
        let preset = format!("{base}{setting}");
        let images = preset_images(&preset).unwrap();
        assert!(parse_images(&preset, Some(CmdlinePolicy::UkiDefaults)).as_ref() == Some(&images));
        assert!(images.contains(&("/boot/linux.img", Image::Initramfs)));
        let ukis: Vec<_> = images
            .into_iter()
            .filter_map(|(path, kind)| (kind == Image::Uki).then_some(path))
            .collect();
        assert_eq!(ukis, expected.into_iter().collect::<Vec<_>>());
    }
}

// mkinitcpio passes these arguments to another invocation of itself. Options
// like -U can redirect the output and --help can succeed without building it.
fn supported_options(options: &str, require_default_cmdline: bool) -> bool {
    let mut args = options.split_ascii_whitespace();
    while let Some(arg) = args.next() {
        match arg {
            "--no-ukify" | "-v" | "--verbose" => {}
            "--no-cmdline" if !require_default_cmdline => {}
            "--splash" | "--cmdline" | "-S" | "--skiphooks" | "-A" | "--addhooks" => {
                let Some(value) = args.next().filter(|value| !value.starts_with('-')) else {
                    return false;
                };
                // Stock fallbacks skip autodetection. Other hook overrides can
                // drop sd-encrypt even if the main configuration is correct.
                let fallback = matches!(arg, "-S" | "--skiphooks") && value == "autodetect";
                if require_default_cmdline && arg != "--splash" && !fallback {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn check_signer(sys: &(impl SystemProbe + UserCommands)) -> Result<()> {
    if !sys.command_exists("sbctl") {
        return Err(Error::other(
            "Secure Boot is enabled but sbctl is unavailable. No UKIs rebuilt.",
        ));
    }
    let state = sys.command_output("sudo", &["sbctl", "setup", "--print-state", "--json"])?;
    if serde_json::from_str::<Value>(&state)?["installed"] != true {
        return Err(Error::other(
            "Secure Boot is enabled but sbctl is not configured. No UKIs rebuilt.",
        ));
    }
    Ok(())
}

fn sign_and_verify(sys: &impl UserCommands, image: &str) -> Result<()> {
    let kind = sys.command_output("sudo", &["bootctl", "kernel-identify", image])?;
    if kind.trim() != "uki" {
        return Err(Error::other(format!(
            "Refusing to sign {image}: expected a unified kernel image."
        )));
    }
    // An existing sbctl database entry can redirect signing to a different
    // file. Keep the destination inside the set we backed up and will verify.
    sys.run_cmd("sudo", &["sbctl", "sign", "--output", image, image])?;
    // sbctl 0.18 can exit successfully even for unsigned or missing images.
    let report = sys.command_output("sudo", &["sbctl", "verify", "--json", image])?;
    let files: Vec<Value> = serde_json::from_str(&report).map_err(|e| {
        Error::other(format!(
            "Invalid sbctl verification report for {image}: {e}"
        ))
    })?;
    if !matches!(files.as_slice(), [file] if file["file_name"] == image && file["is_signed"] == 1) {
        return Err(Error::other(format!(
            "sbctl did not verify the rebuilt UKI {image}"
        )));
    }
    Ok(())
}

pub(super) fn rebuild_signed(
    sys: &(impl SystemProbe + UserCommands),
    images: &Outputs,
    build: impl FnOnce() -> Result<()>,
) -> std::result::Result<(), RebuildError> {
    check_signer(sys).map_err(RebuildError::preflight)?;
    if !super::hooks::post_hook_available(sys) {
        eprintln!(
            "   ⚠️  The packaged sbctl post-hook is missing or overridden. Check your signing setup before future kernel updates. Genoa verifies this build only."
        );
    }
    rollback::with_backups(sys, images.keys(), || {
        build()?;
        for (image, kind) in images {
            if !rollback::existing_image(sys, image)? {
                return Err(Error::other(format!("mkinitcpio did not produce {image}")));
            }
            if *kind == Image::Uki {
                sign_and_verify(sys, image)?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unset_uki_uses_the_legacy_efi_image() {
        let preset = "PRESETS=(default)\nALL_kver=/boot/vmlinuz-linux\ndefault_efi_image=/boot/EFI/Linux/legacy.efi\n";
        let legacy = preset_images(preset).unwrap();
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].0, "/boot/EFI/Linux/legacy.efi");
        let disabled = format!("{preset}default_uki=\"\"\n");
        assert!(preset_images(&disabled).unwrap().is_empty());
    }
}
