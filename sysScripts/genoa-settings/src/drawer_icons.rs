use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use gtk4::{gdk_pixbuf::Pixbuf, gio, glib};

use crate::secure_storage::{ensure_private_directory, read_private_string, write_private_string};

const BUNDLED: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/icons.rs"));
const MAX_IMPORT_BYTES: u64 = 1024 * 1024;

fn directory() -> PathBuf {
    glib::user_data_dir().join("genoa/icons")
}

pub(crate) fn install() -> Result<(), String> {
    install_in(&directory().join("bundled"))
}

fn install_in(dir: &Path) -> Result<(), String> {
    ensure_private_directory(dir)?;
    for &(name, svg) in BUNDLED {
        let path = dir.join(format!("{name}.svg"));
        if read_private_string(&path, svg.len()).as_deref() != Ok(svg) {
            write_private_string(&path, svg)?;
        }
    }
    Ok(())
}

pub(crate) fn icon_path(id: &str) -> Option<PathBuf> {
    let (group, stem) = id.split_once(':')?;
    let extension = match group {
        "bundled" => "svg",
        "personal" => "png",
        _ => return None,
    };
    if stem.is_empty()
        || stem.len() > 64
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(directory().join(group).join(format!("{stem}.{extension}")))
}

#[must_use]
pub(crate) fn existing_icon(id: &str) -> Option<PathBuf> {
    icon_path(id).filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
}

#[must_use]
pub(crate) fn available_icons() -> Vec<String> {
    let mut icons: Vec<_> = BUNDLED
        .iter()
        .map(|(name, _)| format!("bundled:{name}"))
        .collect();
    if let Ok(entries) = fs::read_dir(directory().join("personal")) {
        let mut personal = Vec::new();
        for entry in entries.flatten() {
            let filename = entry.file_name();
            if let Some(stem) = filename.to_str().and_then(|name| name.strip_suffix(".png")) {
                personal.push(format!("personal:{stem}"));
            }
        }
        personal.sort_unstable();
        icons.extend(personal);
    }
    icons.retain(|id| existing_icon(id).is_some());
    icons
}

/// Copies the selected image as a small, standalone PNG.
///
/// # Errors
///
/// Returns an error if the file cannot be read, decoded or stored.
pub fn import_icon(path: &Path) -> Result<String, String> {
    import_into(path, &directory().join("personal")).map_err(|error| error.to_string())
}

fn import_into(path: &Path, dir: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Choose a regular image file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err("Choose an icon smaller than 1 MiB.".into());
    }
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let icon = Pixbuf::from_stream_at_scale(&stream, 96, 96, true, gio::Cancellable::NONE)?;
    let png = icon.save_to_bufferv("png", &[])?;
    ensure_private_directory(dir)?;
    let id = glib::uuid_string_random();
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(&png)?;
    temporary.persist_noclobber(dir.join(format!("{id}.png")))?;
    Ok(format!("personal:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_ids_cannot_escape_their_directory() {
        for id in [
            "bundled:",
            "personal:../tool",
            "bundled:/tmp/a",
            "bundled:sub/a",
            "other:name",
        ] {
            assert!(icon_path(id).is_none());
        }
        for &(name, _) in BUNDLED {
            assert!(icon_path(&format!("bundled:{name}")).is_some());
        }
    }

    #[test]
    fn imported_icon_survives_refresh() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let bundled = temp.path().join("bundled");
        let personal = temp.path().join("personal");
        install_in(&bundled)?;
        let (name, _) = BUNDLED.first().ok_or("Empty icon catalog")?;
        let source = bundled.join(format!("{name}.svg"));
        let id = import_into(&source, &personal)?;
        let stem = id.strip_prefix("personal:").ok_or("Invalid icon ID")?;
        let copy = personal.join(format!("{stem}.png"));
        let bytes = fs::read(&copy)?;
        let image = image::load_from_memory(&bytes)?;
        assert_eq!(image.width().max(image.height()), 96);
        install_in(&bundled)?;
        assert_eq!(fs::read(copy)?, bytes);
        Ok(())
    }
}
