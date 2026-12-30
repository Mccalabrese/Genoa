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
fn link_retirement_cannot_remove_a_file_and_regular_removal_cannot_follow_links() {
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
    let unlink = Request::new(Action::Unlink, Path::new("/etc/tlp.conf"), 0).unwrap();
    let tlp = tmp.path().join("etc/tlp.conf");
    fs::write(&tlp, "untouched").unwrap();
    symlink(&tlp, &path).unwrap();
    let run = |req| root.execute(req, std::io::empty(), File::sync_all);
    assert!(run(&remove).is_err());
    assert!(run(&unlink).is_err());
    assert_eq!(fs::read(&tlp).unwrap(), b"untouched");
    fs::remove_file(&path).unwrap();
    fs::rename(&tlp, &path).unwrap();
    symlink(&path, &tlp).unwrap();
    assert!(run(&unlink).unwrap());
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
