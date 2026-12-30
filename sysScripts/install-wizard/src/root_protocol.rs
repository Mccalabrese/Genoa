//! The complete filesystem authority of the installer's root worker. Match
//! exact argument bytes, including separators. Never accept path prefixes,
//! alternate modes, source paths, or command names from the caller.
use crate::traits::{root_mode, root_path};
use std::io::{Error, ErrorKind, Read, Result};
use std::path::Path;

pub const HELPER: &str = "/usr/local/bin/genoa-root-files";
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

/// Compare streams without buffering a second executable in memory.
pub fn same_bytes(mut expected: impl Read, mut actual: impl Read) -> Result<bool> {
    fn read(reader: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
        loop {
            match reader.read(buf) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
    let mut a = [0; 16384];
    let mut b = [0; 16384];
    loop {
        let n = read(&mut expected, &mut a)?;
        if n == 0 {
            return Ok(read(&mut actual, &mut b[..1])? == 0);
        }
        if let Err(e) = actual.read_exact(&mut b[..n]) {
            if e.kind() == ErrorKind::UnexpectedEof {
                return Ok(false);
            }
            return Err(e);
        }
        if a[..n] != b[..n] {
            return Ok(false);
        }
    }
}

/// Kept as the source of the io::Error returned through RootFiles.
#[derive(Debug)]
pub enum Failure {
    Rejected(Error),
    Committed(Error),
    Unconfirmed(Error),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Rejected(e)
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(e) => write!(f, "Root operation failed before commit: {e}"),
            Self::Committed(e) => write!(f, "Root change visible, durability uncertain: {e}"),
            Self::Unconfirmed(e) => write!(f, "Root operation outcome unknown: {e}"),
        }
    }
}
impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(e) | Self::Committed(e) | Self::Unconfirmed(e) => Some(e),
        }
    }
}

pub type Outcome = std::result::Result<bool, Failure>;

pub fn reply(outcome: &Outcome) -> &'static str {
    match outcome {
        Ok(true) => "changed",
        Ok(false) => "unchanged",
        Err(Failure::Rejected(_)) => "rejected",
        Err(Failure::Committed(_)) => "committed",
        Err(Failure::Unconfirmed(_)) => "unconfirmed",
    }
}

pub fn decode(success: bool, stdout: &[u8], detail: Error) -> Outcome {
    match (success, stdout) {
        (true, b"changed\n") => Ok(true),
        (true, b"unchanged\n") => Ok(false),
        (false, b"rejected\n") => Err(Failure::Rejected(detail)),
        (false, b"committed\n") => Err(Failure::Committed(detail)),
        _ => Err(Failure::Unconfirmed(detail)),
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

    #[test]
    fn missing_or_inconsistent_reply_does_not_promise_rollback() {
        for outcome in [
            Ok(true),
            Ok(false),
            Err(Failure::Rejected(Error::other("rejected"))),
            Err(Failure::Committed(Error::other("sync"))),
        ] {
            let bytes = format!("{}\n", reply(&outcome));
            let result = decode(outcome.is_ok(), bytes.as_bytes(), Error::other("status"));
            assert_eq!(reply(&result), reply(&outcome));
        }
        for (status, bytes) in [
            (false, ""),
            (true, ""),
            (false, "changed\n"),
            (true, "rejected\n"),
        ] {
            assert!(matches!(
                decode(status, bytes.as_bytes(), Error::other("status")),
                Err(Failure::Unconfirmed(_))
            ));
        }
    }

    #[test]
    fn comparison_handles_short_reads_eof_and_interruptions_symmetrically() {
        struct Choppy<'a>(&'a [u8], bool);
        impl Read for Choppy<'_> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(ErrorKind::Interrupted.into());
                }
                self.0.read(&mut buf[..1])
            }
        }
        for (a, b, equal) in [
            ("abc", "ab", false),
            ("ab", "abc", false),
            ("abc", "abc", true),
            ("", "", true),
        ] {
            assert_eq!(
                same_bytes(Choppy(a.as_bytes(), false), Choppy(b.as_bytes(), false)).unwrap(),
                equal
            );
        }
        assert!(!same_bytes("abc".as_bytes(), "ab".as_bytes()).unwrap());
    }
}
