//! The complete filesystem authority of the installer's root worker. Match
//! exact argument bytes, including separators. Never accept path prefixes,
//! alternate modes, source paths, or command names from the caller.
use crate::traits::{root_mode, root_path};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

pub const VERSION: &str = "--genoa-root-files-v1";
const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Ensure,
    Remove,
    Unlink,
    Publish(u32),
}

impl Action {
    pub fn authorize(self, path: &Path) -> Result<()> {
        use Action::*;
        let name = root_path(path)?;
        let allowed = matches!(
            (self, name),
            (
                Ensure,
                "/etc/genoa"
                    | "/etc/genoa/migrations"
                    | "/etc/greetd/genoa-sessions"
                    | "/usr/libexec/genoa"
                    | "/usr/share/polkit-1/actions"
                    | "/usr/local/bin"
                    | "/usr/local/lib/genoa"
                    | "/etc/pam.d"
            ) | (
                Remove | Publish(0o644),
                "/etc/genoa/migrations/nvidia-initramfs.pending"
                    | "/etc/genoa/migrations/luks-initramfs.pending"
            ) | (
                Remove,
                "/etc/modprobe.d/99-nvidia-uvm-blacklist.conf"
                    | "/etc/pacman.d/hooks/99-genoa-sign-uki.hook"
                    | "/etc/systemd/system/cloudflared-dns.service"
                    | "/usr/share/wayland-sessions/gnome-classic.desktop"
                    | "/usr/share/wayland-sessions/gnome-classic-wayland.desktop"
            ) | (Unlink, "/etc/tlp.conf")
                | (
                    Publish(0o755),
                    "/usr/libexec/genoa/cf-toggle-helper"
                        | "/usr/local/bin/genoa-lock"
                        | "/usr/local/bin/genoa-idle-suspend"
                        | "/usr/local/lib/genoa/genoa-lock-pam"
                        | "/usr/local/bin/sway-hybrid"
                        | "/usr/local/bin/genoa-proxy"
                )
                | (
                    Publish(0o600),
                    "/etc/genoa/migrations/mkinitcpio.conf.pre-systemd-initramfs-v1"
                        | "/etc/genoa/migrations/kernel-cmdline.pre-systemd-initramfs-v1"
                )
                | (
                    Publish(0o644),
                    "/etc/genoa/kernel-policy"
                        | "/etc/genoa/niri-render-drm-device"
                        | "/etc/kernel/cmdline"
                        | "/run/genoa-quiet-boot.sha256"
                        | "/etc/mkinitcpio.conf"
                        | "/etc/mkinitcpio.d/linux-lts.preset"
                        | "/etc/modprobe.d/nvidia.conf"
                        | "/etc/udev/rules.d/90-nvidia-pm.rules"
                        | "/etc/pacman.conf"
                        | "/usr/share/polkit-1/actions/io.github.genoa.cloudflare-toggle.policy"
                        | "/etc/pam.d/genoa-lock"
                        | "/etc/UPower/UPower.conf"
                        | "/etc/nsswitch.conf"
                        | "/etc/dnscrypt-proxy/dnscrypt-proxy.toml"
                        | "/etc/systemd/logind.conf"
                        | "/etc/tlp.conf"
                        | "/etc/greetd/config.toml"
                        | "/etc/greetd/genoa-sessions/10-niri.desktop"
                        | "/etc/greetd/genoa-sessions/20-sway.desktop"
                        | "/etc/greetd/genoa-sessions/40-gnome.desktop"
                        | "/etc/geoclue/geoclue.conf"
                )
        );
        if !allowed {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                format!("Unauthorized {self:?} at {name}"),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub struct Request<'a> {
    pub action: Action,
    pub path: &'a Path,
    pub len: u64,
}

impl<'a> Request<'a> {
    pub fn new(action: Action, path: &'a Path, len: u64) -> Result<Self> {
        action.authorize(path)?;
        if len > MAX_BYTES || (len != 0 && !matches!(action, Action::Publish(_))) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Invalid root payload size",
            ));
        }
        Ok(Self { action, path, len })
    }
    pub fn args(&self) -> [String; 4] {
        let op = match self.action {
            Action::Ensure => "ensure".into(),
            Action::Remove => "remove".into(),
            Action::Unlink => "unlink".into(),
            Action::Publish(bits) => format!("{bits:o}"),
        };
        [
            VERSION.into(),
            op,
            self.path.display().to_string(),
            self.len.to_string(),
        ]
    }
    pub fn parse(args: &'a [String]) -> Result<Self> {
        let [version, op, path, len] = args else {
            return Err(ErrorKind::InvalidInput.into());
        };
        if version != VERSION || !len.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let action = match op.as_str() {
            "ensure" => Action::Ensure,
            "remove" => Action::Remove,
            "unlink" => Action::Unlink,
            mode => Action::Publish(root_mode(mode)?),
        };
        Self::new(
            action,
            Path::new(path),
            len.parse().map_err(|_| ErrorKind::InvalidInput)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_operation_mode_destination_and_framing() {
        let req =
            Request::new(Action::Publish(0o644), Path::new("/etc/kernel/cmdline"), 42).unwrap();
        assert_eq!(Request::parse(&req.args()).unwrap(), req);
        for (i, bad) in [
            (0, "v0"),
            (1, "remove"),
            (1, "755"),
            (1, "0644"),
            (1, "sh"),
            (2, "/etc//kernel/cmdline"),
            (2, "/etc/../etc/kernel/cmdline"),
            (2, "/etc/passwd"),
            (3, "-1"),
            (3, "268435457"),
        ] {
            let mut args = req.args();
            args[i] = bad.into();
            assert!(Request::parse(&args).is_err());
        }
        let mut args = req.args().to_vec();
        args.push("/tmp/input".into());
        assert!(Request::parse(&args).is_err());
        assert!(Request::parse(&args[..3]).is_err());
        assert!(Request::new(Action::Unlink, Path::new("/etc/tlp.conf"), 1).is_err());
    }
}
