# Genoa hardware support

Genoa is an Arch Linux environment, not a hardware image for one laptop. Its
installer discovers graphics devices from the running system and builds session
wrappers from that information. It does not assume that an integrated GPU is
Intel, that a NVIDIA GPU has a particular PCI address, or that a render node
will always be `card0`.

That is important context, but it is not a promise that every laptop behaves
the same. Firmware quality, modern standby, display wiring, secure boot, and
NVIDIA runtime power management are all hardware-specific.

## Graphics support

| Hardware | Genoa behavior |
| --- | --- |
| AMD integrated graphics | Installs the normal Mesa/AMDGPU userspace and can use the detected AMD card as the integrated renderer. |
| Intel integrated graphics | Uses the standard Intel/Mesa graphics stack and can use the detected Intel card as the integrated renderer. |
| Modern NVIDIA | Installs Arch's `nvidia-open` stack, configures kernel modesetting and runtime-power support, and enables packaged NVIDIA suspend/resume units when available. This includes current RTX generations where Arch supports the open module. |
| NVIDIA Turing (GTX 16xx / RTX 20xx) | Uses a separate legacy-driver path. Genoa explains the AUR dependency and requires explicit approval before it bootstraps Yay or changes the driver stack. |

On hybrid systems, Genoa keeps an iGPU-focused session for low-power work and
can provide a hybrid session for applications that need the NVIDIA GPU. The
exact compositor renderer is discovered from `/sys/class/drm`; Genoa does not
hardcode an Intel-only render node.

## Known targeted hardware handling

The project contains a narrow renderer workaround for the Dell Pro Max 16
configuration used in Genoa testing: AMD Radeon 840M integrated graphics plus
an NVIDIA RTX PRO 1000 Blackwell GPU. The installer applies it only when both
PCI devices match. It is not a global AMD/NVIDIA rule.

The historic ThinkPad X1 Extreme tuning that appears in older screenshots and
commits is not Genoa's hardware requirement or its current support boundary.

## Suspend and power

Genoa favors the Linux LTS kernel by default and configures NVIDIA's packaged
suspend/resume support when an NVIDIA GPU is present. It cannot correct broken
platform firmware. In particular, s2idle/modern-standby behavior, wake sources,
and external-display resume should be tested on each device.

For NVIDIA-specific details and verification commands, see
[NVIDIA hybrid power management](POWER_MANAGEMENT.md).

## Before installing

1. Start with a current Arch Linux system and working network connection.
2. Read the [manual installation guide](MANUAL_INSTALL.md) and the
   [NVIDIA power guide](POWER_MANAGEMENT.md) when the machine has NVIDIA
   graphics.
3. Keep a bootable recovery medium available for any system-level Linux setup.
4. If you use Secure Boot, encryption, a custom initramfs generator, or custom
   compositor configuration, read installer prompts closely and keep your
   working configuration backed up.

Please report hardware results with the laptop model, kernel version, GPU
device names, compositor, and relevant suspend or graphics logs. That helps
Genoa distinguish reusable support from one-off workarounds.
