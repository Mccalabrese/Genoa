# Genoa threat model

Our goal is a privacy-first Arch workstation that you can maintain without becoming an expert in boot security, package signing or session locking. We want you to be able to replace every keybinding, rewrite your Sway configuration or build a different desktop and still receive security updates.

**An unsandboxed application running as you can often read your files, change your startup commands and use credentials available to your session.** A screen lock protects an unattended desktop. It doesn’t restrict what an application can do while you’re signed in.

**[Report a vulnerability privately](https://github.com/Mccalabrese/Genoa/security/advisories/new)** · [Security policy](../SECURITY.md) · [Installation](INSTALL.md) · [Updates](UPDATES.md)

This document covers Genoa’s installer, updater, desktop tools and managed Niri and Sway integration. It distinguishes the defaults we ship from changes we want to make. Local configuration and the version you installed both matter.

## What we’re protecting

- Your ability to boot, unlock your disk and recover after an interrupted update.
- Your session while you’re away from the keyboard, including through suspend and resume.
- Your credentials, personal files, clipboard, location and other information a desktop handles on your behalf.
- Your ability to decide what runs as you, what runs as root and which parts of your configuration Genoa manages.

## Where trust changes hands

### Installing and updating

**Risk.** Someone changes a download, moves a tag, compromises a dependency or gets an unwanted change into a build that will later request administrator access.

**What Genoa does.** The [verified install](INSTALL.md#verified-installation) checks a signed source tag. The [updater](../sysScripts/updater/src/release.rs) checks the tag signature against a pinned signing fingerprint, stages releases separately from the editable checkout and [asks before installing](../sysScripts/updater/src/main.rs) a different Genoa release. Pacman or Yay may already have updated system packages before that prompt.

**What you still trust.** You rely on the release signer, local account, build environment and configured package sources. The quick install also requires trusting the downloaded bootstrap script. A valid signature can’t tell you whether signed code contains a bug or whether a newer release has been withheld.

Pacman is the default. If Yay is already installed, the updater uses it. Genoa pins the recipe revision used to bootstrap Yay. Individual AUR recipes can change and run code as your user. The [legacy NVIDIA driver path](../sysScripts/install-wizard/src/graphics.rs) asks before using the AUR. The installer also downloads a separate Clepsydre package for the sidebar and checks it against an embedded SHA-256 digest. See [package installation](../sysScripts/install-wizard/src/update.rs) and [optional packages](../sysScripts/package-manager/src/lib.rs).

### Boot and recovery

**Risk.** A valid update leaves the laptop unable to unlock its root filesystem or replaces a signed boot image with one the firmware refuses to start.

**What Genoa does in `genoa-v0.4.6`.** The [LTS kernel installer](https://github.com/Mccalabrese/Genoa/blob/genoa-v0.4.6/sysScripts/install-wizard/src/kernel.rs) checks whether systemd-boot is installed and asks `bootctl` for the boot partition. That check alone doesn’t establish which bootloader started this session. When setting up a unified kernel image (UKI), it builds the LTS image with `mkinitcpio`. If it detects Secure Boot, it calls `sbctl` to sign the image and run verification. It checks that `bootctl` lists the entry before selecting it as the default.

For an existing encrypted root filesystem, the [installer](https://github.com/Mccalabrese/Genoa/blob/genoa-v0.4.6/sysScripts/install-wizard/src/session.rs) can migrate a recognized Archinstall LUKS layout from `encrypt` to `sd-encrypt`. This changes how early boot unlocks the disk.

**Development work targeting 0.4.7.** On `main`, the [boot checks](../sysScripts/install-wizard/src/kernel/inputs.rs) require evidence that systemd-boot started this session, that mkinitcpio is in use and that the GRUB check found no competing configuration. The installer checks output paths before rebuilding images. With Secure Boot enabled, it [signs and verifies the UKIs](../sysScripts/install-wizard/src/kernel/secure_boot.rs) in the managed rebuild.

A conventional fallback image can coexist with a UKI for optional quiet-boot flags. Changing the disk unlock hooks affects every rebuilt image, so the [encrypted-root migration](../sysScripts/install-wizard/src/session.rs) requires UKI-only outputs using a shared command line and a matching running image. See the [boot configuration guide](MANUAL_INSTALL.md#31-check-the-mkinitcpio-configuration). Check your installed release before relying on these safeguards.

**What you still trust.** Boot integrity depends on your firmware, enrolled keys, kernel, boot tools and storage configuration. Genoa doesn’t turn on disk encryption or Secure Boot for you. A successful build and signature check can’t prove the next boot will succeed. Keep recovery material accessible off the machine.

### Locking the session

**Risk.** Someone opens a suspended laptop and reaches the desktop before the locker is ready.

**What Genoa does.** On supported Wayland sessions, [Genoa Lock](../sysScripts/genoa-lock/src/wayland.rs) waits for lock confirmation before its own suspend request. The release locker checks the ownership and permissions of its [PAM authentication helper](../sysScripts/genoa-lock/src/auth.rs). GNOME has its own locking path.

**What you still trust.** Locking depends on the compositor, PAM configuration, graphics stack and whichever component initiates sleep. A custom lid action or suspend shortcut can bypass Genoa’s sequence. A screen lock also leaves applications running under your account.

### Privileged operations and personal configuration

**Risk.** A writable setting changes what a privileged helper executes, or an update silently removes a customization you depend on.

**What Genoa does.** For example, the [DNS toggle](../sysScripts/cloudflare-toggle/src/bin/cf-toggle.rs) requests a fixed action through Polkit and a root-owned helper. The installer has broader powers. It can install packages, change services and write system configuration.

The release updater leaves your Git checkout in place. The [installer](../sysScripts/install-wizard/src/user.rs) can still migrate recognized startup and lock commands in linked files, including files that point into your checkout. Genoa regenerates its managed fragments. Put personal edits in your own config. [Genoa Settings](../sysScripts/genoa-settings/src/config_adoption.rs) offers a preview and backup when adopting or removing a managed include. If you take over manually, check that locking and idle behavior still work after your next login.

## Privacy and data use

| Feature | What happens to your data |
| --- | --- |
| [Location and time zone](../sysScripts/install-wizard/src/user.rs) | Where `gsettings` is available, the installer tries to enable automatic time zones and location access. It records a successful setup so later runs respect subsequent changes. It can configure GeoClue to use BeaconDB for Wi-Fi location. |
| [Weather](../sysScripts/waybar-weather/src/main.rs) | Automatic weather sends coordinates from GeoClue to Open-Meteo for the forecast and Nominatim for the place name. A manual ZIP code goes to Nominatim, then Open-Meteo receives the resulting coordinates. [Genoa Lock](../sysScripts/genoa-lock/src/visual.rs) can show cached weather while the screen is locked. |
| [DNS](../sysScripts/cloudflare-toggle/src/lib.rs) | The [default proxy configuration](../sysScripts/install-wizard/src/session.rs) uses Cloudflare. Turning off the encrypted proxy switches to direct Cloudflare DNS (`1.1.1.1` and `1.0.0.1`). The resolver can see the queries it handles. Applications can use other resolvers. |
| [Finance](../sysScripts/waybar-finance/src/network.rs) | Yahoo receives searches and the ticker symbols requested for quotes and price history. |
| [Radio](../sysScripts/radio-menu/src/main.rs) | Radio Browser receives station searches. Playback connects to the station’s stream, which may use plain HTTP. |
| Clipboard history | The managed [Niri](../sysScripts/genoa-settings/data/niri-managed.kdl) and [Sway](../sysScripts/genoa-settings/data/sway-managed.conf) startup files run `cliphist` for text and images. Copying something else can leave a password or image in local history. |
| Diagnostics | The [sidebar](../sysScripts/sidebar/src/helpers.rs) records command failures in a rotating local log called `sidebar-telemetry.log`. Weather writes a cache and `~/.cache/weather_debug.log`. Review these files for personal data before sharing them. |

These examples cover Genoa integrations. Installed applications, package managers, firmware tools and user extensions have their own network behavior.

## Current limits

Genoa uses Rust for many desktop tools. Safe Rust prevents many memory errors, but the tools also rely on native libraries, foreign function calls, shell scripts and system utilities. Service sandboxing is incomplete. A signed source tag doesn’t establish that builds are reproducible.

We assume the base OS, firmware and administrator are trustworthy. A compromised kernel, malicious firmware, an attacker with root access and global traffic analysis are outside this model. Please report any way Genoa itself makes those outcomes easier.

## Long-term goals

1. **Contain compromised applications.** Start with tools that process network data. Identify which files, devices and session services they need, then restrict access to the rest.
2. **Put privacy controls in Settings.** Give people one place to manage location, clipboard retention, online lookups, diagnostics and lock-screen information. Check that disabling a feature stops its requests.
3. **Make releases easier to verify and recover.** Plan for signing-key loss, audit dependency changes, verify build inputs and work toward reproducible builds. Test interrupted upgrades on encrypted laptops.
4. **Make the desktop replaceable.** Let people remove the sidebar, themes, keybindings and compositor configuration while keeping Genoa’s maintenance and security updates. Document which protections a custom session must supply.

## How to review a change

Ask what untrusted input reaches the code, whose permissions it runs with, what data it stores or sends, and what happens if it stops halfway through. For an update, test a second run and a locally customized setup. For a security claim, link the implementation and a test or hardware result. If the evidence is still missing, describe it as a goal.

See [contributor guidance](CONTRIBUTING.md#security-audits) for testing and reporting.
