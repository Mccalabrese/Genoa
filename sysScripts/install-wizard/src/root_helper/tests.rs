use super::*;
use std::fs;
fn fixture() -> (tempfile::TempDir, Root) {
    let tmp = tempfile::tempdir().unwrap();
    let root = Root {
        dir: File::open(tmp.path()).unwrap(),
        uid: rustix::process::geteuid(),
        gid: rustix::process::getegid(),
    };
    (tmp, root)
}

#[test]
fn private_backup_is_idempotent_below_restricted_parents() {
    let (tmp, root) = fixture();
    let folder = Path::new("/etc/genoa/migrations");
    let ensure = Request::new(Action::Ensure, folder, 0).unwrap();
    assert!(
        root.execute(&ensure, std::io::empty(), File::sync_all)
            .unwrap()
    );
    for (path, mode) in [("etc", 0o750), ("etc/genoa/migrations", 0o700)] {
        let path = tmp.path().join(path);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o755);
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        assert!(
            !root
                .execute(&ensure, std::io::empty(), File::sync_all)
                .unwrap()
        );
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, mode);
    }
    let path = folder.join("kernel-cmdline.pre-systemd-initramfs-v1");
    let request = Request::new(Action::Publish(0o600), &path, 3).unwrap();
    for (bytes, changed) in [("old", true), ("old", false), ("new", true)] {
        assert_eq!(
            root.execute(&request, bytes.as_bytes(), File::sync_all)
                .unwrap(),
            changed
        );
    }
    let file = tmp.path().join(path.strip_prefix("/").unwrap());
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(fs::read(file).unwrap(), b"new");
}
use std::os::unix::fs::symlink;

#[test]
fn reject_untrusted_ancestors_even_when_leaf_is_absent() {
    let (tmp, root) = fixture();
    let path = Path::new("/etc/genoa/migrations/nvidia-initramfs.pending");
    let remove = Request::new(Action::Remove, path, 0).unwrap();
    let ensure = Request::new(Action::Ensure, Path::new("/etc/genoa"), 0).unwrap();
    let empty = std::io::empty;
    assert!(!root.execute(&remove, empty(), File::sync_all).unwrap());
    let dir = tmp.path().join("etc/genoa");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, Permissions::from_mode(0o775)).unwrap();
    for req in [&ensure, &remove] {
        assert!(root.execute(req, empty(), File::sync_all).is_err());
    }
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, 0o775);
    fs::remove_dir(&dir).unwrap();
    symlink(tmp.path(), &dir).unwrap();
    for req in [&ensure, &remove] {
        assert!(root.execute(req, empty(), File::sync_all).is_err());
    }
    assert!(dir.is_symlink());
}

#[test]
fn only_tlp_can_replace_a_legacy_link_and_retries_until_activation() {
    let (tmp, root) = fixture();
    let service = "etc/systemd/system/cloudflared-dns.service";
    let path = tmp.path().join(service);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let remove = Request::new(
        Action::Remove,
        Path::new("/etc/systemd/system/cloudflared-dns.service"),
        0,
    )
    .unwrap();
    let config = Path::new("/etc/tlp.conf");
    let stage = Request::new(Action::Tlp, config, 3).unwrap();
    let publish = Request::new(Action::Publish(0o644), config, 3).unwrap();
    let tlp = tmp.path().join("etc/tlp.conf");
    fs::write(&tlp, "untouched").unwrap();
    symlink(&tlp, &path).unwrap();
    let run = |req| root.execute(req, std::io::empty(), File::sync_all);
    assert!(run(&remove).is_err());
    assert_eq!(fs::read(&tlp).unwrap(), b"untouched");
    fs::remove_file(&path).unwrap();
    fs::rename(&tlp, &path).unwrap();
    symlink(&path, &tlp).unwrap();
    let write = |req| root.execute(req, &b"new"[..], File::sync_all);
    assert!(write(&publish).is_err());
    assert!(run(&stage).is_err());
    assert!(tlp.is_symlink());
    assert!(write(&stage).unwrap());
    assert_eq!(fs::read(&tlp).unwrap(), b"new");
    assert!(write(&stage).unwrap());
    let clear = Request::new(Action::Remove, Path::new(crate::traits::TLP_PENDING), 0).unwrap();
    assert!(run(&clear).unwrap());
    assert!(!write(&stage).unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"untouched");
    assert!(run(&remove).unwrap());
    assert!(!run(&remove).unwrap());
}

#[test]
fn source_fd_and_destination_parent_stay_pinned() {
    let (tmp, root) = fixture();
    let source = tmp.path().join("source");
    fs::write(&source, [0, 255, 1]).unwrap();
    let input = File::open(&source).unwrap();
    fs::remove_file(&source).unwrap();
    fs::write(&source, "bad").unwrap();
    let parent = tmp.path().join("usr/local/bin");
    fs::create_dir_all(&parent).unwrap();
    let moved = tmp.path().join("original");
    let req = Request::new(
        Action::Publish(0o755),
        Path::new("/usr/local/bin/genoa-lock"),
        3,
    )
    .unwrap();
    struct MoveOnRead<F>(File, Option<F>);
    impl<F: FnOnce()> Read for MoveOnRead<F> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            if let Some(rename) = self.1.take() {
                rename();
            }
            self.0.read(buf)
        }
    }
    let reader = MoveOnRead(
        input,
        Some(|| {
            fs::rename(&parent, &moved).unwrap();
            fs::create_dir(&parent).unwrap();
        }),
    );
    assert!(root.execute(&req, reader, File::sync_all).unwrap());
    assert!(!parent.join("genoa-lock").exists());
    let file = moved.join("genoa-lock");
    assert_eq!(fs::read(&file).unwrap(), [0, 255, 1]);
    assert_eq!(fs::metadata(file).unwrap().mode() & 0o7777, 0o755);
}

#[test]
fn failure_before_rename_cleans_the_stage_and_failed_parent_sync_reports_commit() {
    let (tmp, root) = fixture();
    let req = Request::new(Action::Publish(0o644), Path::new("/etc/tlp.conf"), 3).unwrap();
    let dir = tmp.path().join("etc");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("tlp.conf");
    fs::write(&file, "old").unwrap();
    for bad in ["xy", "overlong"] {
        assert!(matches!(
            root.execute(&req, bad.as_bytes(), File::sync_all),
            Err(Failure::Rejected(_))
        ));
    }
    // Inject a stale observation so the final check fails after staging.
    assert!(
        root.publish(
            &File::open(&dir).unwrap(),
            OsStr::new("tlp.conf"),
            0o644,
            b"new",
            None
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fs::read(&file).unwrap(), b"old");
    assert!(matches!(
        root.execute(&req, &b"new"[..], |_| Err(Error::other("sync"))),
        Err(Failure::Committed(_))
    ));
    assert_eq!(fs::read(&file).unwrap(), b"new");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn publish_rejects_links_directories_and_special_files_and_repairs_mode() {
    let (tmp, root) = fixture();
    let req = Request::new(Action::Publish(0o644), Path::new("/etc/tlp.conf"), 3).unwrap();
    let file = tmp.path().join("etc/tlp.conf");
    let run = || root.execute(&req, &b"new"[..], File::sync_all);
    fs::create_dir_all(&file).unwrap();
    assert!(run().is_err());
    fs::remove_dir(&file).unwrap();
    symlink("missing", &file).unwrap();
    assert!(run().is_err());
    fs::remove_file(&file).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &file, Mode::RUSR).unwrap();
    assert!(run().is_err());
    fs::remove_file(&file).unwrap();
    fs::write(&file, "new").unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
    let other = tmp.path().join("other");
    fs::hard_link(&file, &other).unwrap();
    assert!(run().is_err());
    fs::remove_file(other).unwrap();
    assert!(run().unwrap());
    assert_eq!(fs::metadata(file).unwrap().mode() & 0o7777, 0o644);
    assert!(!run().unwrap());
}

#[test]
fn unchanged_bytes_cannot_hide_a_replaced_inode() {
    struct Swap<'a>(&'a Path, &'a [u8]);
    impl Read for Swap<'_> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            if !self.1.is_empty() {
                let replacement = self.0.with_extension("new");
                fs::copy(self.0, &replacement)?;
                fs::rename(replacement, self.0)?;
            }
            self.1.read(buf)
        }
    }
    let (tmp, root) = fixture();
    let req = Request::new(Action::Publish(0o644), Path::new("/etc/tlp.conf"), 3).unwrap();
    fs::create_dir(tmp.path().join("etc")).unwrap();
    let file = tmp.path().join("etc/tlp.conf");
    root.execute(&req, &b"old"[..], File::sync_all).unwrap();
    assert!(matches!(
        root.execute(&req, Swap(&file, b"old"), File::sync_all),
        Err(Failure::Rejected(_))
    ));
    assert_eq!(fs::read(file).unwrap(), b"old");
}

const IMAGE: &str = "/boot/EFI/Linux/main.efi";
const SAVED: &str = "/var/lib/genoa-boot-backups/genoa-main.efi.0123456789abcdef0123456789abcdef";

fn boot_fixture() -> (
    tempfile::TempDir,
    Root,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let (tmp, root) = fixture();
    let image = tmp.path().join(&IMAGE[1..]);
    let saved = tmp.path().join(&SAVED[1..]);
    fs::create_dir_all(image.parent().unwrap()).unwrap();
    fs::create_dir_all(saved.parent().unwrap().parent().unwrap()).unwrap();
    fs::write(&image, b"original").unwrap();
    (tmp, root, image, saved)
}

#[test]
fn boot_recovery_replaces_atomically_and_keeps_snapshot_on_sync_failure() {
    let (_tmp, root, image, saved) = boot_fixture();
    let roots = ["/boot".into()];
    let run = |op, src, dst| root.boot(op, src, dst, &roots, File::sync_all);
    assert!(run("boot-backup", IMAGE, SAVED).unwrap());
    assert_eq!(fs::metadata(&saved).unwrap().mode() & 0o7777, 0o600);
    fs::write(&image, b"failed build").unwrap();
    let old = File::open(&image).unwrap();
    assert!(run("boot-backup", IMAGE, SAVED).is_err());
    assert!(matches!(
        root.boot("boot-restore", IMAGE, SAVED, &roots, |_| Err(Error::other(
            "sync"
        ))),
        Err(Failure::Committed(_))
    ));
    assert_eq!(fs::read(&image).unwrap(), b"original");
    assert_eq!(fs::read(&saved).unwrap(), b"original");
    assert_ne!(
        old.metadata().unwrap().ino(),
        fs::metadata(&image).unwrap().ino()
    );
    fs::remove_file(&image).unwrap();
    assert!(run("boot-restore", IMAGE, SAVED).unwrap());
    assert_eq!(fs::read(&image).unwrap(), b"original");
    assert!(run("boot-discard", "", SAVED).unwrap());
    assert!(run("boot-remove", IMAGE, "").unwrap());
    assert!(!saved.exists() && !image.exists());
}

#[test]
fn boot_worker_rejects_links_untrusted_parents_and_wrong_partitions() {
    let (tmp, root, image, saved) = boot_fixture();
    let target = tmp.path().join("other");
    fs::write(&target, "unrelated").unwrap();
    let run = |op, src, dst| root.boot(op, src, dst, &["/boot".into()], File::sync_all);
    assert!(
        root.boot(
            "boot-backup",
            IMAGE,
            SAVED,
            &["/efi".into()],
            File::sync_all
        )
        .is_err()
    );
    assert!(
        run(
            "boot-backup",
            IMAGE,
            "/var/lib/genoa-boot-backups/genoa-other.efi.0123456789abcdef0123456789abcdef"
        )
        .is_err()
    );
    assert!(run("boot-backup", "/boot/../etc/foo.img", SAVED).is_err());
    fs::create_dir(saved.parent().unwrap()).unwrap();
    fs::set_permissions(saved.parent().unwrap(), Permissions::from_mode(0o777)).unwrap();
    assert!(run("boot-backup", IMAGE, SAVED).is_err());
    fs::set_permissions(saved.parent().unwrap(), Permissions::from_mode(0o700)).unwrap();
    symlink(&target, &saved).unwrap();
    for op in ["boot-backup", "boot-restore"] {
        assert!(run(op, IMAGE, SAVED).is_err());
    }
    assert!(run("boot-discard", "", SAVED).is_err());
    fs::remove_file(&saved).unwrap();
    run("boot-backup", IMAGE, SAVED).unwrap();
    fs::remove_file(&image).unwrap();
    symlink(&target, &image).unwrap();
    assert!(run("boot-restore", IMAGE, SAVED).is_err());
    assert!(run("boot-remove", IMAGE, "").is_err());
    assert!(image.is_symlink());
    assert_eq!(fs::read(&target).unwrap(), b"unrelated");
    fs::remove_file(&image).unwrap();
    let moved = tmp.path().join("moved");
    fs::rename(image.parent().unwrap(), &moved).unwrap();
    symlink(moved, image.parent().unwrap()).unwrap();
    assert!(run("boot-restore", IMAGE, SAVED).is_err());
    assert_eq!(fs::read(saved).unwrap(), b"original");
}

#[test]
fn out_of_space_never_truncates_image_or_consumes_backup() {
    let (_tmp, root, image, saved) = boot_fixture();
    root.boot(
        "boot-backup",
        IMAGE,
        SAVED,
        &["/boot".into()],
        File::sync_all,
    )
    .unwrap();
    fs::write(&image, b"current").unwrap();
    let dir = File::open(image.parent().unwrap()).unwrap();
    let error = staged_replace(
        &dir,
        image.file_name().unwrap(),
        Some(&fs::metadata(&image).unwrap()),
        8,
        |stage| {
            stage.write_all(b"par")?;
            Err(ErrorKind::StorageFull.into())
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);
    assert_eq!(fs::read(&image).unwrap(), b"current");
    assert_eq!(fs::read(saved).unwrap(), b"original");
    assert_eq!(fs::read_dir(image.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn failed_snapshot_sync_cleans_only_the_new_backup_before_build() {
    let (_tmp, root, image, saved) = boot_fixture();
    let roots = ["/boot".into()];
    assert!(matches!(
        root.boot("boot-backup", IMAGE, SAVED, &roots, |_| Err(Error::other(
            "sync"
        ))),
        Err(Failure::Rejected(_))
    ));
    assert_eq!(
        fs::metadata(saved.parent().unwrap()).unwrap().mode() & 0o7777,
        0o700
    );
    assert!(!saved.exists());
    assert_eq!(fs::read(&image).unwrap(), b"original");
    let run = || root.boot("boot-backup", IMAGE, SAVED, &roots, File::sync_all);
    run().unwrap();
    assert!(run().is_err());
    assert_eq!(fs::read(saved).unwrap(), b"original");
}

#[test]
fn migration_reads_are_bounded_regular_files_under_trusted_paths() {
    use crate::traits::MigrationFile::*;
    let (tmp, root) = fixture();
    assert_eq!(root.read_migration(LuksPending).unwrap(), None);
    let dir = tmp.path().join("etc/genoa/migrations");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
    let backup = tmp.path().join(&InitramfsBackup.path()[1..]);
    fs::write(&backup, "old hooks").unwrap();
    fs::set_permissions(&backup, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        root.read_migration(InitramfsBackup).unwrap().as_deref(),
        Some("old hooks")
    );
    let marker = tmp.path().join(&NvidiaPending.path()[1..]);
    fs::write(&marker, [0xff]).unwrap();
    assert_eq!(
        root.read_migration(NvidiaPending).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    fs::write(&marker, "").unwrap();
    assert_eq!(
        root.read_migration(NvidiaPending).unwrap().as_deref(),
        Some("")
    );
    fs::remove_file(&marker).unwrap();
    symlink(&backup, &marker).unwrap();
    assert!(root.read_migration(NvidiaPending).is_err());
    fs::set_permissions(&dir, Permissions::from_mode(0o777)).unwrap();
    assert!(root.read_migration(LuksPending).is_err());
    assert!(crate::traits::MigrationFile::parse("/etc/genoa/migrations/other").is_err());
}
