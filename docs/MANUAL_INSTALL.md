# Manual Genoa installation

This guide follows `main`. If you install a signed release, use the guide in
that checkout. In particular, review the [boot and recovery differences](THREAT_MODEL.md#boot-and-recovery)
before changing an encrypted system or rebuilding a signed boot image.

This guide follows the fresh-install path in `bootstrap.sh` and `sysScripts/install-wizard`, but has you perform each step yourself. It assumes a networked Arch Linux installation without an existing Genoa config, and a normal, non-root user with working `sudo`. Run commands from the Genoa repository unless a step says otherwise.

The installer detects hardware and existing system state before changing drivers, kernels, initramfs settings, or compositor configuration. This guide covers a fresh install, not the installer's update or config-refresh modes. Read each decision point carefully. If your storage, encryption, bootloader, or graphics setup does not match the case described here, stop and inspect the linked source before applying the change.

For hardware-specific background, read [Hardware support](HARDWARE.md) and [Power management](POWER_MANAGEMENT.md) before changing kernel, initramfs, NVIDIA, or suspend settings. Optional desktop applications are not part of the base installation; only the legacy NVIDIA driver path uses the AUR.

## 1. Get a verified Genoa checkout

Use the [verified installation instructions](INSTALL.md#verified-installation) to select and verify a signed Genoa release tag. Continue from the checked-out release as your normal user:

For the separate quick-install asset, the release renderer automatically embeds the signed tag's peeled commit SHA and bootstrap verifies the fetched source against it. No one needs to copy a commit hash into an install command.

```bash
cd ~/Genoa
```

Do not run the commands in this guide as root. The bootstrap uses `sudo` for system changes, while Cargo builds and user configuration belong to your account.

## 2. Prepare the bootstrap environment

The bootstrap first checks network access with `ping -c 1 archlinux.org`, then updates the system and refreshes the Arch keyring and mirror list:

```bash
ping -c 1 archlinux.org
sudo pacman -Syu --noconfirm archlinux-keyring pacman-mirrorlist
```

It then installs the build tools and download utilities used by the wizard:

```bash
sudo pacman -S --needed --noconfirm base-devel rustup git pkgconf wget curl ca-certificates
rustup default stable
export PATH="$HOME/.cargo/bin:$PATH"
```

If `git` is not installed, the bootstrap installs it before cloning. For a verified release, use the signed tag checkout procedure in [Verified installation](INSTALL.md#verified-installation) instead of cloning an unpinned branch.

## 3. Review initramfs and kernel choices

Genoa manages boot settings only when the firmware's `LoaderInfo` identifies systemd-boot and the wizard finds mkinitcpio without a competing generator or a local override of its install hook. If the loader is unknown, another loader started the machine, or the wizard finds `/etc/default/grub` or `/boot/grub/grub.cfg`, it skips automatic kernel selection, boot edits and NVIDIA driver installation. Desktop setup can continue. Manage those steps yourself on these systems. The wizard checks for GRUB with fixed paths through `sudo` so it can inspect a private `/boot`. A failed lookup also disables automatic boot management. Genoa never replaces the bootloader or regenerates a GRUB menu.

### 3.1 Check the mkinitcpio configuration

Before other system configuration, the wizard checks `/etc/mkinitcpio.conf` for the known Archinstall corruption where the final nonempty line contains only `o"` or `o”`. It removes just that line.

It then considers changing the standard hook set from legacy `base udev` hooks to systemd initramfs hooks. For a plain root filesystem, the standard replacement is:

```text
HOOKS=(systemd autodetect microcode modconf kms keyboard sd-vconsole block filesystems fsck)
```

For a recognized standard LUKS root setup, the replacement includes `sd-encrypt`:

```text
HOOKS=(systemd autodetect microcode modconf kms keyboard sd-vconsole block sd-encrypt filesystems fsck)
```

Before converting a legacy encrypted root, the wizard requires `bootctl --print-stub-path` to match a configured unified kernel image (UKI). All active presets must use the shared command line and produce only UKIs. A separate `.img` output, even alongside a UKI, requires manual review because its boot entry may still pass the old unlock arguments.

The LUKS conversion is only recognized when the hooks match the standard layout (optionally including one `resume` hook), there is exactly one simple `cryptdevice=UUID=...:mapper` or `PARTUUID=...:mapper` argument, `root=/dev/mapper/mapper` names the same mapper, and there are no active `/etc/crypttab` entries or other LUKS options. In that case, replace the `cryptdevice=` argument with `rd.luks.name=<LUKS-UUID>=<mapper>`, preserve the remaining kernel arguments, and save the original files under `/etc/genoa/migrations/` with mode `600`. Before editing, check the whole `/etc/mkinitcpio.conf`, all presets, drop-ins, kernel command line, and crypttab against `sysScripts/install-wizard/src/session.rs`; the wizard does not attempt custom storage layouts.

The wizard also checks that the running kernel uses the same encrypted device and mapper. An `/etc/crypttab.initramfs` file requires manual review.

**If the installer stops during a LUKS conversion**, rerun it before rebooting. The wizard saves both original files before creating `/etc/genoa/migrations/luks-initramfs.pending`. On retry, it checks the boot path again and accepts each file only if it matches its original or planned contents. If you already booted the new image, the running arguments must match the planned command line. The wizard clears the marker after a successful migration or complete rollback.

If recovery stops for manual review, leave the marker and backups in place. Check the hooks, unlock arguments and boot images together before rebooting.

After an eligible manual edit, regenerate all images:

```bash
sudo mkinitcpio -P
```

Do not apply that hook conversion blindly. The wizard leaves nonstandard setups for manual review when there are mkinitcpio drop-ins, custom preset configs, unfamiliar hooks, or an encryption layout it cannot identify. A successful image build does not prove that a custom encrypted system will boot. Review `sysScripts/install-wizard/src/session.rs` and your boot recovery options before changing these files.

Quiet boot and modern NVIDIA flags can still be added when there are conventional fallback images or other kernels. At least one active UKI must use a regular `/etc/kernel/cmdline` file. The wizard skips these edits for symlinks, nonempty `/etc/cmdline.d/`, custom command line or configuration paths, and presets it cannot interpret safely. It leaves conventional boot entry arguments alone.

In `/etc/kernel/cmdline`, start comments with `#` in the first column. The wizard preserves comments and unrelated arguments. It accepts double quotes around a complete argument (`"key=value"`) or its value (`key="value"`). Indented comments and ambiguous quoting stop automatic edits.

Use `quiet` on its own. Supply a value for `loglevel` and `nvidia.NVreg_PreserveVideoMemoryAllocations`. A bare `nvidia-drm.modeset` means enabled. Empty values, conflicting definitions and valued forms such as `quiet=0` stop the corresponding edit.

LUKS migration requires exactly one `cryptdevice=` and one matching `root=`. The wizard replaces only the active `cryptdevice=` argument. It leaves inline device options, `cryptkey`, `cryptheader`, `cryptargs`, `crypto`, `luks`, `rd.luks`, `luks.*` and `rd.luks.*` for manual review.

### 3.2 Choose a kernel policy

On a fresh install that passes the boot checks above, the wizard defaults to the LTS kernel. It records the choice in `/etc/genoa/kernel-policy` as `lts` or `mainline`.

- **LTS (default):** Install `linux`, `linux-headers`, `linux-lts`, and `linux-lts-headers`. If systemd-boot and a BLS `$BOOT` partition are detected, the wizard configures a separate `genoa-linux-lts.efi` UKI, builds it, and selects it as the default while keeping mainline available. If `bootctl` is unavailable or reports no installation or boot partition at this stage, the LTS packages remain installed and the default stays unchanged.
- **Mainline:** Keep the existing `linux` and `linux-headers` packages and record `mainline` as the policy.

The LTS UKI setup edits `/etc/mkinitcpio.d/linux-lts.preset`, runs `mkinitcpio -p linux-lts`, and, when supported, uses `bootctl` to validate and select the new entry.

### 3.3 Secure Boot and unified kernel images

Signing follows the active mkinitcpio presets independently of the kernel selection. When the wizard runs `mkinitcpio -P` with Secure Boot enabled, it checks every active UKI output, including mainline, LTS, Zen and fallback images. The initial `-p linux-lts` build covers only that preset. Routine rebuilds leave the boot default alone.

The wizard checks destinations before editing the kernel command line and before rebuilding, even with Secure Boot disabled. It reads literal preset assignments without executing them. UKIs must sit directly under `EFI/Linux` on a partition reported by `bootctl --print-boot-path` or `bootctl --print-esp-path`. If two outputs share a path, even with different capitalization, or the wizard cannot determine the outputs safely, it stops the automatic rebuild. Check for computed paths, redirected directories and unsupported preset options.

With Secure Boot enabled, configure `sbctl` before building UKIs. A conventional initramfs needs no UKI signature.

For Secure Boot builds with UKIs, the wizard backs up existing UKIs and accompanying initramfs images under `/var/tmp/genoa-<filename>.<random>`, rebuilds, checks each UKI type, then signs and verifies each UKI with `sbctl` without adding database entries. Conventional images must be `.img` files directly in `/boot` or a discovered boot partition root. On a build, signing or verification error it attempts to restore the previous images and remove newly created outputs. A power loss can interrupt recovery. **If the rebuild fails, verify the boot images before rebooting.** If an image cannot be restored, the wizard stops automatic recovery and reports the retained backup path. During a systemd hook migration, a failed preflight or a successful image rollback requires only restoring the source configuration. The wizard retries a failed conventional build once with the original configuration.

Arch's sbctl package supplies a mkinitcpio post-hook for newly built images and a Pacman hook for registered files. The wizard removes a stock `99-genoa-sign-uki.hook` only when both packaged hooks are present and unmasked. It preserves local edits and overrides. If you manage your own signing hooks, verify that they cover future rebuilds. The wizard does not enroll new paths in sbctl's database. Manual builds and Pacman transactions run outside the wizard's backup and verification steps.

## 4. Install graphics drivers for the detected hardware

The wizard inspects PCI display devices. Apply only the branch that matches your machine:

- **Intel:** No additional GPU package is installed; the common package set supplies the Intel media and Vulkan packages.
- **AMD:** Install `vulkan-radeon`, `libva-mesa-driver`, and `xf86-video-amdgpu`.
- **Modern NVIDIA:** For mainline, install `nvidia-open`, `nvidia-utils`, `nvidia-prime`, `nvidia-settings`, and `libva-nvidia-driver`. For LTS, install those plus `nvidia-open-lts` so both installed kernels have a driver.
- **NVIDIA Turing (GTX 16xx / RTX 20xx):** The wizard asks for explicit approval before enabling multilib, preparing its pinned Yay revision, removing conflicting official NVIDIA packages, installing the selected kernel and headers, and installing legacy driver packages from the AUR. Do not substitute an unpinned Yay install. Follow the exact guarded path in `sysScripts/install-wizard/src/graphics.rs` and `sysScripts/install-wizard/src/update.rs`.

For NVIDIA, the wizard writes `options nvidia NVreg_EnableGpuFirmware=1 NVreg_DynamicPowerManagement=0x02 NVreg_EnableS0ixPowerManagement=1` for modern cards or the same line with `NVreg_EnableGpuFirmware=0` for Turing, plus `options nvidia_drm modeset=1 fbdev=1`, in `/etc/modprobe.d/nvidia.conf`. It writes `SUBSYSTEM=="pci", ATTR{vendor}=="0x10de", ATTR{power/control}="auto"` to `/etc/udev/rules.d/90-nvidia-pm.rules`.

On modern NVIDIA systems, the wizard adds missing `nvidia`, `nvidia_modeset`, and `nvidia_drm` entries to a single, literal, one-line `MODULES=(...)` array in `/etc/mkinitcpio.conf`. It preserves existing entries, including `nvidia_uvm`. If the array is missing, spans multiple lines, or uses unsupported syntax, the wizard warns and continues without editing it. Check those three modules manually if you see this warning.

On a confirmed UKI command line, the wizard preserves existing kernel options while adding missing `nvidia-drm.modeset=1` and `nvidia.NVreg_PreserveVideoMemoryAllocations=1` parameters. It enables available NVIDIA suspend, hibernate and resume units independently of the bootloader.

During upgrades, the wizard removes `/etc/modprobe.d/99-nvidia-uvm-blacklist.conf` only if it is a regular file containing just `blacklist nvidia_uvm` apart from surrounding whitespace.

Before changing any of these NVIDIA boot files or removing the old blacklist, the wizard creates an empty `/etc/genoa/migrations/nvidia-initramfs.pending` file. It clears that marker only after `mkinitcpio -P` and all required UKI signing and verification steps succeed. If setup stops partway through, the next NVIDIA configuration pass checks the files again, finishes any remaining changes, and rebuilds even if the files already match. With no changes and no pending marker, it skips the rebuild.

The wizard creates `/usr/local/bin/sway-hybrid` from the detected iGPU. On one specifically matched Dell Pro Max 16 hardware pair, it also writes the iGPU render-device marker used by the Niri launcher.

When the wizard detects AMD or NVIDIA hardware in a graphical session, it saves a driver checkpoint at `~/.cache/rust_installer_drivers_done`, offers to reboot, and exits so the kernel modules can load safely. The next wizard run sees the checkpoint and continues past driver installation. After installing a missing Turing driver, the wizard rebuilds the initramfs and requests a reboot. If you are following this guide manually, reboot after driver and initramfs changes before proceeding with the desktop session setup.

After a Turing approval, the AUR package set is `nvidia-580xx-dkms`, `nvidia-580xx-utils`, `nvidia-580xx-settings`, and `libva-nvidia-driver`; it also attempts to install `lib32-nvidia-580xx-utils`. The installer enables the multilib repository and removes installed conflicting official NVIDIA packages before installing these packages. If Yay is not already installed, its installer initializes a temporary checkout of `https://aur.archlinux.org/yay.git`, fetches commit `cb43f84828ab4f9700f7c6f9c6d7a923d4cfaff0`, verifies that exact commit, and runs `makepkg --syncdeps --install --noconfirm` as the normal user after a separate confirmation. AUR build files run as your user; inspect the pinned revision before choosing to build it.

## 5. Install Genoa's package set

After the driver branch, the wizard reads required package names from `pkglist.txt`, adds names in `~/.config/genoa/pkglist.local`, removes duplicates, and skips packages already listed in `/etc/pacman.conf` under `IgnorePkg`. It installs missing packages through Pacman. The block below is generated from `pkglist.txt`; keep the marker comments intact when editing this file.

<!-- PKGLIST:START -->
```bash
sudo pacman -S --needed --noconfirm \
  base-devel git go rustup openssl pkgconf glibc wget curl jq \
  man-db man-pages unzip tree pciutils pacman-contrib bolt upower tlp bluez \
  bluez-utils blueman brightnessctl udiskie fwupd util-linux intel-media-driver libva-utils vulkan-intel sway \
  niri gnome swayidle xdg-user-dirs-gtk xdg-utils greetd greetd-tuigreet xwayland-satellite qt5-wayland qt6-wayland \
  polkit-gnome geoclue xdg-desktop-portal-gnome xdg-desktop-portal-wlr xdg-desktop-portal-gtk wl-clipboard cliphist pipewire pipewire-pulse pipewire-alsa \
  pipewire-jack pavucontrol sof-firmware playerctl mpv-mpris gvfs gvfs-mtp gvfs-smb gvfs-gphoto2 file-roller \
  gnome-disk-utility ufw timeshift seahorse gnome-keyring waybar wofi rofi awww swaybg \
  grim slurp mako papirus-icon-theme gnome-themes-extra adwaita-icon-theme ttf-jetbrains-mono-nerd ttf-fira-code ttf-jetbrains-mono noto-fonts \
  noto-fonts-emoji otf-font-awesome zsh starship ghostty tmux fzf ripgrep bat btop \
  fastfetch neovim librewolf networkmanager network-manager-applet discord tigervnc mpv gparted simple-scan \
  gnome-calculator cups system-config-printer cups-pdf avahi nss-mdns zsh-autosuggestions zsh-syntax-highlighting dnscrypt-proxy wireplumber \
  tree-sitter tree-sitter-cli luarocks lazygit fd python-pynvim tectonic nodejs npm
```
<!-- PKGLIST:END -->

If `jack2` is already installed, install `pipewire-jack` in its own transaction with `sudo pacman -S --needed --noconfirm --ask=4 pipewire-jack`; Pacman will replace the conflicting `jack2` package. Then omit `pipewire-jack` from the generated package transaction. If you maintain an `IgnorePkg` list or a local package list, review those before continuing. Add local package names and omit intentionally ignored packages to match the wizard's effective list.

## 6. Configure DNS, printing, and boot output

These system changes happen after package synchronization and before the Rust build:

1. **DNS proxy:** Set the top-level `server_names` in `/etc/dnscrypt-proxy/dnscrypt-proxy.toml` to `['cloudflare']`, set `listen_addresses` to `['127.0.0.1:53', '[::1]:53']`, then enable and start `dnscrypt-proxy.service`. Disable and remove the retired `cloudflared-dns` unit if present, then reload systemd.
2. **Printing and mDNS:** Ensure `nss-mdns` is installed. Add `mdns_minimal [NOTFOUND=return]` to the `hosts:` line in `/etc/nsswitch.conf`, before `resolve` or `dns` when either is present. Enable and start `cups.service` and `avahi-daemon.service`.
3. **Quiet boot** applies to the shared UKI command line described in section 3.1. Add `quiet` and, if no `loglevel=` is already set, `loglevel=3`. The wizard rebuilds when the source changes or when it confirms the machine booted one of those UKIs without `quiet`. After a successful rebuild, the wizard saves the command line’s SHA-256 digest in `/run/genoa-quiet-boot.sha256` so another refresh before reboot skips the same repair. The record expires at reboot.

## 7. Install the pinned sidebar dependency

Before building Rust tools, the wizard checks whether `clepsydre-git >= r.head-2` is installed. If it is missing, it downloads the pinned package over HTTPS, verifies its SHA-256 checksum, installs it with Pacman, then removes the downloaded package and checksum:

```text
Package: clepsydre-git-r.head-2-x86_64.pkg.tar.zst
SHA-256: 3676fbf63c049f0989486ac586c803907682d2cd5f7141c93ce5a81e2d4fec4f
```

The release URL and checksum are defined in `sysScripts/install-wizard/src/update.rs`. Install this dependency before compiling `sysScripts/sidebar`.

```bash
mkdir -p "$HOME/.cache/genoa"
cd "$HOME/.cache/genoa"
curl --fail --location --retry 3 --retry-delay 2 --proto '=https' --tlsv1.2 --output clepsydre-git-r.head-2-x86_64.pkg.tar.zst https://github.com/genoa-linux/Genoa/releases/download/v0.2.0/clepsydre-git-r.head-2-x86_64.pkg.tar.zst
printf '%s  %s\n' 3676fbf63c049f0989486ac586c803907682d2cd5f7141c93ce5a81e2d4fec4f "$HOME/.cache/genoa/clepsydre-git-r.head-2-x86_64.pkg.tar.zst" > clepsydre-git-r.head-2-x86_64.pkg.tar.zst.sha256
sha256sum --check clepsydre-git-r.head-2-x86_64.pkg.tar.zst.sha256
sudo pacman -U --needed --noconfirm "$HOME/.cache/genoa/clepsydre-git-r.head-2-x86_64.pkg.tar.zst"
rm clepsydre-git-r.head-2-x86_64.pkg.tar.zst clepsydre-git-r.head-2-x86_64.pkg.tar.zst.sha256
```

## 8. Build and install Genoa's Rust tools

The wizard sets Rust stable, then runs `cargo build --release` in every immediate `sysScripts/*` directory that contains a `Cargo.toml`. It uses Cargo metadata to find each crate's binary targets and copies the resulting executables into `~/.cargo/bin`. The following loop follows that process:

```bash
set -e
mkdir -p "$HOME/.cargo/bin"
for crate_dir in sysScripts/*; do
  [ -f "$crate_dir/Cargo.toml" ] || continue
  (
    cd "$crate_dir"
    cargo build --release
    while IFS= read -r binary; do
      [ -x "target/release/$binary" ] || continue
      install -m 755 "target/release/$binary" "$HOME/.cargo/bin/$binary"
    done < <(cargo metadata --no-deps --format-version 1 | jq -r '.packages[].targets[] | select(.kind | index("bin")) | .name')
  )
done
```

Stop if a crate fails to build. Some later steps require specific binaries from `genoa-settings`, `genoa-lock`, and `cloudflare-toggle`.

### 8.1 Install root-owned security helpers

The wizard copies these built files with root ownership and mode `755`; do not leave privileged helpers in the user-writable Cargo directory:

| Built source | Install destination |
| --- | --- |
| `sysScripts/cloudflare-toggle/target/release/cf-toggle-helper` | `/usr/libexec/genoa/cf-toggle-helper` |
| `sysScripts/genoa-lock/target/release/genoa-lock` | `/usr/local/bin/genoa-lock` |
| `sysScripts/genoa-lock/target/release/genoa-idle-suspend` | `/usr/local/bin/genoa-idle-suspend` |
| `sysScripts/genoa-lock/target/release/genoa-lock-pam` | `/usr/local/lib/genoa/genoa-lock-pam` |

Install the Polkit action as root with mode `644`:

```bash
sudo install -d -o root -g root /usr/libexec/genoa /usr/share/polkit-1/actions
sudo install -m 755 sysScripts/cloudflare-toggle/target/release/cf-toggle-helper /usr/libexec/genoa/cf-toggle-helper
sudo install -m 644 sysScripts/cloudflare-toggle/io.github.genoa.cloudflare-toggle.policy /usr/share/polkit-1/actions/io.github.genoa.cloudflare-toggle.policy

sudo install -d -o root -g root /usr/local/bin /usr/local/lib/genoa /etc/pam.d
sudo install -m 755 sysScripts/genoa-lock/target/release/genoa-lock /usr/local/bin/genoa-lock
sudo install -m 755 sysScripts/genoa-lock/target/release/genoa-idle-suspend /usr/local/bin/genoa-idle-suspend
sudo install -m 755 sysScripts/genoa-lock/target/release/genoa-lock-pam /usr/local/lib/genoa/genoa-lock-pam
printf '%s\n' 'auth include system-local-login' | sudo install -m 644 /dev/stdin /etc/pam.d/genoa-lock
```

## 9. Deploy the user configuration

The fresh-install wizard creates `~/.config/genoa` as a private directory, then creates these symlinks from the repository into your home directory. If a destination already exists, the wizard preserves it by moving it to a unique backup before linking.

| Repository source | Home destination | Method |
| --- | --- | --- |
| `.tmux.conf` | `~/.tmux.conf` | Symlink |
| `.profile` | `~/.profile` | Symlink |
| `.zshrc` | `~/.zshrc` | Symlink |
| `.config/waybar` | `~/.config/waybar` | Symlink |
| `.config/sway` | `~/.config/sway` | Symlink |
| `.config/niri` | `~/.config/niri` | Symlink |
| `.config/rofi` | `~/.config/rofi` | Symlink |
| `.config/ghostty` | `~/.config/ghostty` | Symlink |
| `.config/fastfetch` | `~/.config/fastfetch` | Symlink |
| `.config/gtk-3.0` | `~/.config/gtk-3.0` | Symlink |
| `.config/gtk-4.0` | `~/.config/gtk-4.0` | Symlink |
| `.config/environment.d` | `~/.config/environment.d` | Symlink |
| `.config/mako` | `~/.config/mako` | Symlink |
| `.config/xdg-desktop-portal` | `~/.config/xdg-desktop-portal` | Symlink |
| `sysScripts/genoa-settings/data/idle-inhibit.zsh` | `~/.config/genoa/idle-inhibit.zsh` | Symlink |
| `sysScripts/genoa-settings/data/io.github.genoa.Settings.desktop` | `~/.local/share/applications/io.github.genoa.Settings.desktop` | Symlink |

The Neovim configuration is linked only when `~/.config/nvim` does not already exist. Existing Neovim settings are kept. Copy files from `~/.config/nvim` in the repository only if you choose to adopt Genoa's setup.

Copy files from `wallpapers/` into `~/Pictures/Wallpapers` only when a file with that name is not already present. Then run:

```bash
xdg-user-dirs-update
```

For Waybar, copy `~/.config/waybar/swayConfig.jsonc.template` to `swayConfig.jsonc` and `niriConfig.jsonc.template` to `niriConfig.jsonc` only if each destination is missing. The wizard also updates only its recognized legacy Genoa lock/suspend commands in `~/.config/waybar/ModulesCustom`; leave all other module commands as they are.

## 10. Configure system services and session startup

Complete these remaining integration steps. They cover the system and session setup after the package build:

1. **System services:** Enable `bluetooth.service` and `paccache.timer`. Start the timer immediately. GeoClue and Bolt use D-Bus activation. Create `~/.config/environment.d/99-cargo-path.conf` with `PATH=$HOME/.cargo/bin:$PATH`. Set `KillUserProcesses=yes` in `/etc/systemd/logind.conf`, change the user's shell to `/usr/bin/zsh`, and clone Tmux Plugin Manager into `~/.tmux/plugins/tpm` if it is absent.
2. **TLP:** Copy the repository's `tlp.conf` to `/etc/tlp.conf`. If the file changed, enable and restart `tlp.service`.
3. **Greetd sessions:** Install `scripts/session-launch.sh` as root-owned `/usr/local/bin/genoa-proxy` with mode `755`. Copy available Niri, Sway, and GNOME session desktop files into `/etc/greetd/genoa-sessions` as `10-niri.desktop`, `20-sway.desktop`, and `40-gnome.desktop`; set their display names to `1. Niri`, `2. Sway (Battery)`, and `3. Gnome`. Set each `Exec=` to `/usr/local/bin/genoa-proxy` followed by its original session file path. When NVIDIA is detected, the Sway entry uses `/usr/local/bin/sway-hybrid`. Configure `/etc/greetd/config.toml` to launch `tuigreet --time --remember --sessions /etc/greetd/genoa-sessions` as `greeter`, disable GDM/SDDM/LightDM if present, then enable `greetd.service`.

The full fresh-install path also removes the two GNOME Classic session files when present and removes old `NoExtract = usr/share/wayland-sessions/` rules from `/etc/pacman.conf`. Leave other Pacman configuration lines unchanged.

Install both compositor idle unit files from `sysScripts/idle-manager/` into `~/.config/systemd/user/` as `genoa-niri-idle.service` and `genoa-sway-idle.service`, then run `systemctl --user daemon-reload`. If a unit already exists and has local edits without Genoa's managed marker, leave it in place and inspect it manually; the wizard preserves such a unit. Render the managed compositor snippets with:

```bash
~/.cargo/bin/genoa-settings --render-managed-config
```

The managed snippets are `~/.config/genoa/niri-managed.kdl` and `~/.config/genoa/sway-managed.conf`. The repository compositor configs include these files and use them for Genoa startup and lock integration. Keep both idle service files installed; Genoa Settings selects the service for the active compositor.

After the root-owned Genoa Lock is installed, replace Genoa's exact legacy gtklock commands in Sway/Niri configs and idle service commands with `/usr/local/bin/genoa-lock`. Remove the `gtklock` and `gtklock-runshell-module` packages only after no active config still refers to gtklock; if a custom config still has an active reference, keep those packages until you migrate it. Remove the retired `sysScripts/sidebar/build.rs` and `sysScripts/sidebar/src/calendar_query.c` sources before rebuilding the sidebar.

## 11. Finish user-facing defaults and private configuration

Perform the remaining fresh-install setup:

- Create `~/.config/rust-dotfiles/config.toml` from `.config/rust-dotfiles/config.toml.template` if it does not exist. Keep the directory and file private. Set `[repo].root` to the absolute path of this checkout.
- In `/etc/geoclue/geoclue.conf`, set the `[wifi]` section to `enable = true` and `url = https://api.beacondb.net/v1/geolocate` unless a valid Google Geolocation URL is already present. Preserve the disabled state when that valid URL has `enable = false`. When the standard Sway or Niri startup config has a date/time agent command and no active Geoclue agent command, add `/usr/lib/geoclue-2.0/demos/agent` immediately after the date/time command. If `gsettings` is available, enable automatic timezone and location:

  ```bash
  gsettings set org.gnome.desktop.datetime automatic-timezone true
  gsettings set org.gnome.system.location enabled true
  ```

- Set LibreWolf and GNOME Papers as the default browser and PDF viewer:

  ```bash
  xdg-mime default librewolf.desktop text/html
  xdg-mime default librewolf.desktop x-scheme-handler/http
  xdg-mime default librewolf.desktop x-scheme-handler/https
  xdg-settings set default-web-browser librewolf.desktop
  xdg-mime default org.gnome.Papers.desktop application/pdf
  xdg-mime default org.gnome.Papers.desktop application/x-pdf
  ```

  Write the following LibreWolf defaults to `~/.librewolf/librewolf.overrides.cfg`:

  ```js
  defaultPref("network.captive-portal-service.enabled", true);
  defaultPref("privacy.resistFingerprinting.letterboxing", false);
  defaultPref("privacy.resistFingerprinting", false);
  defaultPref("webgl.disabled", false);
  defaultPref("privacy.clearOnShutdown.history", false);
  defaultPref("privacy.clearOnShutdown.cookies", false);
  ```
- Create `~/Pictures/Wallpapers` if it does not exist.
- Run Tmux Plugin Manager's `install_plugins` script if available. If Genoa's Neovim config was linked, run `nvim --headless '+Lazy! sync' +qa`, install Rust Analyzer and Clippy with rustup, then run `nvim --headless '+TSInstall css latex norg scss svelte typst vue' +qa`.
- Create or update the battery user service at `~/.config/systemd/user/battery-daemon.service`, using `sysScripts/battery-daemon/battery-daemon.service`; reload the user systemd manager and enable/start `battery-daemon.service`. Set `PercentageAction=5.0` and `CriticalPowerAction=PowerOff` in `/etc/UPower/UPower.conf`, then restart `upower.service`.

  ```bash
  mkdir -p "$HOME/.config/systemd/user"
  cp sysScripts/battery-daemon/battery-daemon.service "$HOME/.config/systemd/user/"
  systemctl --user daemon-reload
  systemctl --user enable --now battery-daemon.service
  ```

The wizard writes its central config with private permissions. If `~/.config/waybar-finance/config.json` already exists, it removes the retired `api_key` field and repairs private file permissions while keeping the rest of the user's configuration. It also creates private Genoa state directories, leaves existing personal configs alone where noted, and only copies wallpaper or Waybar template files that are missing.

## 12. Verify the installation

Check the base system services and user services:

```bash
sudo systemctl --no-pager status dnscrypt-proxy.service cups.service avahi-daemon.service greetd.service
systemctl --user --no-pager status battery-daemon.service
systemctl --user --no-pager status genoa-niri-idle.service
# For a Sway session, check genoa-sway-idle.service instead.
```

Check that the Rust tools and root-owned helpers are in place:

```bash
command -v genoa-settings genoa-lock genoa-idle
sudo test -x /usr/libexec/genoa/cf-toggle-helper
sudo test -f /usr/share/polkit-1/actions/io.github.genoa.cloudflare-toggle.policy
sudo test -f /etc/pam.d/genoa-lock
```

If a service or command is missing, return to the corresponding step and compare your files with the referenced source under `sysScripts/install-wizard/`. Reboot after kernel, initramfs, or graphics driver changes before evaluating the desktop session.
