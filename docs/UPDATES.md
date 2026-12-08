# Updates, packages, and firmware

Genoa uses **Pacman by default**. A normal install does not install Yay, build
from the AUR, or make the AUR part of the update path.

## What `sys-update` does

`sys-update` is the normal update entry point. It performs these steps in
order:

1. Retires one known-broken, obsolete GTKLock runshell package when it is
   present.
2. Updates system packages. It runs `/usr/bin/pacman -Syu` when Yay is not
   installed, and `/usr/bin/yay -Syu` when Yay is already installed. Yay covers
   both official repositories and installed AUR packages.
3. Checks firmware with `fwupdmgr` when that tool is installed. It asks before
   applying firmware only when an update is actually available.
4. Looks for a newer signed `genoa-v*` release. After the user approves it,
   Genoa verifies and stages that release outside the editable checkout,
   rebuilds the managed tools, and refreshes their managed integration.

This means one run maintains the installed Arch packages, any previously
opted-in Yay/AUR packages, the Genoa runtime tools, and firmware awareness.
It does **not** force a release update or firmware installation without asking.

## Pacman first; AUR only by choice

The base package list is made of configured Arch repository packages. Genoa
Settings' **Optional packages** page can search those repositories immediately.
It exposes AUR search only after the user explicitly chooses **Enable AUR
search** and completes the reviewed Yay setup.

That setup displays the Yay source and the full pinned revision before it
builds anything. AUR package installs also identify the package and ask for
confirmation. This matters because an AUR `PKGBUILD` runs as the invoking user
and can later request administrator access for installation.

NVIDIA Turing (GTX 16xx / RTX 20xx) is the narrow exception: its legacy driver
path requires AUR packages. The installer explains that boundary and requires
an explicit confirmation before setting up Yay or changing the driver stack.

## Genoa releases and personal configuration

`~/Genoa` is an editable workspace. The updater does not force-checkout it,
discard its changes, or use its current branch as privileged update input.

Verified Genoa releases are staged below
`~/.local/share/genoa/releases/`; the active release is tracked by
`~/.local/share/genoa/current`. A release must use a signed `genoa-v*` tag
verified by Genoa's pinned release key. On the first release update, the
updater displays the fingerprint and asks before initializing a private Genoa
verification keyring. It does not download a key or alter the user's normal
GPG keyring.

Genoa treats compositor configuration and ordinary dotfile changes as
user-owned. If a managed migration needs manual attention, it should be
recorded in [Required Config Changes](CONFIG_CHANGES.md), rather than silently
overwriting a custom setup.

## Local package additions

`~/.config/genoa/pkglist.local` is still supported for advanced users who want
the installer to ensure extra **Pacman** packages are installed on a refresh.
It is separate from Genoa Settings' optional-package catalogue: the settings
page does not read or rewrite it. Keep one package name per line and use `#`
for comments.

Do not put AUR package names in this file. Use the Optional packages page after
opting into Yay instead.
