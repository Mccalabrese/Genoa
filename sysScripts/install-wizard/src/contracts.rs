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
    sys.write_string_to_file(src.to_str().unwrap(), "original")
        .unwrap();
    sys.write_string_to_file(dest.to_str().unwrap(), "custom")
        .unwrap();
    helpers::create_symlink(sys, &src, &dest).unwrap();
    helpers::create_symlink(sys, &src, &dest).unwrap();
    assert_eq!(sys.read_link(&dest).unwrap(), src);
    sys.write_string_to_file(dest.to_str().unwrap(), "edited")
        .unwrap();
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
