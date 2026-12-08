# NVIDIA hybrid power management

Genoa configures NVIDIA runtime power management only when it detects an
NVIDIA GPU. The goal is straightforward: let an NVIDIA dGPU suspend when it
is not needed, while preserving a reliable Wayland session when it is.

This document describes Genoa's current approach. It is not a claim that every
hybrid laptop has the same display wiring, firmware behavior, or suspend
reliability.

## What the installer does

For a modern NVIDIA GPU, Genoa installs the Arch `nvidia-open` stack for the
selected kernel, configures NVIDIA modesetting and runtime power management,
and enables the packaged NVIDIA suspend, hibernate, and resume units when they
exist. On installations that use `/etc/kernel/cmdline`, it also ensures the
NVIDIA modesetting and video-memory-preservation parameters are present before
rebuilding the initramfs.

For a hybrid laptop, Genoa's iGPU-focused session uses the integrated AMD or
Intel graphics device discovered at install time. The hybrid session is for
workloads that need the dGPU.

NVIDIA Turing hardware (GTX 16xx / RTX 20xx) is intentionally separate. It
requires legacy drivers and Genoa asks for explicit approval before it performs
the pinned AUR driver setup. Do not apply modern-NVIDIA guidance to Turing
hardware without reading the installer's prompt and the relevant Arch driver
documentation.

## Why greetd

Some graphical display managers probe every GPU at login and can keep a dGPU
awake unnecessarily. Genoa uses `greetd` so the session launcher can select
the appropriate graphics path without that broad probing behavior.

## Verify runtime state

After a reboot, let the system sit idle with no application deliberately using
the dGPU. These checks are useful starting points:

```bash
sudo nvidia-smi --query-gpu=power.draw --format=csv,noheader
find /sys/bus/pci/devices -path '*10de*' -name runtime_status -exec cat {} \;
systemctl status nvidia-suspend.service nvidia-hibernate.service nvidia-resume.service
```

The exact output depends on the laptop. A dGPU may remain awake because an
external display is wired to it, an application has an active graphics context,
or firmware does not allow a deeper runtime state.

## Important boundaries

- Genoa does not silently rewrite a GRUB configuration. The automatic kernel
  command-line update is limited to the `/etc/kernel/cmdline` layout it can
  validate.
- Kernel, firmware, NVIDIA driver, and compositor updates can all affect power
  and suspend behavior. Re-test after major changes.
- s2idle/modern standby is primarily a firmware and platform concern. Genoa
  can configure the Linux stack around it, but it cannot make a platform with
  broken wake sources behave like reliable S3 suspend.

For the broader hardware model, see [Hardware support](HARDWARE.md).
