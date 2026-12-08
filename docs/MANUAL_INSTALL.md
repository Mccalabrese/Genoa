# Installation and manual recovery

The supported installation path is the interactive installer. It detects the
machine, applies only the hardware paths it recognizes, and records the
decisions that need an explicit confirmation. Reproducing that work as a long
list of `sed`, `rm`, and driver commands is both less safe and quickly becomes
stale.

## Normal installation

Start from a basic, networked Arch Linux installation and run this as a normal
user, not root:

```bash
cd ~
curl -LO https://raw.githubusercontent.com/Mccalabrese/Genoa/main/bootstrap.sh
chmod +x bootstrap.sh
./bootstrap.sh
```

The bootstrap script updates the keyring and mirrors, installs the build
prerequisites, clones Genoa to `~/Genoa` when needed, and builds the
interactive installer. The installer uses `sudo` only for the actions that
need it.

Graphics changes can require a reboot. When the installer asks for one, reboot
and run the same bootstrap command again to continue; do not try to manually
reproduce a partial driver migration.

## Building the installer from an existing checkout

This is useful for development or recovering an interrupted bootstrap run. Run
it from a normal user session:

```bash
cd ~/Genoa
sudo pacman -Syu --needed base-devel rustup git pkgconf wget curl ca-certificates
rustup default stable
REPO_ROOT="$PWD" cargo run --release --manifest-path sysScripts/install-wizard/Cargo.toml
```

The installer is the source of truth for the base package set, hardware
detection, root-owned helpers, service setup, and configuration migrations.
Avoid copying individual installer actions from an older guide: kernel,
initramfs, graphics, and suspend choices must be evaluated together.

## Packages and AUR policy

Genoa's base system is Pacman-only. After installation, **Genoa Settings →
Optional packages** searches Arch repositories and installs official packages
with Pacman.

The AUR is opt-in. Choosing **Enable AUR search** opens a terminal that names
the reviewed Yay source and pinned revision, then asks before building it. Once
Yay is installed, the same page can search and install AUR packages with an
explicit package confirmation. The legacy NVIDIA Turing driver path is the one
installer-managed AUR exception; it asks before any Yay bootstrap or driver
change.

For advanced Pacman-only additions that should be present whenever the
installer refreshes dependencies, create `~/.config/genoa/pkglist.local` with
one official package name per line. This file is not the Settings optional-app
catalogue and should not contain AUR package names.

## Updating a Genoa installation

Use `sys-update` from the desktop or terminal. It updates Pacman packages,
uses Yay only when Yay is already installed, checks for firmware updates, and
offers newer verified Genoa releases. It does not overwrite `~/Genoa` or
personal compositor configuration.

See [Updates, packages, and firmware](UPDATES.md) for the exact order,
confirmation points, and signed-release model.

## Manual development builds

When changing one Rust tool, build that crate directly and install it only for
your own test session:

```bash
cd ~/Genoa/sysScripts/<crate>
cargo build --release
cargo install --path .
```

This is for testing source changes, not an update replacement. Root-owned
components such as Genoa Lock, its PAM policy, and system helpers must be
installed through the installer refresh path so ownership and permissions stay
correct.

## Before relying on a machine

- Read [Hardware support](HARDWARE.md), especially if the machine has hybrid
  NVIDIA graphics.
- Read [NVIDIA hybrid power management](POWER_MANAGEMENT.md) before changing
  NVIDIA kernel or suspend settings.
- Back up personal configuration before adopting Genoa-managed compositor
  snippets.
- Prefer a test installation or a recoverable boot option when changing
  graphics, kernel, initramfs, or suspend behavior.
