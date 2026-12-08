# genoa-lock

`genoa-lock` is Genoa's intentionally small Wayland session locker. It is a
clean-room Rust implementation: no GTKLock source or plugin ABI is included.

## Current scope

- Locks every Wayland output through `ext-session-lock-v1`.
- Draws an opaque, darkened embedded wallpaper before accepting unlock input.
- Shows a local clock, a password box with dots, and a bounded/sanitized read
  of Genoa's existing weather cache. It never executes a weather command.
- Authenticates only the effective user's account through the dedicated
  `genoa-lock` PAM service.
- Supports only one optional action: `--suspend-after-lock`, which invokes the
  fixed executable `/usr/bin/systemctl suspend` after the compositor confirms
  the session is locked. A later suspend request detects that confirmed lock
  and suspends; it never suspends while a new locker is still starting.
- Owns a private per-session instance guard, so overlapping hotkey, sidebar,
  or idle requests cannot compete for keyboard focus.
- Reuses one released shared-memory buffer per output and applies a global
  graphics-memory budget.

It deliberately has no themes, module loader, shell commands, status files,
network access, or user-supplied executable configuration.

The first prototype handles the compositor's supplied XKB layout and visual
password dots, but does not yet implement compose keys or input methods.

## Security status

Genoa's installer installs the release-built binary as root-owned
`/usr/local/bin/genoa-lock`, installs its dedicated PAM policy, and migrates
the known Sway and Niri lock launch sites. It leaves an unknown custom GTKLock
command alone rather than risking removal of a user's only working locker.

The locker is actively tested, but screen locking is security-sensitive code:
multiple displays, hot-plugging, suspend/resume, PAM failures, and recovery
from compositor or locker crashes remain release-critical test areas. The
protocol binding is currently exposed by `wayland-protocols` as a staging
protocol, so implementation changes deserve particular review.

## PAM

The program intentionally uses its own PAM service name, rather than silently
falling back to `login`. Packaging must install and review `/etc/pam.d/genoa-lock`
before this program is usable. A suggested Arch baseline, subject to a separate
PAM review, is:

```text
auth      include system-local-login
```

The locker's code does not open a PAM session or run account management: it
only authenticates the owner of the already-running desktop session. Account
policy belongs at login time; on Arch, `pam_unix` account management cannot be
performed by an unprivileged screen-locker helper.

Build/runtime dependencies are `libpam` and `libxkbcommon`; the latter is
loaded dynamically. There is no `libclang` or bindgen dependency in the build.

## Manual prototype invocation

```sh
cargo run --release
cargo run --release -- --suspend-after-lock
```

There is intentionally no escape-to-exit shortcut after a lock has succeeded.
