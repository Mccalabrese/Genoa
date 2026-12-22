<p align="center">
  <img src="https://raw.githubusercontent.com/Mccalabrese/Genoa/main/logo.svg" width="200" height="200" alt="Genoa logo">
</p>

<h1 align="center">Genoa</h1>
<h2 align="center">Lean, security-conscious tooling for a maintainable Arch Linux desktop</h2>

<p align="center">
  <strong>Niri · Sway · GNOME · Wayland · Rust</strong>
</p>

<p align="center">
  <a href="https://github.com/Mccalabrese/Genoa/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MIT-green.svg" alt="MIT License"></a>
  <a href="https://archlinux.org/"><img src="https://img.shields.io/badge/Arch%20Linux-1793D1?logo=arch-linux&logoColor=white" alt="Arch Linux"></a>
  <a href="https://wayland.freedesktop.org/"><img src="https://img.shields.io/badge/Wayland-34BE5B?logo=wayland&logoColor=white" alt="Wayland"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-000000?logo=rust&logoColor=white" alt="Rust"></a>
</p>

Genoa turns a basic Arch Linux installation into a practical Wayland environment built around Niri, Sway, and GNOME without force-resetting your editable workspace or silently overwriting personal configuration.

It is opinionated about the tedious parts: sensible desktop defaults, system integration, power management, secure release updates, and carefully scoped migrations. Your compositor configuration, dotfiles, workflow, and local experimentation remain yours.

sys-update provides one user-invoked maintenance path for official Arch packages, optionally installed Yay/AUR packages, firmware-update awareness, and verified signed Genoa runtime releases. It stages managed releases separately from ~/Genoa, so updating Genoa does not mean surrendering your checkout.

Built for maintenance: Small Rust utilities for settings, locking, idle behavior, wallpapers, packages, and updates.

Security-conscious by design: Verified signed releases, narrowly scoped privilege boundaries, fixed-command handling in sensitive paths, and no forced checkout over personal work.

Pacman first: Genoa does not install Yay or use the AUR by default. AUR support is an explicit choice.

Practical, not prescriptive: Use Genoa’s defaults, adopt only its managed compositor snippets, or keep your configuration fully manual.

Genoa is not a distribution. It is a set of tools and defaults for people who want Arch to stay theirs after installation.

> Genoa makes real system changes and is actively developed. Read the
> [hardware guide](docs/HARDWARE.md) and [manual installation guide](docs/MANUAL_INSTALL.md)
> before installing it on a machine you depend on.

## What Genoa manages

- **Genoa Settings** stores compositor-specific idle, lock, startup, wallpaper,
  and optional-package settings.
- **Genoa Lock** is a small Rust Wayland session locker with a dedicated PAM
  helper; it replaces Genoa's previous unmaintained GTKLock dependency.
- **Genoa Idle** applies separate Niri and Sway idle profiles, protects against
  stale actions after resume, and locks before suspend.
- **Sidebar and finance tools** provide a GTK4 control surface, calendar,
  media controls, weather, system actions, and a lightweight Yahoo Finance
  watchlist.
- **Wallpaper Manager** indexes and validates wallpapers in the background;
  Genoa Settings selects them and compositor-specific helpers apply them.
- **Optional Packages** keeps extra pacman and AUR software out of the base
  installation. Pacman is the default package manager; AUR search and
  installation require an explicit decision to set up Yay.
- **Signed runtime releases** update Genoa's managed tools without replacing
  the user's `~/Genoa` checkout or personal compositor edits.

## Hardware and power management

Genoa is developed on hybrid laptops and focuses on low idle power without
hardcoding one vendor's GPU paths. The installer detects graphics hardware,
selects the appropriate userspace packages, and configures the modern NVIDIA
stack when applicable.

- AMD and Intel integrated graphics are supported as primary render devices.
- Modern NVIDIA hybrid systems, including current RTX generations, use the
  Arch `nvidia-open` stack and runtime-power configuration.
- NVIDIA Turing (GTX 16xx / RTX 20xx) is a special legacy path: it requires an
  explicit opt-in before Genoa bootstraps the pinned AUR driver dependency.
- Hardware-specific workarounds are deliberately narrow. For example, the
  Dell Pro Max 16 renderer workaround is applied only when its exact PCI
  hardware combination is detected.

This does not make every laptop equally supported. Firmware, suspend behavior,
external displays, and proprietary GPU behavior vary significantly. See the
[hardware guide](docs/HARDWARE.md) for the current boundaries and verification
steps.

## Screenshots

<p align="center">
  <img src="screenshots/sway.png" width="48%" alt="Genoa Sway session">
  <img src="screenshots/gnome.png" width="48%" alt="Genoa GNOME session">
</p>
<p align="center">
  <img src="screenshots/niri.png" width="90%" alt="Genoa Niri overview">
</p>

## Installation

Start from a basic, networked Arch Linux installation. The quick installer
downloads the bootstrap asset from Genoa's current stable GitHub Release. It
installs the build prerequisites, clones that release to `~/Genoa`, and opens
the interactive installer. The generated bootstrap asset embeds the release
tag's peeled commit SHA and checks it after fetching the tag, so no commit hash
needs to be supplied during installation. On a fresh install, it stages the
checkout and verifies the SHA before checking out source. If `~/Genoa` already
exists at a different commit, bootstrap asks before using it:

```bash
cd ~
curl --fail --location --remote-name \
  https://github.com/Mccalabrese/Genoa/releases/latest/download/bootstrap.sh
chmod +x bootstrap.sh
./bootstrap.sh
```

The installer may install graphics drivers and request a reboot. Re-run the
same bootstrap command afterward to continue.

This is the convenient installation path, not an independent cryptographic
verification step for the downloaded bootstrap asset. It follows the stable
release selected by GitHub and checks the fetched source against the commit
embedded in that asset; release candidates use their explicit tag asset URL
instead. For an RC, use
`https://github.com/Mccalabrese/Genoa/releases/download/genoa-vX.Y.Z-rcN/bootstrap.sh`.

### Verified installation

Genoa's signed `genoa-v*` tags authenticate the entire source tree that will
be compiled and run. Install `git` and `gnupg`, choose the exact release tag,
and verify it before running the matching local script.

To begin the install on the first pass, run the following command:

```bash
(
    set -e
    # Select the exact release before running.
    TAG="genoa-vX.Y.Z"
    REPO_URL="https://github.com/Mccalabrese/Genoa.git"
    EXPECTED_FINGERPRINT="744CD469098D940E32A519F44E957FACF379B7A8"
    if [[ ! "$TAG" =~ ^genoa-v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$ ]]; then
        echo "Invalid Genoa release tag: $TAG" >&2
        exit 1
    fi
    sudo pacman -S --needed git gnupg
    git ls-remote --exit-code --tags "$REPO_URL" "refs/tags/$TAG" >/dev/null
    cd ~
    git clone --no-checkout "$REPO_URL" Genoa
    cd Genoa
    REF="refs/tags/$TAG"
    (
        set -e -o pipefail
        GNUPGHOME="$(mktemp -d)"
        trap 'rm -rf -- "$GNUPGHOME"' EXIT
        export GNUPGHOME
        chmod 700 "$GNUPGHOME"
        git show "$REF:genoa-pubkey.asc" | \
            gpg --batch --no-autostart --import
        KEYRING_KEYS="$(gpg --batch --no-autostart \
            --with-colons --list-keys)"
        if ! printf '%s\n' "$KEYRING_KEYS" | awk -F: \
            -v expected="$EXPECTED_FINGERPRINT" '
            $1 == "pub" {
                pub_count++
                awaiting_primary_fpr = 1
                next
            }
            $1 == "sub" {
                awaiting_primary_fpr = 0
                next
            }
            $1 == "fpr" && awaiting_primary_fpr {
                primary_fpr = $10
                awaiting_primary_fpr = 0
            }
            END {
                exit !(pub_count == 1 && primary_fpr == expected)
            }
        '; then
            echo "Genoa release-key fingerprint mismatch; refusing to continue." >&2
            exit 1
        fi
        echo "Genoa release key verified."
        if ! VERIFIED_TAG="$(git -c gpg.minTrustLevel=undefined \
            verify-tag --format='%(tag)' "$REF")"; then
            echo "Release signature verification failed; refusing to continue." >&2
            exit 1
        fi
        if [[ "$VERIFIED_TAG" != "$TAG" ]]; then
            echo "Signed tag name mismatch; refusing to continue." >&2
            exit 1
        fi
        echo "Genoa release signature and tag name verified."
    )
    git switch --detach "$REF"
    echo "Starting verified Genoa installation..."
    ./bootstrap.sh
)
```

After any reboots during the installation, resume to complete the installation with a simple:

```bash
cd ~/Genoa
./bootstrap.sh
```

The hard check above requires the fingerprint to be exactly
`744C D469 098D 940E 32A5 19F4 4E95 7FAC F379 B7A8`. Verification is only
meaningful if you compare that fingerprint with a value obtained independently
of the GitHub repository—for example, directly from a maintainer or a signed
project announcement.

The installer is intentionally conservative about existing user files. It
backs up known files before replacing them, leaves an existing Neovim setup
alone, and does not treat a pre-existing desktop setup as disposable.

## Updates and configuration ownership

Genoa separates managed runtime code from personal configuration:

- **Managed Rust tools:** `sys-update` can stage a signed Genoa release under
  `~/.local/share/genoa/releases/`. Releases use signed `genoa-v*` tags and a
  pinned release key. The active runtime is tracked at
  `~/.local/share/genoa/current`.
- **Your checkout and compositor files:** `~/Genoa`, `~/.config/niri`,
  `~/.config/sway`, shell configuration, and other personal edits remain yours.
  Updates do not force-checkout over them.
- **Config migrations:** When a managed change needs user attention, Genoa
  documents it in the [Config Change Guide](docs/CONFIG_CHANGES.md) rather
  than silently replacing custom configuration.

### What `sys-update` handles

One update command handles the normal maintenance path. It first updates Arch
packages through Pacman, or through Yay when the user has already chosen to
install Yay. In that latter case, Yay updates both the configured Arch
repositories and installed AUR packages. Genoa does not install Yay merely to
run an update.

It then checks firmware metadata with `fwupdmgr` and reports whether firmware
is already current. If an update is available, it explains that and asks before
applying it. Finally, it can stage a verified signed Genoa release, rebuild its
managed Rust tools, and refresh the managed system integration. Users do not
need separate routines for Genoa tools, Pacman packages, optional Yay-managed
packages, and firmware checks.

The one deliberate installer exception is legacy NVIDIA Turing support: it
asks before bootstrapping a reviewed, pinned Yay revision because that driver
stack is AUR-only. See [Updates, packages, and firmware](docs/UPDATES.md) for
the exact boundary.

## Documentation

- [Hardware support and GPU behavior](docs/HARDWARE.md)
- [Updates, packages, and firmware](docs/UPDATES.md)
- [Manual installation guide](docs/MANUAL_INSTALL.md)
- [Release publishing guide](docs/RELEASING.md)
- [NVIDIA hybrid power management](docs/POWER_MANAGEMENT.md)
- [Sidebar guide](docs/SIDEBAR.md)
- [Required config changes](docs/CONFIG_CHANGES.md)

## Why Rust?

Genoa's system helpers are Rust programs because these are long-lived desktop
utilities that need predictable dependencies, bounded resource use, and clear
error handling. That does not make Rust magic; it simply keeps the lock,
settings, updater, and desktop helpers small enough to audit and maintain.

## Support the project

If Genoa saved you time or improved your battery life, consider supporting its
continued maintenance. Donations help the people building and testing Genoa.

- **BTC:** `bc1qvanmtuwn3jd5wurlj3wc9j7ddcwcwwzhjj6ndx`
- **ETH:** `0x1dC04e98A9762fdb86F09437813Ce73D9112dF96`
