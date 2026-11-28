//! Small, Unix-only helpers for Genoa-owned per-user state.
//!
//! These functions deliberately create private objects with their final mode,
//! reject links, and verify ownership before reading or replacing data.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

use tempfile::Builder as TempFileBuilder;
use uzers::get_current_uid;

/// Creates `path` with mode 0700, then verifies that it is a private directory.
///
/// # Errors
///
/// Returns an error when the directory cannot be created, is a link, is not
/// owned by the active user, or is accessible by another user.
pub fn ensure_private_directory(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("could not create {}: {error}", path.display())),
    }

    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!("{} is not a real directory", path.display()));
    }
    if metadata.uid() != get_current_uid() {
        return Err(format!(
            "{} is not owned by the active user",
            path.display()
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        // New directories are created as 0700 above. This repair is only for
        // a pre-existing Genoa directory after its owner and type were proven.
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("could not secure {}: {error}", path.display()))?;
        let repaired = fs::symlink_metadata(path)
            .map_err(|error| format!("could not recheck {}: {error}", path.display()))?;
        if repaired.file_type().is_symlink()
            || !repaired.is_dir()
            || repaired.uid() != get_current_uid()
            || repaired.permissions().mode() & 0o077 != 0
        {
            return Err(format!("{} could not be secured", path.display()));
        }
    }
    Ok(())
}

/// Atomically writes a private UTF-8 value beneath an already-private directory.
///
/// # Errors
///
/// Returns an error when the parent cannot be secured or the temporary file
/// cannot be written and atomically installed.
pub fn write_private_string(path: &Path, contents: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    ensure_private_directory(parent)?;

    let mut temporary = TempFileBuilder::new()
        .prefix(".genoa-")
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(parent)
        .map_err(|error| {
            format!(
                "could not create a temporary file in {}: {error}",
                parent.display()
            )
        })?;
    temporary
        .write_all(contents.as_bytes())
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("could not save {}: {error}", path.display()))?;
    temporary.persist(path).map_err(|error| {
        format!(
            "could not replace {} with the new value: {}",
            path.display(),
            error.error
        )
    })?;
    Ok(())
}

/// Reads a small private regular file without following links.
///
/// # Errors
///
/// Returns an error when the file is unsafe, too large, unreadable, or not
/// valid UTF-8.
pub fn read_private_string(path: &Path, maximum_bytes: usize) -> Result<String, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    ensure_private_regular_file(&file, path)?;

    let mut bytes = Vec::with_capacity(maximum_bytes.min(4_096));
    (&mut file)
        .take(u64::try_from(maximum_bytes.saturating_add(1)).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if bytes.len() > maximum_bytes {
        return Err(format!("{} is too large", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
}

fn ensure_private_regular_file(file: &File, path: &Path) -> Result<(), String> {
    let metadata = file
        .metadata()
        .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.uid() != get_current_uid() {
        return Err(format!("{} is not a private regular file", path.display()));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!("{} is accessible by another user", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use tempfile::tempdir;

    use super::{ensure_private_directory, write_private_string};

    #[test]
    fn private_writer_creates_a_non_world_readable_file() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempdir()?;
        let private_directory = directory.path().join("genoa");
        ensure_private_directory(&private_directory)?;
        let file = private_directory.join("state");
        write_private_string(&file, "safe value")?;

        let file_mode = fs::metadata(&file)?.permissions().mode();
        let directory_mode = fs::metadata(&private_directory)?.permissions().mode();
        assert_eq!(file_mode & 0o077, 0);
        assert_eq!(directory_mode & 0o077, 0);
        Ok(())
    }

    #[test]
    fn existing_owned_directory_is_repaired_before_use() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let private_directory = directory.path().join("genoa");
        fs::create_dir(&private_directory)?;
        fs::set_permissions(&private_directory, fs::Permissions::from_mode(0o755))?;

        ensure_private_directory(&private_directory)?;
        assert_eq!(
            fs::metadata(&private_directory)?.permissions().mode() & 0o077,
            0
        );
        Ok(())
    }
}
