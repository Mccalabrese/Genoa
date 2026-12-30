//! Run the same caller-visible checks on a temporary tree and on the in-memory
//! filesystem. Privileged API tests cover rejection before command execution.
use crate::{helpers, live_env::LiveEnv, mock_env::MockEnv, traits::*};
use std::io::ErrorKind;
use std::path::Path;

fn private_config(sys: &(impl SystemProbe + UserConfig), base: &Path) {
    let dir = base.join("config");
    let dest = dir.join("private");
    assert!(!sys.directory_present(&dir).unwrap());
    assert_eq!(
        sys.write_private_string_to_file(&dest, "secret")
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    sys.ensure_private_dir(&dir).unwrap();
    sys.write_private_string_to_file(&dest, "first").unwrap();
    sys.write_private_string_to_file(&dest, "second").unwrap();
    assert!(!sys.private_file_needs_repair(&dest).unwrap());
    assert!(sys.is_regular_file(&dest).unwrap());
    assert_eq!(
        sys.directory_present(&dest).unwrap_err().kind(),
        ErrorKind::NotADirectory
    );
    assert_eq!(sys.read_small_file(&dest, 6).unwrap(), "second");
    assert_eq!(
        sys.read_small_file(&dest, 5).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let link = dir.join("link");
    sys.create_user_link(&dest, &link).unwrap();
    assert!(sys.is_symlink(&link));
    assert!(!sys.is_regular_file(&link).unwrap());
    assert!(
        sys.write_private_string_to_file(&link, "unexpected")
            .is_err()
    );
    assert_eq!(sys.read_file_to_string(&dest).unwrap(), "second");
    let alias = base.join("alias");
    sys.create_user_link(&dir, &alias).unwrap();
    assert!(sys.ensure_private_dir(&alias).is_err());
    assert!(
        sys.write_private_string_to_file(&alias.join("file"), "secret")
            .is_err()
    );
    sys.remove_user_file(&dest).unwrap();
    assert!(!sys.path_exists(&link));
    assert!(sys.is_symlink(&link));
    assert_eq!(sys.list_dir_file_names(&dir).unwrap(), ["link"]);
}

#[test]
fn private_config_contract() {
    let tmp = tempfile::tempdir().unwrap();
    private_config(&LiveEnv, tmp.path());
    private_config(&MockEnv::default(), tmp.path());
}

fn managed_links(sys: &(impl UserConfig + SystemProbe), base: &Path) {
    sys.create_dir_all(base).unwrap();
    let src = base.join("source");
    let dest = base.join("link");
    sys.publish_user_file(&src, "original").unwrap();
    sys.publish_user_file(&dest, "custom").unwrap();
    helpers::create_symlink(sys, &src, &dest).unwrap();
    helpers::create_symlink(sys, &src, &dest).unwrap();
    assert_eq!(sys.read_link(&dest).unwrap(), src);
    sys.edit_user_file_in_place(&dest, "edited").unwrap();
    assert_eq!(sys.read_file_to_string(&src).unwrap(), "edited");
    assert!(sys.is_symlink(&dest));
    let backups: Vec<_> = sys
        .list_dir_file_names(base)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.starts_with(".genoa-backup-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        sys.read_file_to_string(&base.join(&backups[0]).join("link"))
            .unwrap(),
        "custom"
    );
    let copy = base.join("copy");
    assert!(
        sys.copy_user_file(&src, &copy, CopyPolicy::MissingOnly)
            .unwrap()
    );
    assert!(
        !sys.copy_user_file(&src, &copy, CopyPolicy::MissingOnly)
            .unwrap()
    );
    sys.rename_path(&copy, &base.join("renamed")).unwrap();
    assert!(!sys.path_exists(&copy));
    assert_eq!(
        sys.read_file_to_string(&base.join("renamed")).unwrap(),
        "edited"
    );
}

#[test]
fn managed_link_and_backup_contract() {
    let tmp = tempfile::tempdir().unwrap();
    managed_links(&LiveEnv, tmp.path());
    managed_links(&MockEnv::default(), tmp.path());
}

fn invalid_root_requests(sys: &impl RootFiles) {
    for invalid in [
        "",
        "relative",
        "/",
        "/etc/../foo",
        "/foo/.",
        "/foo/",
        "/foo\0bar",
    ] {
        let path = Path::new(invalid);
        assert_eq!(
            sys.install_string_to_root_file(path, "", "644")
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            sys.create_root_dir_all(path).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            sys.remove_root_regular_file(path).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            sys.remove_root_symlink(path).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    for mode in ["777", "4755", "0644", ""] {
        let dest = Path::new("/missing/mode-test");
        assert_eq!(
            sys.install_string_to_root_file(dest, "", mode)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            sys.install_file_to_root(dest, dest, mode)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
}
#[test]
fn root_validation_contract() {
    let env = MockEnv::default();
    invalid_root_requests(&env);
    invalid_root_requests(&LiveEnv);
    assert!(env.operations.borrow().is_empty());
}

fn rejected_commands(sys: &impl UserCommands) {
    for program in [
        "sudo",
        "/usr/bin/sudo",
        "pkexec",
        "env",
        "sh",
        "/tmp/local-tool",
        "./git",
        "pacman",
        "bootctl",
        "sbctl",
    ] {
        let args = &["--version"];
        assert_eq!(
            sys.run_cmd(program, args).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert!(sys.run_cmd_ignore_err(program, args).is_err());
        assert!(sys.run_cmd_silently_ignore_err(program, args).is_err());
        assert!(sys.run_cmd_in_dir(Path::new("/"), program, args).is_err());
        assert!(sys.command_output(program, args).is_err());
        assert!(
            sys.command_output_in_dir(Path::new("/"), program, args)
                .is_err()
        );
    }
}
#[test]
fn no_user_command_entry_point_accepts_privileged_programs() {
    let env = MockEnv::default();
    rejected_commands(&env);
    rejected_commands(&LiveEnv);
    assert!(env.operations.borrow().is_empty());
    assert!(validate_user_command("systemctl", &["enable", "example"]).is_err());
    assert!(validate_user_command("mkinitcpio", &["-P"]).is_err());
    assert!(validate_user_command("rustup", &["run", "stable", "sudo"]).is_err());
    assert!(validate_user_command("systemctl", &["--user", "daemon-reload"]).is_ok());
    assert!(validate_user_command("mkinitcpio", &["-H", "systemd"]).is_ok());
}

fn invalid_transactions(sys: &(impl PackageManager + SystemServices)) {
    assert!(sys.packages(PackageAction::Install, &[]).is_err());
    assert!(sys.packages(PackageAction::Remove, &["--help"]).is_err());
    assert!(sys.install_local_package(Path::new("relative")).is_err());
    assert!(sys.service(ServiceAction::Reload, &["unexpected"]).is_err());
    assert!(sys.service(ServiceAction::Enable, &["--help"]).is_err());
    assert!(sys.service(ServiceAction::Disable, &[]).is_err());
}
#[test]
fn invalid_transaction_contract() {
    let env = MockEnv::default();
    invalid_transactions(&env);
    invalid_transactions(&LiveEnv);
    assert!(env.operations.borrow().is_empty());
}

#[test]
fn repository_and_package_resolution_uses_injected_state() {
    let mut env = MockEnv::default();
    let home = Path::new("/home/test");
    let repo = home.join("dev");
    env.cwd = Some(repo.join("sysScripts/install-wizard/src"));
    env.fs.borrow_mut().insert(
        "/home/test/dev/sysScripts/install-wizard/Cargo.toml".into(),
        "".into(),
    );
    assert_eq!(helpers::resolve_repo_root(&env, home).unwrap(), repo);
    env.fs
        .borrow_mut()
        .insert("/home/test/dev/pkglist.txt".into(), "one\ntwo".into());
    env.fs.borrow_mut().insert(
        "/home/test/.config/genoa/pkglist.local".into(),
        "two\nthree".into(),
    );
    assert_eq!(
        helpers::load_effective_packages(&env, &repo, home).unwrap(),
        ["one", "two", "three"]
    );
    env.env_vars.insert("REPO_ROOT".into(), "/etc".into());
    assert_eq!(
        helpers::resolve_repo_root(&env, home).unwrap(),
        Path::new("/etc")
    );
}

#[test]
fn user_tool_handoffs_require_their_files() {
    let env = MockEnv::default();
    let home = Path::new("/home/test");
    let repo = home.join("dev");
    let options = crate::parse_run_options(&["--refresh-configs".into()]);
    crate::offer_signed_release_migration(&env, home, &repo, &options);
    assert!(crate::render_managed_compositor_config(&env, home).is_err());
    crate::user::finalize_setup(&env, home);
    assert!(env.operations.borrow().is_empty());
    for path in [
        "dev/sysScripts/updater/assets/genoa-pubkey.asc",
        ".cargo/bin/updater",
        ".cargo/bin/genoa-settings",
        ".tmux/plugins/tpm/bin/install_plugins",
    ] {
        env.fs
            .borrow_mut()
            .insert(home.join(path).to_str().unwrap().into(), "".into());
    }
    crate::offer_signed_release_migration(&env, home, &repo, &options);
    crate::render_managed_compositor_config(&env, home).unwrap();
    crate::user::finalize_setup(&env, home);
    assert_eq!(
        env.user_commands()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "/home/test/.cargo/bin/updater",
            "/home/test/.cargo/bin/genoa-settings",
            "/home/test/.tmux/plugins/tpm/bin/install_plugins"
        ]
    );
}

#[test]
fn mock_rejects_foreign_private_dirs_and_untrusted_root_parents() {
    let env = MockEnv::default();
    let dir = Path::new("/etc/kernel");
    assert!(env.ensure_private_dir(dir).is_err());
    assert!(
        env.write_private_string_to_file(&dir.join("private"), "secret")
            .is_err()
    );
    env.fs
        .borrow_mut()
        .link("/etc/redirect".into(), "/etc/kernel".into());
    for parent in ["/tmp", "/var/tmp", "/etc/redirect"] {
        let dest = Path::new(parent).join("target");
        assert!(env.create_root_dir_all(&dest).is_err());
        assert!(
            env.install_string_to_root_file(&dest, "new", "644")
                .is_err()
        );
        assert!(!env.path_exists(&dest));
    }
    assert!(env.operations.borrow().is_empty());
}

#[test]
fn failed_publication_preserves_contents_and_allows_a_retry() {
    use crate::mock_env::Operation;
    let env = MockEnv::default();
    let path = Path::new("/etc/kernel/cmdline");
    env.fs
        .borrow_mut()
        .insert("/etc/kernel/cmdline".into(), "old".into());
    let op = Operation::publish(path, 0o644);
    env.fail_next(op.clone());
    assert!(env.install_string_to_root_file(path, "new", "644").is_err());
    assert_eq!(env.read_file_to_string(path).unwrap(), "old");
    assert!(env.install_string_to_root_file(path, "new", "644").unwrap());
    assert_eq!(env.read_file_to_string(path).unwrap(), "new");
    assert!(!env.install_string_to_root_file(path, "new", "644").unwrap());
    assert_eq!(*env.operations.borrow(), [op.clone(), op]);
}

fn user_writes(sys: &(impl SystemProbe + UserConfig), base: &Path) {
    sys.ensure_private_dir(base).unwrap();
    let path = base.join("config");
    let link = base.join("alias");
    assert_eq!(
        sys.edit_user_file_in_place(&path, "edit")
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    sys.create_user_link(&path, &link).unwrap();
    assert!(sys.edit_user_file_in_place(&link, "edit").is_err());
    assert!(sys.publish_user_file(&link, "publish").is_err());
    assert_eq!(
        sys.create_user_file(&link, "seed").unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(!sys.path_exists(&path));
    sys.create_user_file(&path, "seed").unwrap();
    assert_eq!(
        sys.create_user_file(&path, "replace").unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(sys.publish_user_file(&link, "replace").is_err());
    assert_eq!(sys.read_file_to_string(&path).unwrap(), "seed");
    sys.edit_user_file_in_place(&link, "edit").unwrap();
    assert_eq!(sys.read_file_to_string(&path).unwrap(), "edit");
    sys.publish_user_file(&path, "new").unwrap();
    assert_eq!(sys.read_file_to_string(&link).unwrap(), "new");
    assert!(sys.edit_user_file_in_place(base, "data").is_err());
    assert!(sys.publish_user_file(base, "data").is_err());
}

#[test]
fn user_file_publication_and_edit_contract() {
    let tmp = tempfile::tempdir().unwrap();
    user_writes(&LiveEnv, tmp.path());
    user_writes(&MockEnv::default(), tmp.path());
}

fn permissions_contract(
    sys: &(impl UserConfig + SystemProbe),
    base: &Path,
    chmod: impl Fn(&Path, u32),
) {
    let dest = base.join("file");
    sys.ensure_private_dir(base).unwrap();
    sys.publish_user_file(&dest, "old").unwrap();
    for bits in [0o444, 0o400] {
        chmod(&dest, bits);
        for result in [
            sys.publish_user_file(&dest, "replacement"),
            sys.write_private_string_to_file(&dest, "secret"),
        ] {
            assert!(
                matches!(result,Err(PublishError::BeforeCommit(e)) if e.kind()==ErrorKind::PermissionDenied)
            );
        }
        assert_eq!(sys.read_file_to_string(&dest).unwrap(), "old");
    }
    chmod(&dest, 0o600);
    for bits in [0o500, 0o300] {
        chmod(base, bits);
        let result = sys.publish_user_file(&dest, "replacement");
        assert!(
            matches!(result,Err(PublishError::BeforeCommit(e)) if e.kind()==ErrorKind::PermissionDenied)
        );
        assert_eq!(sys.read_file_to_string(&dest).unwrap(), "old");
        sys.edit_user_file_in_place(&dest, "new").unwrap();
        assert_eq!(sys.read_file_to_string(&dest).unwrap(), "new");
        sys.edit_user_file_in_place(&dest, "old").unwrap();
    }
    chmod(base, 0o700);
}

#[test]
fn file_and_directory_permissions_are_distinct() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let env = MockEnv::default();
    permissions_contract(&env, tmp.path(), |path, mode| {
        env.fs.borrow_mut().nodes.get_mut(path).unwrap().mode = mode
    });
    // Root can open directories regardless of the mode bits.
    if !rustix::process::geteuid().is_root() {
        permissions_contract(&LiveEnv, tmp.path(), |path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        });
    }
}

#[test]
fn mock_rejects_multi_link_and_foreign_files_without_falling_back() {
    let env = MockEnv::default();
    let path = Path::new("/home/test/config");
    env.fs
        .borrow_mut()
        .insert(path.to_str().unwrap().into(), "old".into());
    for (uid, gid, nlink) in [(1000, 1000, 2), (1000, 1001, 1), (1001, 1000, 1)] {
        {
            let mut fs = env.fs.borrow_mut();
            let node = fs.nodes.get_mut(path).unwrap();
            node.uid = uid;
            node.gid = gid;
            node.nlink = nlink;
        }
        assert!(matches!(
            env.publish_user_file(path, "new"),
            Err(PublishError::BeforeCommit(_))
        ));
        assert_eq!(env.fs.borrow()[path.to_str().unwrap()], "old");
    }
    assert!(env.operations.borrow().is_empty());
}

#[test]
fn service_reload_follows_visible_changes_even_on_failure() {
    use crate::mock_env::Operation;
    let dir = Path::new("/home/test/.config/systemd/user");
    let first = dir.join("first.service");
    let second = dir.join("second.service");
    for (failure, visible) in [
        (Operation::PublishUserFile(first.clone()), false),
        (Operation::SyncUserDirectory(dir.into()), true),
        (Operation::PublishUserFile(second.clone()), true),
    ] {
        let env = MockEnv::default();
        env.create_dir_all(dir).unwrap();
        env.fail_next(failure.clone());
        let err =
            crate::publish_user_units(&env, [(first.clone(), "first"), (second.clone(), "second")])
                .unwrap_err();
        let publish_err = err
            .get_ref()
            .unwrap()
            .downcast_ref::<PublishError>()
            .unwrap();
        assert_eq!(
            matches!(publish_err, PublishError::CommittedButNotDurable(_)),
            matches!(failure, Operation::SyncUserDirectory(_))
        );
        assert_eq!(env.path_exists(&first), visible);
        assert!(!env.path_exists(&second));
        assert_eq!(env.user_commands().len(), usize::from(visible));
        if visible {
            assert_eq!(env.user_commands()[0].1, ["--user", "daemon-reload"]);
        }
    }
}

fn linked_directory(sys: &(impl UserConfig + SystemProbe), base: &Path) {
    let repo = base.join("checkout");
    let alias = base.join("waybar");
    sys.create_dir_all(&repo).unwrap();
    sys.create_user_link(&repo, &alias).unwrap();
    let file = alias.join("config");
    sys.create_user_file(&file, "first").unwrap();
    assert!(sys.is_regular_file(&file).unwrap());
    assert_eq!(
        sys.read_file_to_string(&repo.join("config")).unwrap(),
        "first"
    );
    sys.edit_user_file_in_place(&file, "edited").unwrap();
    assert_eq!(
        sys.read_file_to_string(&repo.join("config")).unwrap(),
        "edited"
    );
    assert!(sys.create_user_file(&file, "seed again").is_err());
    assert!(
        sys.publish_user_file(&file.join("."), "unexpected")
            .is_err()
    );
    assert!(sys.publish_user_file(&file.join(""), "unexpected").is_err());
    assert_eq!(sys.read_file_to_string(&file).unwrap(), "edited");
    assert!(sys.is_symlink(&alias));
}

#[test]
fn published_templates_and_edits_follow_the_checkout_directory_link() {
    let dir = tempfile::tempdir().unwrap();
    linked_directory(&LiveEnv, dir.path());
    linked_directory(&MockEnv::default(), dir.path());
}

#[test]
fn root_directory_creation_never_adopts_or_widens_an_existing_leaf() {
    let env = MockEnv::default();
    let path = Path::new("/etc/genoa");
    env.fs.borrow_mut().dir(path.to_str().unwrap().into());
    for (uid, mode, trusted) in [
        (1000, 0o755, false),
        (0, 0o775, false),
        (0, 0o777, false),
        (0, 0o700, true),
        (0, 0o750, true),
    ] {
        let mut fs = env.fs.borrow_mut();
        let dir = fs.nodes.get_mut(path).unwrap();
        dir.uid = uid;
        dir.gid = 42;
        dir.mode = mode;
        let before = fs.clone();
        drop(fs);
        assert_eq!(env.create_root_dir_all(path).is_ok(), trusted);
        assert_eq!(*env.fs.borrow(), before);
    }
    assert!(env.operations.borrow().is_empty());
}

#[test]
fn root_removal_checks_ancestors_before_reporting_absence() {
    let env = MockEnv::default();
    env.fs
        .borrow_mut()
        .link("/etc/genoa".into(), "/etc/kernel".into());
    let path = Path::new("/etc/genoa/migrations/nvidia-initramfs.pending");
    assert_eq!(
        env.remove_root_regular_file(path).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    env.fs.borrow_mut().remove("/etc/genoa");
    env.fs
        .borrow_mut()
        .nodes
        .get_mut(Path::new("/etc"))
        .unwrap()
        .mode = 0o777;
    assert_eq!(
        env.remove_root_regular_file(path).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        env.remove_root_symlink(Path::new("/etc/tlp.conf"))
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    env.fs
        .borrow_mut()
        .nodes
        .get_mut(Path::new("/etc"))
        .unwrap()
        .mode = 0o755;
    assert!(
        !env.remove_root_regular_file(Path::new("/etc/genoa/migrations/nvidia-initramfs.pending"))
            .unwrap()
    );
    assert!(env.operations.borrow().is_empty());
}

#[test]
fn every_boot_path_operand_is_checked_before_execution() {
    use BootQuery::*;
    fn invalid(env: &impl BootManager) {
        for bad in [
            "relative",
            "-f",
            "!",
            "/",
            "/etc/../boot",
            "/boot//foo",
            "/boot/./foo",
            "/boot/",
        ] {
            for q in [
                Mount(bad.into()),
                SameFile(bad.into(), "/boot/a".into()),
                SameFile("/boot/a".into(), bad.into()),
                Canonical {
                    dir: bad.into(),
                    may_create: true,
                },
                Canonical {
                    dir: bad.into(),
                    may_create: false,
                },
                Identify(bad.into()),
                Verify(bad.into()),
                ImageKind(bad.into()),
            ] {
                assert_eq!(
                    env.boot_query(q).unwrap_err().kind(),
                    ErrorKind::InvalidInput
                );
            }
        }
        assert_eq!(
            env.boot_query(ImageKind("/boot/*.img".into()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    invalid(&MockEnv::default());
    invalid(&LiveEnv);
}

#[test]
fn mock_copy_preserves_binary_data_and_reports_post_commit_failure() {
    use crate::mock_env::Operation;
    let env = MockEnv::default();
    let src = Path::new("/home/user/app");
    let dir = Path::new("/home/user/bin");
    let dest = dir.join("app");
    env.fs
        .borrow_mut()
        .binary(src.to_str().unwrap().into(), vec![0, 255, 1]);
    env.fs.borrow_mut().nodes.get_mut(src).unwrap().mode = 0o7755;
    env.create_dir_all(dir).unwrap();
    env.fail_next(Operation::SyncUserDirectory(dir.into()));
    let error = env
        .copy_user_file(src, &dest, CopyPolicy::NewerExecutable)
        .unwrap_err();
    assert!(matches!(
        error.get_ref().unwrap().downcast_ref::<PublishError>(),
        Some(PublishError::CommittedButNotDurable(_))
    ));
    assert_eq!(env.read_file_bytes(&dest).unwrap(), [0, 255, 1]);
    assert_eq!(env.fs.borrow().nodes[&dest].mode, 0o755);
    assert!(
        !env.copy_user_file(src, &dest, CopyPolicy::NewerExecutable)
            .unwrap()
    );
}
