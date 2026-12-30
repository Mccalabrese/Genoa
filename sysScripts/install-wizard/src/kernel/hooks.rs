//! Retire only unmodified Genoa hooks when both packaged hooks are available.
use crate::{helpers::regular_file_matches, traits::*};
use std::io::Result;
use std::path::Path;

const SBCTL_HOOK_PATH: &str = "/etc/pacman.d/hooks/99-genoa-sign-uki.hook";
const POST: &str = "/usr/lib/initcpio/post/sbctl";
const LOCAL_POST: &str = "/etc/initcpio/post/sbctl";
const PACMAN: &str = "/usr/share/libalpm/hooks/zz-sbctl.hook";
const LOCAL_PACMAN: &str = "/etc/pacman.d/hooks/zz-sbctl.hook";

fn override_exists(sys: &impl SystemProbe, path: &Path) -> bool {
    sys.path_exists(path) || sys.is_symlink(path)
}

pub(super) fn post_hook_available(sys: &impl SystemProbe) -> bool {
    sys.is_regular_file(Path::new(POST)).unwrap_or(false)
        && sys.command_exists(POST)
        && !override_exists(sys, Path::new(LOCAL_POST))
}

fn pacman_hook_available(sys: &(impl SystemProbe + UserCommands)) -> bool {
    if !sys.is_regular_file(Path::new(PACMAN)).unwrap_or(false)
        || override_exists(sys, Path::new(LOCAL_PACMAN))
    {
        return false;
    }
    // HookDir may add higher-priority directories beyond the stock /etc one.
    let Ok(dirs) = sys.command_output("pacman-conf", &["HookDir"]) else {
        return false;
    };
    !dirs.trim().is_empty()
        && dirs.lines().all(|dir| {
            let dir = Path::new(dir);
            let hook = dir.join("zz-sbctl.hook");
            dir.is_absolute() && (hook == Path::new(PACMAN) || !override_exists(sys, &hook))
        })
}

fn stock_hooks() -> [String; 2] {
    const TRIGGER: &str = "[Trigger]
Operation = Install
Operation = Upgrade
Type = Package
";
    const PACKAGES: &str = "Target = mkinitcpio
Target = nvidia-open
Target = nvidia-open-lts
Target = nvidia-580xx-dkms

";
    const KERNELS: &str = "[Trigger]
Operation = Install
Operation = Upgrade
Type = Path
Target = usr/lib/modules/*/vmlinuz

";
    const ACTION: &str = "[Action]
Description = Re-signing Genoa Unified Kernel Images for Secure Boot...
When = PostTransaction
Exec = /usr/bin/sbctl sign-all
";
    [
        format!("{TRIGGER}Target = linux\nTarget = linux-lts\n{PACKAGES}{ACTION}"),
        format!("{TRIGGER}{PACKAGES}{KERNELS}{ACTION}"),
    ]
}

pub fn retire_signing_hook(sys: &(impl SystemProbe + UserCommands + RootFiles)) -> Result<()> {
    let path = Path::new(SBCTL_HOOK_PATH);
    let [legacy, current] = stock_hooks();
    if !regular_file_matches(sys, path, &legacy)? && !regular_file_matches(sys, path, &current)? {
        return Ok(());
    }
    if !post_hook_available(sys) || !pacman_hook_available(sys) {
        eprintln!(
            "   ⚠️  Packaged sbctl hooks are missing or overridden. Keeping {SBCTL_HOOK_PATH}."
        );
        return Ok(());
    }
    sys.remove_root_regular_file(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;

    fn fixture() -> MockEnv {
        let mut env = MockEnv::default();
        env.available_commands.insert(POST.into());
        env.command_outputs.borrow_mut().insert(
            ("pacman-conf".into(), vec!["HookDir".into()]),
            "/usr/share/libalpm/hooks/\n/etc/pacman.d/hooks/\n/custom/hooks/\n".into(),
        );
        let mut files = env.mock_files.borrow_mut();
        files.insert(SBCTL_HOOK_PATH.into(), stock_hooks()[0].clone());
        files.insert(POST.into(), "post".into());
        files.insert(PACMAN.into(), "pacman".into());
        drop(files);
        env
    }

    #[test]
    fn retires_both_stock_versions_once_and_preserves_local_edits() {
        for content in stock_hooks() {
            let env = fixture();
            let custom = format!("{content}# local\n");
            env.mock_files
                .borrow_mut()
                .insert(SBCTL_HOOK_PATH.into(), custom.clone());
            retire_signing_hook(&env).unwrap();
            assert_eq!(env.mock_files.borrow()[SBCTL_HOOK_PATH], custom);
            env.mock_files
                .borrow_mut()
                .insert(SBCTL_HOOK_PATH.into(), format!("\n{content}\n"));
            retire_signing_hook(&env).unwrap();
            retire_signing_hook(&env).unwrap();
            assert!(!env.path_exists(Path::new(SBCTL_HOOK_PATH)));
            assert_eq!(env.operations.borrow().len(), 1);
        }
    }

    #[test]
    fn unreadable_genoa_hook_reports_the_error_and_is_preserved() {
        let mut env = fixture();
        env.unreadable_files.insert(SBCTL_HOOK_PATH.into());
        assert_eq!(
            retire_signing_hook(&env).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(env.path_exists(Path::new(SBCTL_HOOK_PATH)));
        assert!(env.operations.borrow().is_empty());
    }

    #[test]
    fn local_overrides_masks_and_missing_hooks_keep_the_previous_hook() {
        for path in [
            LOCAL_POST,
            LOCAL_PACMAN,
            "/custom/hooks/zz-sbctl.hook",
            SBCTL_HOOK_PATH,
        ] {
            let env = fixture();
            env.symlink_paths
                .borrow_mut()
                .insert(path.into(), "/dev/null".into());
            retire_signing_hook(&env).unwrap();
            assert!(env.operations.borrow().is_empty());
        }
        for path in [POST, PACMAN] {
            let env = fixture();
            env.mock_files.borrow_mut().remove(path);
            retire_signing_hook(&env).unwrap();
            assert!(env.operations.borrow().is_empty());
        }
        let mut env = fixture();
        env.available_commands.clear();
        retire_signing_hook(&env).unwrap();
        assert!(env.operations.borrow().is_empty());
    }
}
