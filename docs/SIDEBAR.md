# Sidebar

The sidebar is Genoa's small GTK4 layer-shell control panel for Niri and Sway.
It is designed as a quick control surface, not a replacement desktop shell:
it opens on demand and normally closes after it loses focus.

## What it provides

- Session actions: idle inhibition, lock, lock then suspend, logout, reboot,
  and power off.
- System actions: updates, airplane mode, DNS proxy control, audio mute,
  wallpaper selection, radio, and the keybind launcher.
- Brightness and PipeWire volume controls, including state refreshes after
  hardware-key changes.
- A `playerctl` media card when an MPRIS player is available.
- A one-time system-information card (kernel, shell, session, package count,
  and uptime).
- A calendar backed by Evolution Data Server through the packaged Clepsydre
  bindings.
- A compact Yahoo Finance watchlist. Clicking it opens the full terminal UI.

The lock actions call Genoa Lock. A request to lock then suspend waits for the
Wayland session lock before suspend is allowed. Genoa Lock owns the per-session
instance guard, so an idle, hotkey, or sidebar request cannot fight another
locker for keyboard focus.

## Launching it

The normal launcher is `~/Genoa/sidebar-toggle`. It starts
`~/.cargo/bin/sidebar` when none is running and closes the existing sidebar
when one is open. Add that launcher to a personal keybinding or panel action;
Genoa deliberately does not require Waybar for the sidebar.

Genoa Settings manages only its adopted Niri/Sway snippets. If a user keeps a
fully manual compositor configuration, that configuration remains responsible
for choosing a sidebar binding or launcher.

## Runtime dependencies

The installer supplies the usual dependencies. For manual debugging, these are
the relevant local tools:

- `playerctl` for the media card
- `brightnessctl` for brightness
- `wpctl` for volume and mute
- `gnome-calendar` for opening calendar events
- `cf-status` and `cf-toggle` for DNS status and control
- `update-check` and `updater` for update status and launch
- `waybar-finance` for the finance row and terminal finance UI
- `kb-launcher` and `radio-menu` for their action buttons

The sidebar's calendar support also needs the packaged `clepsydre-git`
dependency. The installer retrieves a known package, verifies its checksum, and
installs it with Pacman before building the sidebar. Developers should use the
installer refresh path instead of copying a release URL from an old document.

## Building for development

From the repository root:

```bash
cargo build --release --manifest-path sysScripts/sidebar/Cargo.toml
cargo install --path sysScripts/sidebar
```

The normal updater rebuilds managed Genoa tools from a verified release. A
manual build is for testing source changes in the current user account.

## Diagnostics and privacy

The watchlist requests quotes from Yahoo. Radio searches go to Radio Browser.
Switching off the encrypted DNS proxy selects direct Cloudflare DNS. See
[privacy and data use](THREAT_MODEL.md#privacy-and-data-use) for details.

When a sidebar command fails, the sidebar may record a short, bounded
diagnostic line in:

```text
$XDG_RUNTIME_DIR/genoa/sidebar-telemetry.log
```

The directory and file must be owned by the active user and private; the code
refuses symlinks and never falls back to `/tmp`. The log rotates at 64 KiB and
records an argument count rather than command arguments, so secrets passed to a
tool are not copied into telemetry.

For a missing control, first confirm that its corresponding system tool or
Genoa binary is installed. For calendar issues, confirm that Evolution Data
Server is running for the desktop session and that a calendar account is
available.
