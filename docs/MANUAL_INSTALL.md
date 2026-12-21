# Manual Installation Guide

Complete step-by-step equivalent of `bootstrap.sh` and `install-wizard` for users
who want to inspect and execute every change by hand.

## 1. Prerequisites & Source Verification
- Confirm non-root user with `sudo`, working network, and clean Arch base.
- Clone Genoa, import `genoa-pubkey.asc`, verify the signed `genoa-v*` tag, and check it out.

## 2. System Packages
- Run `sudo pacman -Syu` and install the core package set.
<!-- Keep the exact marker comments used by scripts/sync-manual-pkglist.sh here -->

## 3. Prebuilt & External Dependencies
- Download the pinned `clepsydre` `.pkg.tar.zst`, verify its SHA-256 checksum, and install via `sudo pacman -U`.
- Any AUR packages installed by the wizard (with exact package names).

## 4. Build & Install Genoa Rust Tools
- Initialize `rustup default stable` and export `~/.cargo/bin`.
- Build/install the crates in `sysScripts/*` with `--locked`.
- Explicitly call out any privileged helper binaries or Polkit `.policy` files that must be copied to `/usr/local/bin` or `/usr/share/polkit-1/actions/` (e.g. `cloudflare-toggle`).

## 5. Configuration Files & Compositor Setup
- Table mapping each source path in the repo to its destination (`~/.config/...`, `/etc/...`), noting which files are copied vs. symlinked.

## 6. Systemd Units & Permissions
- Exact `systemctl --user enable --now ...` and system-level units (`battery-daemon`, etc.), plus any required user groups.

## 7. Hardware & Power Tuning
- Short pointers to [Hardware Support](HARDWARE.md) and [Power Management](POWER_MANAGEMENT.md) instead of duplicating driver notes here.

## 8. Post-Install Verification
- 4–5 quick commands to confirm binaries, services, Waybar modules, and `genoa-lock` are wired up.
