//! Secure Boot checks for installer-initiated mkinitcpio builds.
//! Never source a preset, scan the ESP for files to sign, or infer an image
//! name from the running kernel. Only active outputs of this build qualify.

use super::{LTS_PRESET_PATH, Rebuild};
use crate::traits::CmdExecutor;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, Result};
use std::path::Path;

const EFI: &str = "/sys/firmware/efi";
pub(super) const SECURE_BOOT_VAR: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const PRESETS: &str = "/etc/mkinitcpio.d";

pub(super) fn enabled(sys: &impl CmdExecutor) -> Result<bool> {
    if !sys.path_is_dir(Path::new(EFI)) {
        return Ok(false);
    }
    // efivarfs prefixes the one-byte SecureBoot value with four attribute bytes.
    // An unreadable or unexpected value on UEFI is not evidence of disabled SB.
    let value = sys
        .command_output("/usr/bin/od", &["-An", "-tu1", "-j4", SECURE_BOOT_VAR])
        .map_err(|e| {
            Error::other(format!(
                "Cannot determine Secure Boot state before rebuilding: {e}"
            ))
        })?;
    match value.trim() {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(Error::other(
            "Unexpected Secure Boot firmware value. Refusing to rebuild.",
        )),
    }
}

pub(super) fn targets(sys: &impl CmdExecutor, scope: &Rebuild<'_>) -> Result<BTreeSet<String>> {
    let paths = match scope {
        Rebuild::Lts(_) => vec![Path::new(LTS_PRESET_PATH).to_owned()],
        Rebuild::All => sys
            .list_dir_file_names(Path::new(PRESETS))?
            .into_iter()
            .filter(|name| !name.starts_with('.') && name.ends_with(".preset"))
            .map(|name| Path::new(PRESETS).join(name))
            .collect(),
    };
    if paths.is_empty() {
        return Err(Error::other(
            "No mkinitcpio presets found. Refusing to guess Secure Boot outputs.",
        ));
    }
    let mut images = BTreeSet::new();
    for path in paths {
        let preset = sys.read_file_to_string(&path)?;
        let outputs = preset_images(&preset).ok_or_else(|| Error::other(format!(
            "Cannot safely determine the active UKIs in {}. Review this preset before rebuilding with Secure Boot.",
            path.display()
        )))?;
        for output in outputs {
            if images
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(output))
            {
                return Err(Error::other(format!(
                    "Multiple presets write the same UKI: {output}"
                )));
            }
            images.insert(output.to_owned());
        }
    }
    if let Rebuild::Lts(uki) = scope
        && !uki.path.to_str().is_some_and(|path| images.contains(path))
    {
        return Err(Error::other(
            "The active LTS preset does not produce the requested boot entry.",
        ));
    }
    Ok(images)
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

fn preset_images(preset: &str) -> Option<Vec<&str>> {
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
        if !supported_options(field("options").unwrap_or("")) {
            return None;
        }
        // mkinitcpio accepts the legacy _efi_image only if _uki is unset.
        if let Some(path) = field("uki")
            .or_else(|| field("efi_image"))
            .filter(|s| !s.is_empty())
        {
            if !valid_uki_path(path) {
                return None;
            }
            images.push(path);
        }
    }
    Some(images)
}

// mkinitcpio passes these arguments to another invocation of itself. Options
// like -U can redirect the output and --help can succeed without building it.
fn supported_options(options: &str) -> bool {
    let mut args = options.split_ascii_whitespace();
    while let Some(arg) = args.next() {
        match arg {
            "--no-cmdline" | "--no-ukify" | "-v" | "--verbose" => {}
            "--splash" | "--cmdline" | "-S" | "--skiphooks" | "-A" | "--addhooks" => {
                if args.next().is_none_or(|value| value.starts_with('-')) {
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

fn valid_uki_path(path: &str) -> bool {
    let Some((directory, file)) = path.rsplit_once('/') else {
        return false;
    };
    matches!(
        directory,
        "/boot/EFI/Linux" | "/efi/EFI/Linux" | "/boot/efi/EFI/Linux"
    ) && file.ends_with(".efi")
        && !file.starts_with('.')
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

fn check_signer(sys: &impl CmdExecutor) -> Result<()> {
    if !sys.command_exists("sbctl") {
        return Err(Error::other(
            "Secure Boot is enabled but sbctl is unavailable. No UKIs rebuilt.",
        ));
    }
    if !sys.command_exists("bootctl") {
        return Err(Error::other(
            "Secure Boot requires bootctl to identify rebuilt UKIs.",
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

fn sign_and_verify(sys: &impl CmdExecutor, image: &str) -> Result<()> {
    let kind = sys.command_output("sudo", &["bootctl", "kernel-identify", image])?;
    if kind.trim() != "uki" {
        return Err(Error::other(format!(
            "Refusing to sign {image}: expected a unified kernel image."
        )));
    }
    // An existing sbctl database entry can redirect signing to a different
    // file. Keep the destination inside the set we backed up and will verify.
    sys.run_cmd(
        "sudo",
        &["sbctl", "sign", "--save", "--output", image, image],
    )?;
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

// The ESP may be inaccessible to the desktop user. A successful find with
// empty output means a new image, while a failed lookup must stop the build.
fn existing_image(sys: &impl CmdExecutor, path: &str) -> Result<bool> {
    let (directory, name) = path
        .rsplit_once('/')
        .ok_or_else(|| Error::other("Invalid UKI path"))?;
    let kind = sys.command_output(
        "sudo",
        &[
            "/usr/bin/find",
            directory,
            "-maxdepth",
            "1",
            "-iname",
            name,
            "-printf",
            "%y",
        ],
    )?;
    match kind.as_str() {
        "f" => Ok(true),
        "" => Ok(false),
        _ => Err(Error::other(format!("Expected a regular UKI at {path}"))),
    }
}

fn backup_image(sys: &impl CmdExecutor, image: &str) -> Result<String> {
    // A root-owned 0600 copy off the ESP leaves room for mkinitcpio to build.
    let (_, name) = image
        .rsplit_once('/')
        .ok_or_else(|| Error::other("Invalid UKI path"))?;
    let prefix = format!("/var/tmp/genoa-{name}.");
    let output =
        sys.command_output("sudo", &["/usr/bin/mktemp", &format!("{prefix}XXXXXXXXXX")])?;
    let backup = output.trim();
    let suffix = backup.strip_prefix(&prefix).unwrap_or("");
    if suffix.len() != 10 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::other("Unexpected UKI backup path from mktemp"));
    }
    if let Err(error) = sys.run_cmd("sudo", &["/usr/bin/cp", "-T", "--", image, backup]) {
        discard_backup(sys, backup);
        return Err(error);
    }
    Ok(backup.to_owned())
}

fn discard_backup(sys: &impl CmdExecutor, backup: &str) {
    if let Err(error) = sys.run_cmd("sudo", &["/usr/bin/rm", "--", backup]) {
        eprintln!("   ⚠️  Could not remove UKI backup {backup}: {error}");
    }
}

pub(super) fn rebuild_signed(
    sys: &impl CmdExecutor,
    images: &BTreeSet<String>,
    build: impl FnOnce() -> Result<()>,
) -> Result<()> {
    check_signer(sys)?;
    let mut backups = Vec::new();
    let mut started = false;
    let result = (|| {
        for image in images {
            if existing_image(sys, image)? {
                backups.push((image.as_str(), backup_image(sys, image)?));
            }
        }

        started = true;
        build()?;
        for image in images {
            if !existing_image(sys, image)? {
                return Err(Error::other(format!("mkinitcpio did not produce {image}")));
            }
            sign_and_verify(sys, image)?;
        }
        Ok(())
    })();

    // A failed -P can still have replaced some presets. Restore all existing
    // UKIs, including any whose signature had already been verified.
    let mut restore_errors = Vec::new();
    for (image, backup) in backups {
        if started
            && result.is_err()
            && let Err(error) = sys.run_cmd("sudo", &["/usr/bin/cp", "-T", "--", &backup, image])
        {
            restore_errors.push(format!("Restore {image} from {backup}: {error}"));
            continue;
        }
        discard_backup(sys, &backup);
    }
    if let Err(error) = result {
        return Err(Error::other(format!(
            "Secure Boot rebuild failed. Do not reboot until the boot images are verified. {error} {}",
            restore_errors.join(" ")
        )));
    }
    Ok(())
}
