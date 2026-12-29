# Installation and manual recovery

The supported installation path is the interactive installer. It detects the
machine, applies only the hardware paths it recognizes, and records the
decisions that need an explicit confirmation. Reproducing that work as a long
list of `sed`, `rm`, and driver commands is both less safe and quickly becomes
stale.

Before you install, review [what Genoa stores and sends](THREAT_MODEL.md#privacy-and-data-use).
For example, the installer can enable location services, and the managed Niri
and Sway sessions keep a history of copied text and images. To check the
source signature before running any Genoa code, use the
[verified installation](#verified-installation).

## Normal installation

**Boot requirements on the development branch.** For automatic kernel,
boot image and NVIDIA driver setup, start from Arch
booted with **systemd-boot and mkinitcpio**. If the wizard cannot confirm
that setup, it leaves those steps to you and continues with desktop setup.
It never installs a replacement bootloader. See the
[boot checks](MANUAL_INSTALL.md#3-review-initramfs-and-kernel-choices)
and [how these differ from 0.4.6](THREAT_MODEL.md#boot-and-recovery).

Start from a basic, networked Arch Linux installation and run this as a normal
user, not root. This downloads the bootstrap asset from Genoa's current stable
GitHub Release. The generated bootstrap asset embeds both the release tag and
its peeled 40-character commit SHA. It fetches the tag from `refs/tags/`, checks
that it resolves to the embedded commit, and only then checks out the source.
The release process fills in the SHA automatically; installers do not need to
look it up or paste it. On a fresh install, bootstrap verifies the SHA in a
staging checkout before checking out source. If `~/Genoa` already exists and
does not match the embedded commit, bootstrap asks before using that checkout:

```bash
cd ~
curl --fail --location --remote-name \
  https://github.com/genoa-linux/Genoa/releases/latest/download/bootstrap.sh
chmod +x bootstrap.sh
./bootstrap.sh
```

The bootstrap script updates the keyring and mirrors, installs the build
prerequisites, clones Genoa to `~/Genoa` when needed, and builds the
interactive installer. The installer uses `sudo` only for the actions that
need it.

This is the convenient path and does not independently verify the downloaded
bootstrap asset's signing key. The embedded commit check detects a tag that
now resolves to a different commit, but it does not authenticate the asset
itself. For a release candidate, use its explicit tag asset URL instead, for
example
`https://github.com/genoa-linux/Genoa/releases/download/genoa-vX.Y.Z-rcN/bootstrap.sh`.

Graphics changes can require a reboot. If the installer asks for one during a
normal installation, reboot and re-run `cd ~ && ./bootstrap.sh` to continue;
do not try to manually reproduce a partial driver migration.

## Verified installation

For a cryptographic verification of the full source snapshot, use a signed
`genoa-v*` tag rather than verifying only the standalone bootstrap script.

To begin the install on the first pass:

```bash
(
    set -e
    # Select the exact release before running.
    TAG="genoa-vX.Y.Z"
    REPO_URL="https://github.com/genoa-linux/Genoa.git"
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

After any reboot during a verified installation, resume from the verified
checkout instead of re-cloning:

```bash
cd ~/Genoa
./bootstrap.sh
```

The hard check above requires the fingerprint to be exactly
`744C D469 098D 940E 32A5 19F4 4E95 7FAC F379 B7A8`. Obtain the fingerprint
from a source independent of the GitHub repository, such as a maintainer or a
signed project announcement, before treating the verification as a trust
decision.

## Building the installer from an existing checkout

This is useful for development or recovering an interrupted bootstrap run. Run
it from a normal user session:

```bash
cd ~/Genoa
sudo pacman -Syu --needed base-devel rustup git pkgconf wget curl ca-certificates
rustup default stable
REPO_ROOT="$PWD" cargo run --release --locked --manifest-path sysScripts/install-wizard/Cargo.toml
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
offers verified Genoa releases. It stages them outside `~/Genoa`. A refresh
can migrate recognized startup and lock commands in linked configuration files.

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
