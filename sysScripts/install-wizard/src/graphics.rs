use colored::Colorize;
use std::path::Path;

use crate::kernel::KernelFlavor;
use crate::{
    CmdExecutor,
    helpers::regular_file_matches,
    update::{ensure_pinned_yay_for_legacy_nvidia, install_legacy_nvidia_aur_packages},
};

const TURING_IDS: &[&str] = &[
    "0x1e02", "0x1e04", "0x1e07", "0x1e30", // Titan RTX, 2080 Ti, Quadro...
    "0x1f02", "0x1f06", "0x1f08", "0x1f82", // 2070, 2060, 1650 (TU106)...
    "0x2182", "0x2184", "0x2187", "0x2188", // 1660 Ti, 1660, 1650 Super, 1650...
    "0x2191", "0x21d1", // GTX 1650 Mobile variants..."0x1e02", "0x1e04", "0x1e07", "0x1e30",
];

const LEGACY_UVM_BLACKLIST_PATH: &str = "/etc/modprobe.d/99-nvidia-uvm-blacklist.conf";
const LEGACY_UVM_BLACKLIST_CONTENT: &str = "blacklist nvidia_uvm\n";
const NVIDIA_REBUILD_PENDING: &str = "/etc/genoa/migrations/nvidia-initramfs.pending";

// Rose-Hulman's Dell Pro Max 16 fleet: RTX PRO 1000 Blackwell paired with the
// Radeon 840M / 860M iGPU. This is deliberately a pair match, rather than a
// broad "all hybrid laptops" policy: Niri's automatic renderer choice is
// already correct on many other NVIDIA laptops.
const RHIT_DELL_NVIDIA_DEVICE: &str = "0x2db8";
const RHIT_DELL_AMD_DEVICE: &str = "0x1114";

// --- Enums for Hardware Detection ---
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NvidiaArch {
    Modern,
    Turing,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuVendor {
    Unknown,
    Intel,
    Amd,
    Nvidia(NvidiaArch),
}

/// Parses PCI sysfs entries to identify GPU vendor IDs.
/// 10de = NVIDIA, 1002 = AMD, 8086 = Intel.
pub fn detect_gpu(sys: &impl CmdExecutor) -> GpuVendor {
    let Ok(entries) = sys.list_dir_file_names(Path::new("/sys/bus/pci/devices")) else {
        eprintln!("⚠️ Failed to read PCI devices. Defaulting to Unknown");
        return GpuVendor::Unknown;
    };
    let mut gpus = Vec::new();
    let base_dir = Path::new("/sys/bus/pci/devices");
    for entry in entries.into_iter() {
        let path = base_dir.join(&entry);
        let Ok(class_hex) = sys.read_file_to_string(&path.join("class")) else {
            continue;
        };
        let Ok(vendor_hex) = sys.read_file_to_string(&path.join("vendor")) else {
            continue;
        };
        let Ok(device_hex) = sys.read_file_to_string(&path.join("device")) else {
            continue;
        };
        if matches!(class_hex.trim(), "0x030000" | "0x030200" | "0x038000") {
            // VGA controller, 3D controller, or display controller.
            match vendor_hex.trim() {
                "0x10de" => {
                    let dev = device_hex.trim();
                    if TURING_IDS.contains(&dev)
                        || dev.starts_with("0x1e")
                        || dev.starts_with("0x1f")
                        || dev.starts_with("0x21")
                    {
                        gpus.push(GpuVendor::Nvidia(NvidiaArch::Turing));
                    } else {
                        gpus.push(GpuVendor::Nvidia(NvidiaArch::Modern));
                    }
                }
                "0x1002" => gpus.push(GpuVendor::Amd),
                "0x8086" => gpus.push(GpuVendor::Intel),
                _ => continue,
            }
        }
    }
    gpus.into_iter().max().unwrap_or(GpuVendor::Unknown) // If multiple GPUs, we prioritize NVIDIA > AMD > Intel
}

/// Returns the stable iGPU render-node path for the known Dell Pro Max 16
/// hybrid graphics layout. Returning a PCI by-path symlink, rather than a
/// renderD number, keeps the setting valid when DRM node numbering changes.
///
/// This intentionally does not apply to merely any NVIDIA + AMD system. It is
/// a narrowly-scoped workaround for this fleet while Niri selects the NVIDIA
/// card as its default renderer on these machines.
pub fn rhit_dell_pro_max_niri_render_device(sys: &impl CmdExecutor) -> Option<String> {
    let entries = sys
        .list_dir_file_names(Path::new("/sys/bus/pci/devices"))
        .ok()?;
    let base_dir = Path::new("/sys/bus/pci/devices");
    let mut has_rtx_pro_1000 = false;
    let mut amd_igpu_bdf = None;

    for entry in entries {
        let path = base_dir.join(&entry);
        let Ok(vendor) = sys.read_file_to_string(&path.join("vendor")) else {
            continue;
        };
        let Ok(device) = sys.read_file_to_string(&path.join("device")) else {
            continue;
        };
        match (vendor.trim(), device.trim()) {
            ("0x10de", RHIT_DELL_NVIDIA_DEVICE) => has_rtx_pro_1000 = true,
            ("0x1002", RHIT_DELL_AMD_DEVICE) => amd_igpu_bdf = Some(entry),
            _ => {}
        }
    }

    has_rtx_pro_1000.then(|| {
        let bdf = amd_igpu_bdf?;
        Some(format!("/dev/dri/by-path/pci-{}-render", bdf))
    })?
}

/// Writes the opt-in marker consumed by the Niri session launcher. The marker
/// contains only the iGPU's stable render-node path; it does not disable or
/// otherwise restrict the NVIDIA GPU for CUDA or external displays.
pub fn configure_rhit_dell_pro_max_niri(sys: &impl CmdExecutor) -> Result<bool, std::io::Error> {
    let Some(render_device) = rhit_dell_pro_max_niri_render_device(sys) else {
        return Ok(false);
    };

    println!("    🔧 Applying Dell Pro Max 16 Niri iGPU renderer workaround...");
    sys.create_root_dir_all(Path::new("/etc/genoa"))?;
    sys.install_string_to_root_file(
        Path::new("/etc/genoa/niri-render-drm-device"),
        &(render_device + "\n"),
        "644",
    )
}

/// Scans /sys/class/drm to find the integrated GPU (Intel or AMD).
/// Returns a tuple: (Card Path, Vendor Type "intel"|"amd")
pub fn find_igpu(sys: &impl CmdExecutor) -> Option<(String, String)> {
    let Ok(mut entries) = sys.list_dir_file_names(Path::new("/sys/class/drm")) else {
        eprintln!("⚠️ Failed to read /sys/class/drm. Cannot detect iGPU.");
        return None;
    };
    entries.sort();
    let base_dir = Path::new("/sys/class/drm");
    let mut amd_card: Option<String> = None;
    for entry in entries.into_iter() {
        let path = base_dir.join(&entry);
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("card") || name.contains("-") {
            continue;
        } // We only care about card* entries and want to ignore cables
        let vendor_path = path.join("device/vendor");
        let Ok(vendor_hex) = sys.read_file_to_string(&vendor_path) else {
            continue;
        };
        let card_path = format!("/dev/dri/{}", name);
        match vendor_hex.trim() {
            "0x8086" => return Some((card_path, "intel".to_string())),
            "0x1002" => {
                if amd_card.is_none() {
                    amd_card = Some(card_path);
                }
            }
            _ => continue,
        }
    }
    amd_card.map(|card| (card, "amd".to_string()))
}

/// Installs the legacy NVIDIA driver required by Turing cards. This is the
/// one intentional AUR exception in the base installer: it is explicitly
/// approved before either Yay bootstrap or any driver migration begins.
pub fn setup_turing_gpu(
    kernel_flavor: KernelFlavor,
    sys: &impl CmdExecutor,
) -> Result<(), std::io::Error> {
    if !crate::kernel::inputs::manages_boot(sys) {
        eprintln!("   ⚠️  Install the Turing driver and rebuild your boot images manually.");
        return Ok(());
    }
    let pacman_conf = Path::new("/etc/pacman.conf");
    let pac_conf_content = sys.read_file_to_string(pacman_conf)?;
    // An absent legacy driver is a normal fresh-install state, not an error.
    // Keep the presence check quiet so the user only sees actual failures.
    let drivers_installed = sys.is_package_installed("nvidia-580xx-dkms");
    let is_legacy_nvidia = pac_conf_content.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with('#')
            && trimmed.starts_with("IgnorePkg")
            && (trimmed.contains("nvidia") || trimmed.contains("nvidia-dkms"))
    });
    let needs_legacy_driver = is_legacy_nvidia || !drivers_installed;
    if needs_legacy_driver {
        let approved = inquire::Confirm::new(
            "⚠️  NVIDIA Turing requires optional AUR drivers. Genoa will build a pinned Yay revision if needed, rebuild your driver stack, and reboot. Continue?",
        )
        .with_default(false)
        .prompt()
        .unwrap_or(false);
        if !approved {
            return Err(std::io::Error::other(
                "Legacy NVIDIA setup was cancelled before any driver packages were changed",
            ));
        }
        ensure_pinned_yay_for_legacy_nvidia()?;
    }
    let mut inside_multilib = false;
    let mut lines: Vec<String> = pac_conf_content.lines().map(|s| s.to_string()).collect();
    for line in &mut lines {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#')
            && trimmed.starts_with("IgnorePkg")
            && (trimmed.contains("nvidia") || trimmed.contains("nvidia-dkms"))
        {
            *line = line
                .replace("lib32-nvidia-utils", "")
                .replace("nvidia-settings", "")
                .replace("nvidia-utils", "")
                .replace("nvidia-dkms", "")
                .replace("nvidia", "");
            continue;
        }
        if trimmed.to_lowercase() == "#[multilib]" {
            *line = "[multilib]".to_string();
            inside_multilib = true;
        } else if inside_multilib
            && trimmed.starts_with("#Include")
            && trimmed.contains("mirrorlist")
        {
            *line = "Include = /etc/pacman.d/mirrorlist".to_string();
            inside_multilib = false;
        }
    }
    let modified = sys.install_string_to_root_file(pacman_conf, &lines.join("\n"), "644")?;
    if modified {
        sys.run_cmd("sudo", &["pacman", "-Sy"])?;
    }
    if needs_legacy_driver {
        remove_conflicting_official_nvidia_packages(sys)?;
        let mut kernel_args = vec!["pacman", "-S", "--needed", "--noconfirm"];
        kernel_args.extend(kernel_flavor.kernel_packages());
        sys.run_cmd("sudo", &kernel_args)?; // Ensure the selected kernel and its DKMS headers are installed
    }
    if needs_legacy_driver {
        println!("   👉 Installing legacy NVIDIA drivers from AUR...");
        install_legacy_nvidia_aur_packages()?;
    }
    if needs_legacy_driver {
        crate::kernel::rebuild_all(sys)?; // Regenerate initramfs
        let _ = sys.run_cmd_ignore_err("sudo", &["reboot"]); // Reboot to load new drivers safely
        std::process::exit(0); // In case reboot command fails, we still want to exit to prevent further issues
    }
    Ok(())
}

/// Removes only installed official NVIDIA packages that conflict with the
/// legacy AUR stack.  A fresh install normally has none, so attempting a
/// removal would only create misleading "target not found" output.
fn remove_conflicting_official_nvidia_packages(
    sys: &impl CmdExecutor,
) -> Result<(), std::io::Error> {
    const CONFLICTING_PACKAGES: &[&str] = &[
        "nvidia-dkms",
        "nvidia-utils",
        "nvidia-settings",
        "lib32-nvidia-utils",
        "libxnvctrl",
    ];

    let installed = CONFLICTING_PACKAGES
        .iter()
        .copied()
        .filter(|package| sys.is_package_installed(package))
        .collect::<Vec<_>>();
    if installed.is_empty() {
        return Ok(());
    }

    println!(
        "   👉 Removing conflicting official NVIDIA packages: {}",
        installed.join(", ")
    );
    let mut arguments = vec!["pacman", "-Rdd", "--noconfirm"];
    arguments.extend(installed);
    sys.run_cmd("sudo", &arguments)
}

/// Generates the sway-hybrid wrapper script with DYNAMIC paths.
pub fn create_sway_hybrid_script(sys: &impl CmdExecutor) -> Result<bool, std::io::Error> {
    println!("   🔧 Generating dynamic Sway-Hybrid wrapper...");
    // 1. Find the iGPU
    let script_content = match find_igpu(sys) {
        Some((card_path, vendor)) => {
            println!("      👉 iGPU Found: {} ({})", card_path, vendor);
            let vulkan_driver = if vendor == "amd" {
                "radeon_icd.x86_64.json"
            } else {
                "intel_icd.x86_64.json"
            };
            format!(
                r#"#!/bin/sh
# --- Auto-Generated by Rust Installer ---
# Forces Sway to run on the iGPU ({vendor}) while keeping NVIDIA available for suspend.

# 1. Force OpenGL (Xwayland/X11 apps) to use Mesa
export __GLX_VENDOR_LIBRARY_NAME=mesa

# 2. Force Vulkan to use the iGPU
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/{vulkan}

# 3. Force EGL (Wayland apps) to use Mesa
export __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json

# 4. The Critical Fix: Tell Sway (wlroots) explicitly which card to drive
export WLR_DRM_DEVICES={card}

# Launch Sway
exec sway
"#,
                vendor = vendor,
                vulkan = vulkan_driver,
                card = card_path
            )
        }
        None => {
            println!("   ⚠️  Could not detect iGPU. Leaving kernel defaults.");
            r#"#!/bin/sh
# --- Auto-Generated by Rust Installer ---
# iGPU not detected; do not force a device. Let the kernel choose.

# Launch Sway
exec sway
"#
            .to_string()
        }
    };
    //Idempotency Check: If the file already exists with the same content, skip writing
    let wrapper_path = Path::new("/usr/local/bin/sway-hybrid");
    let modified = sys.install_string_to_root_file(wrapper_path, &script_content, "755")?;
    Ok(modified)
}

/// Finish boot configuration before touching services or the session wrapper.
pub fn apply_nvidia_configs(arch: &NvidiaArch, sys: &impl CmdExecutor) -> std::io::Result<()> {
    println!("    Applying NVIDIA configs for {arch:?} hardware...");
    if crate::kernel::inputs::manages_boot(sys) {
        let plan = plan_nvidia_boot(arch, sys)?;
        rebuild_nvidia_initramfs(sys, plan)?;
    } else {
        eprintln!(
            "   ⚠️  Leaving NVIDIA boot files unchanged. Check your driver and boot images manually."
        );
    }

    if *arch == NvidiaArch::Modern {
        enable_nvidia_sleep_services(sys)?;
    }
    create_sway_hybrid_script(sys)?;
    Ok(())
}

struct BootFileChange {
    path: &'static Path,
    original: Option<String>,
    updated: String,
}

struct NvidiaBootPlan {
    changes: Vec<BootFileChange>,
    retire_blacklist: bool,
}

fn read_optional_config(sys: &impl CmdExecutor, path: &Path) -> std::io::Result<Option<String>> {
    match sys.read_file_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn nvidia_modprobe(turing: bool) -> String {
    // The legacy Turing driver needs GSP firmware disabled during suspend.
    let firmware = if turing { 0 } else { 1 };
    format!(
        "options nvidia NVreg_EnableGpuFirmware={firmware} NVreg_DynamicPowerManagement=0x02 NVreg_EnableS0ixPowerManagement=1\noptions nvidia_drm modeset=1 fbdev=1\n"
    )
}

/// Read all inputs before requesting elevation. A missing mkinitcpio.conf on
/// modern hardware must stop the pass before any of the other files change.
fn plan_nvidia_boot(arch: &NvidiaArch, sys: &impl CmdExecutor) -> std::io::Result<NvidiaBootPlan> {
    let mut changes = Vec::new();
    let modprobe = nvidia_modprobe(*arch == NvidiaArch::Turing);
    let modprobe_path = Path::new("/etc/modprobe.d/nvidia.conf");
    let udev = "SUBSYSTEM==\"pci\", ATTR{vendor}==\"0x10de\", ATTR{power/control}=\"auto\"\n";
    for (path, updated) in [
        (modprobe_path, modprobe),
        (
            Path::new("/etc/udev/rules.d/90-nvidia-pm.rules"),
            udev.to_owned(),
        ),
    ] {
        if sys.is_symlink(path) || (sys.path_exists(path) && !sys.is_regular_file(path)?) {
            eprintln!(
                "   ⚠️  Leaving non-regular NVIDIA configuration {} alone.",
                path.display()
            );
            continue;
        }
        let original = read_optional_config(sys, path)?;
        if let Some(existing) = &original {
            if existing == &updated {
                continue;
            }
            // The only other stock version is the opposite GPU family's GSP policy.
            if path != modprobe_path || *existing != nvidia_modprobe(*arch != NvidiaArch::Turing) {
                eprintln!(
                    "   ⚠️  Keeping your customized {}. Review NVIDIA power settings manually.",
                    path.display()
                );
                continue;
            }
        }
        changes.push(BootFileChange {
            path,
            original,
            updated,
        });
    }

    if *arch == NvidiaArch::Modern {
        let path = Path::new("/etc/mkinitcpio.conf");
        let original = sys.read_file_to_string(path)?;
        let modules = if sys.is_regular_file(path)?
            && crate::session::mkinitcpio_uses_unambiguous_main_config(sys)?
        {
            nvidia_initcpio_config(&original)
        } else {
            ModuleUpdate::UnsupportedLayout
        };
        match modules {
            ModuleUpdate::AlreadyConfigured => {}
            ModuleUpdate::Updated(updated) => changes.push(BootFileChange {
                path,
                original: Some(original),
                updated,
            }),
            ModuleUpdate::UnsupportedLayout => eprintln!(
                "{}",
                "   ⚠️  I couldn't safely edit MODULES in /etc/mkinitcpio.conf, so I left it alone. Check that nvidia, nvidia_modeset and nvidia_drm are included for early KMS.".yellow()
            ),
        }

        let path = Path::new(crate::kernel::inputs::CMDLINE);
        if crate::kernel::inputs::uki_default_images(sys)?.is_empty() {
            eprintln!(
                "   ⚠️  Cannot confirm the kernel command line source. Review NVIDIA parameters manually."
            );
        } else if let Some(original) = read_optional_config(sys, path)?
            && let Some(updated) = nvidia_kernel_cmdline(&original)
        {
            changes.push(BootFileChange {
                path,
                original: Some(original),
                updated,
            });
        }
    }

    let retire_blacklist = regular_file_matches(
        sys,
        Path::new(LEGACY_UVM_BLACKLIST_PATH),
        LEGACY_UVM_BLACKLIST_CONTENT,
    )?;
    Ok(NvidiaBootPlan {
        changes,
        retire_blacklist,
    })
}

/// Only an empty regular file is a Genoa retry marker.
fn nvidia_rebuild_pending(sys: &impl CmdExecutor) -> std::io::Result<bool> {
    check_rebuild_marker(sys, Path::new(NVIDIA_REBUILD_PENDING))
}

fn check_rebuild_marker(sys: &impl CmdExecutor, path: &Path) -> std::io::Result<bool> {
    if sys.is_regular_file(path)? {
        match sys.read_file_to_string(path) {
            Ok(contents) if contents.is_empty() => return Ok(true),
            Err(error) if error.kind() != std::io::ErrorKind::InvalidData => return Err(error),
            _ => {}
        }
    } else if !sys.is_symlink(path) && !sys.path_exists(path) {
        return Ok(false);
    }
    Err(std::io::Error::other(format!(
        "Unexpected NVIDIA rebuild marker at {}. Leaving it untouched.",
        path.display()
    )))
}

fn rebuild_nvidia_initramfs(sys: &impl CmdExecutor, plan: NvidiaBootPlan) -> std::io::Result<()> {
    let pending = Path::new(NVIDIA_REBUILD_PENDING);
    let retry = nvidia_rebuild_pending(sys)?;
    if !retry && plan.changes.is_empty() && !plan.retire_blacklist {
        return Ok(());
    }

    crate::kernel::check_rebuild_destinations(sys)?;

    // Record the rebuild before the first change. Once all inputs match,
    // only the marker tells us that mkinitcpio still needs to run.
    if !retry {
        sys.create_root_dir_all(Path::new("/etc/genoa/migrations"))?;
        // Directory setup may have waited for sudo authentication.
        if !nvidia_rebuild_pending(sys)? {
            sys.install_string_to_root_file(pending, "", "644")?;
        }
    }

    for change in plan.changes {
        // An administrator may have edited the file during the sudo prompt.
        if sys.is_symlink(change.path) || read_optional_config(sys, change.path)? != change.original
        {
            return Err(std::io::Error::other(format!(
                "{} changed during NVIDIA setup. Run the installer again.",
                change.path.display()
            )));
        }
        sys.install_string_to_root_file(change.path, &change.updated, "644")?;
    }

    let blacklist = Path::new(LEGACY_UVM_BLACKLIST_PATH);
    if plan.retire_blacklist
        && regular_file_matches(sys, blacklist, LEGACY_UVM_BLACKLIST_CONTENT)?
        && sys.remove_root_regular_file(blacklist)?
    {
        println!("    🧹 Removed legacy NVIDIA UVM blacklist.");
    }

    println!("    🏗️  Rebuilding Initramfs...");
    crate::kernel::rebuild_all(sys)?;
    if nvidia_rebuild_pending(sys)? {
        sys.remove_root_regular_file(pending)?;
    }
    Ok(())
}

/// Preserve explicit user settings, including values that disable either option.
fn nvidia_kernel_cmdline(content: &str) -> Option<String> {
    crate::kernel_cmdline::append_defaults(
        content,
        &[
            "nvidia-drm.modeset=1",
            "nvidia.NVreg_PreserveVideoMemoryAllocations=1",
        ],
    )
    .unwrap_or_else(|warning| {
        eprintln!("   ⚠️  {warning}");
        None
    })
}

/// Enables NVIDIA's system-sleep hooks when the installed NVIDIA userspace
/// package provides them and they are not already enabled. This does not start
/// the hooks during an ordinary install or refresh.
fn enable_nvidia_sleep_services(sys: &impl CmdExecutor) -> Result<(), std::io::Error> {
    const UNIT_DIRECTORY: &str = "/usr/lib/systemd/system";
    const UNITS: &[&str] = &[
        "nvidia-suspend.service",
        "nvidia-hibernate.service",
        "nvidia-resume.service",
    ];

    let available_units: Vec<&str> = UNITS
        .iter()
        .copied()
        .filter(|unit| sys.path_exists(&Path::new(UNIT_DIRECTORY).join(unit)))
        .filter(|unit| {
            sys.command_output("systemctl", &["is-enabled", "--quiet", unit])
                .is_err()
        })
        .collect();
    if available_units.is_empty() {
        return Ok(());
    }

    let mut arguments = vec!["systemctl", "enable"];
    arguments.extend(available_units);
    sys.run_cmd("sudo", &arguments)
}

#[derive(Debug, PartialEq, Eq)]
enum ModuleUpdate {
    AlreadyConfigured,
    Updated(String),
    UnsupportedLayout,
}

fn nvidia_initcpio_config(content: &str) -> ModuleUpdate {
    let Some(range) = crate::kernel::inputs::initcpio_array(content, "MODULES") else {
        return ModuleUpdate::UnsupportedLayout;
    };
    let closing_paren = range.end;
    let modules = &content[range];

    let mut additions = String::new();
    let mut needs_space = !modules.is_empty() && !modules.ends_with(char::is_whitespace);
    for name in ["nvidia", "nvidia_modeset", "nvidia_drm"] {
        if modules.split_whitespace().any(|existing| existing == name) {
            continue;
        }
        if needs_space {
            additions.push(' ');
        }
        additions.push_str(name);
        needs_space = true;
    }
    if additions.is_empty() {
        return ModuleUpdate::AlreadyConfigured;
    }

    let mut updated = content.to_owned();
    updated.insert_str(closing_paren, &additions);
    ModuleUpdate::Updated(updated)
}

//-------- Unit Tests -------------------
//---------------------------------------
//

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_env::MockEnv;

    fn seed_pci_device(
        env: &MockEnv,
        bdf: &str,
        class_hex: &str,
        vendor_hex: &str,
        device_hex: &str,
    ) {
        env.mock_files.borrow_mut().insert(
            format!("/sys/bus/pci/devices/{}/class", bdf),
            class_hex.to_string(),
        );
        env.mock_files.borrow_mut().insert(
            format!("/sys/bus/pci/devices/{}/vendor", bdf),
            vendor_hex.to_string(),
        );
        env.mock_files.borrow_mut().insert(
            format!("/sys/bus/pci/devices/{}/device", bdf),
            device_hex.to_string(),
        );
    }

    #[test]
    fn test_detect_gpu() {
        let env = MockEnv::default();
        seed_pci_device(&env, "0000:00:02.0", "0x030000", "0x8086", "0x1234"); // Intel iGPU
        let result = detect_gpu(&env);
        assert_eq!(result, GpuVendor::Intel);
        seed_pci_device(&env, "0000:01:00.0", "0x030000", "0x10de", "0x2204"); // NVIDIA dGPU
        let result = detect_gpu(&env);
        assert_eq!(result, GpuVendor::Nvidia(NvidiaArch::Modern));
        seed_pci_device(&env, "0000:01:00.0", "0x030000", "0x10de", "0x1e02"); // Turing dGPU
        let result = detect_gpu(&env);
        assert_eq!(result, GpuVendor::Nvidia(NvidiaArch::Turing));
    }

    #[test]
    fn test_detect_gpu_matrix() {
        let cases = vec![
            // class, vendor, device, expected
            ("0x030000", "0x8086", "0x1234", GpuVendor::Intel),
            ("0x030000", "0x1002", "0x73bf", GpuVendor::Amd),
            (
                "0x030000",
                "0x10de",
                "0x1f06",
                GpuVendor::Nvidia(NvidiaArch::Turing),
            ),
            (
                "0x038000",
                "0x10de",
                "0x2684",
                GpuVendor::Nvidia(NvidiaArch::Modern),
            ),
            (
                "0x030200",
                "0x10de",
                "0x2db8",
                GpuVendor::Nvidia(NvidiaArch::Modern),
            ),
            ("0x020000", "0x10de", "0x2204", GpuVendor::Unknown),
            ("0x030000", "0x1234", "0x5678", GpuVendor::Unknown),
        ];

        for (class_hex, vendor_hex, device_hex, expected) in cases {
            let env = MockEnv::default();
            seed_pci_device(&env, "0000:01:00.0", class_hex, vendor_hex, device_hex);
            assert_eq!(detect_gpu(&env), expected);
        }
    }

    #[test]
    fn test_detect_gpu_priority_prefers_nvidia() {
        let env = MockEnv::default();
        seed_pci_device(&env, "0000:00:02.0", "0x030000", "0x8086", "0x1234");
        seed_pci_device(&env, "0000:03:00.0", "0x030000", "0x1002", "0x73bf");
        seed_pci_device(&env, "0000:01:00.0", "0x030000", "0x10de", "0x2204");

        assert_eq!(detect_gpu(&env), GpuVendor::Nvidia(NvidiaArch::Modern));
    }

    #[test]
    fn test_rhit_dell_pro_max_niri_render_device() {
        let env = MockEnv::default();
        seed_pci_device(&env, "0000:c6:00.0", "0x030200", "0x10de", "0x2db8");
        seed_pci_device(&env, "0000:c7:00.0", "0x038000", "0x1002", "0x1114");

        assert_eq!(
            rhit_dell_pro_max_niri_render_device(&env),
            Some("/dev/dri/by-path/pci-0000:c7:00.0-render".to_string())
        );
    }

    #[test]
    fn dell_detection_skips_pci_entries_missing_either_attribute() {
        let env = MockEnv::default();
        for (slot, attribute) in [("00", "device"), ("01", "vendor")] {
            env.mock_files.borrow_mut().insert(
                format!("/sys/bus/pci/devices/0000:{slot}:00.0/{attribute}"),
                "0x1234".into(),
            );
        }
        seed_pci_device(&env, "0000:c6:00.0", "0x030200", "0x10de", "0x2db8");
        seed_pci_device(&env, "0000:c7:00.0", "0x038000", "0x1002", "0x1114");
        assert_eq!(
            rhit_dell_pro_max_niri_render_device(&env).as_deref(),
            Some("/dev/dri/by-path/pci-0000:c7:00.0-render")
        );
    }

    #[test]
    fn test_rhit_dell_pro_max_niri_workaround_requires_both_gpus() {
        let env = MockEnv::default();
        seed_pci_device(&env, "0000:c7:00.0", "0x038000", "0x1002", "0x1114");

        assert_eq!(rhit_dell_pro_max_niri_render_device(&env), None);
        assert!(!configure_rhit_dell_pro_max_niri(&env).expect("configuration should succeed"));
        assert!(
            !env.mock_files
                .borrow()
                .contains_key("/etc/genoa/niri-render-drm-device")
        );
    }

    #[test]
    fn test_configure_rhit_dell_pro_max_niri_writes_stable_render_path() {
        let env = MockEnv::default();
        seed_pci_device(&env, "0000:c6:00.0", "0x030200", "0x10de", "0x2db8");
        seed_pci_device(&env, "0000:c7:00.0", "0x038000", "0x1002", "0x1114");

        assert!(configure_rhit_dell_pro_max_niri(&env).expect("configuration should succeed"));
        assert_eq!(
            env.mock_files
                .borrow()
                .get("/etc/genoa/niri-render-drm-device"),
            Some(&"/dev/dri/by-path/pci-0000:c7:00.0-render\n".to_string())
        );
    }
    #[test]
    fn test_find_igpu_intel() {
        let env = MockEnv::default();
        // Simulate an Intel iGPU at /dev/dri/card0
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card0/device/vendor".to_string(),
            "0x8086".to_string(),
        );
        let result = find_igpu(&env);
        assert_eq!(
            result,
            Some(("/dev/dri/card0".to_string(), "intel".to_string()))
        );
    }
    #[test]
    fn test_find_igpu_amd() {
        let env = MockEnv::default();
        // Simulate an AMD iGPU at /dev/dri/card0
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card0/device/vendor".to_string(),
            "0x1002".to_string(),
        );
        let result = find_igpu(&env);
        assert_eq!(
            result,
            Some(("/dev/dri/card0".to_string(), "amd".to_string()))
        );
    }
    #[test]
    fn test_find_igpu_none() {
        let env = MockEnv::default();
        // No valid iGPU entries
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card0/device/vendor".to_string(),
            "0x1234".to_string(),
        );
        let result = find_igpu(&env);
        assert_eq!(result, None);
    }

    #[test]
    fn test_find_igpu_ignores_non_card_entries() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card0-DP-1/device/vendor".to_string(),
            "0x8086".to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card1/device/vendor".to_string(),
            "0x1002".to_string(),
        );
        let result = find_igpu(&env);
        assert_eq!(
            result,
            Some(("/dev/dri/card1".to_string(), "amd".to_string()))
        );
    }

    #[test]
    fn test_create_sway_hybrid_script_intel() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/sys/class/drm/card0/device/vendor".to_string(),
            "0x8086".to_string(),
        );
        let modified = create_sway_hybrid_script(&env).expect("script creation failed");
        assert!(modified);

        let binding = env.mock_files.borrow();
        let content = binding
            .get("/usr/local/bin/sway-hybrid")
            .expect("script missing");
        assert!(content.contains("WLR_DRM_DEVICES=/dev/dri/card0"));
        assert!(content.contains("intel_icd.x86_64.json"));
    }

    #[test]
    fn test_create_sway_hybrid_script_no_igpu() {
        let env = MockEnv::default();
        let modified = create_sway_hybrid_script(&env).expect("script creation failed");
        assert!(modified);

        let binding = env.mock_files.borrow();
        let content = binding
            .get("/usr/local/bin/sway-hybrid")
            .expect("script missing");
        assert!(content.contains("iGPU not detected"));
        assert!(!content.contains("WLR_DRM_DEVICES"));
    }
    #[test]
    fn nvidia_modules_are_added_once() {
        let initial = "# MODULES=(i915)\n  MODULES=(i915) # igpu\nHOOKS=(base)\n";
        let ModuleUpdate::Updated(updated) = nvidia_initcpio_config(initial) else {
            panic!("expected a module update");
        };
        assert_eq!(
            updated,
            "# MODULES=(i915)\n  MODULES=(i915 nvidia nvidia_modeset nvidia_drm) # igpu\nHOOKS=(base)\n"
        );
        assert_eq!(
            nvidia_initcpio_config(&updated),
            ModuleUpdate::AlreadyConfigured
        );
        assert_eq!(
            nvidia_initcpio_config("MODULES=()"),
            ModuleUpdate::Updated("MODULES=(nvidia nvidia_modeset nvidia_drm)".into())
        );
    }

    #[test]
    fn existing_modules_and_formatting_survive_refresh() {
        let initial =
            "  MODULES=(amdgpu  nvidia nvidia_modeset nvidia_drm nvidia_uvm) # custom\n\n";
        assert_eq!(
            nvidia_initcpio_config(initial),
            ModuleUpdate::AlreadyConfigured
        );
        assert_eq!(
            nvidia_initcpio_config("MODULES=(nvidia_uvm  amdgpu)"),
            ModuleUpdate::Updated(
                "MODULES=(nvidia_uvm  amdgpu nvidia nvidia_modeset nvidia_drm)".into()
            )
        );
    }

    #[test]
    fn unsupported_modules_are_distinct_from_a_configured_array() {
        for input in [
            "# MODULES=()\nMODULES_DECOMPRESS=no\n",
            "MODULES=\"i915\"",
            "MODULES=(\n  amdgpu\n)\n",
            "MODULES=(${drivers[@]})",
            "MODULES=(i915) && echo custom",
            "MODULES=()\nMODULES=(amdgpu)",
            "MODULES=()\nMODULES+=(amdgpu)",
            "MODULES=()\ndeclare -a MODULES=(amdgpu)",
            "MODULES=()\nsource /etc/other-modules",
            "MODULES=(amdgpu # comment)\n)",
        ] {
            assert_eq!(
                nvidia_initcpio_config(input),
                ModuleUpdate::UnsupportedLayout,
                "{input}"
            );
        }
    }

    #[test]
    fn unsupported_modules_alone_do_not_trigger_writes_or_rebuilds() {
        let env = legacy_nvidia_env();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        env.cmd_log.borrow_mut().clear();
        let custom = "MODULES=(\n  amdgpu\n)\n";
        env.mock_files
            .borrow_mut()
            .insert("/etc/mkinitcpio.conf".into(), custom.into());
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert_eq!(env.mock_files.borrow()["/etc/mkinitcpio.conf"], custom);
        assert!(env.cmd_log.borrow().is_empty());
    }

    fn legacy_nvidia_env() -> MockEnv {
        let env = MockEnv::with_uki();
        env.mock_files.borrow_mut().insert(
            LEGACY_UVM_BLACKLIST_PATH.to_string(),
            LEGACY_UVM_BLACKLIST_CONTENT.to_string(),
        );
        env.mock_files.borrow_mut().insert(
            "/etc/mkinitcpio.conf".to_string(),
            "MODULES=(nvidia nvidia_modeset nvidia_uvm nvidia_drm)\n".to_string(),
        );

        env
    }

    #[test]
    fn duplicate_ukis_stop_driver_setup_before_the_marker_or_any_boot_writes() {
        let env = legacy_nvidia_env();
        let mut files = env.mock_files.borrow_mut();
        files.insert("/etc/kernel/cmdline".into(), "rw\n".into());
        files.insert(
            "/etc/mkinitcpio.d/linux-zen.preset".into(),
            "ALL_kver=/boot/vmlinuz-linux-zen\nPRESETS=(default)\ndefault_uki=/boot/EFI/Linux/ARCH-linux.efi\n".into(),
        );
        let original = files.clone();
        drop(files);

        for arch in [NvidiaArch::Modern, NvidiaArch::Turing] {
            let error = apply_nvidia_configs(&arch, &env).unwrap_err();
            assert!(error.to_string().contains("Multiple presets"));
            assert_eq!(*env.mock_files.borrow(), original);
            assert!(env.cmd_log.borrow().is_empty());
        }
    }

    #[test]
    fn failed_rebuild_retries_once_then_leaves_the_system_alone() {
        for arch in [NvidiaArch::Modern, NvidiaArch::Turing] {
            let env = legacy_nvidia_env();
            let rebuild = ("sudo".into(), vec!["mkinitcpio".into(), "-P".into()]);
            env.failing_commands.borrow_mut().insert(rebuild.clone());

            assert!(apply_nvidia_configs(&arch, &env).is_err());
            assert!(!env.path_exists(Path::new(LEGACY_UVM_BLACKLIST_PATH)));
            assert!(env.path_exists(Path::new(NVIDIA_REBUILD_PENDING)));
            assert_eq!(
                env.mock_files.borrow()["/etc/mkinitcpio.conf"],
                "MODULES=(nvidia nvidia_modeset nvidia_uvm nvidia_drm)\n"
            );

            env.failing_commands.borrow_mut().clear();
            env.cmd_log.borrow_mut().clear();
            apply_nvidia_configs(&arch, &env).unwrap();
            assert_eq!(env.cmd_log.borrow().first(), Some(&rebuild));
            assert!(!env.path_exists(Path::new(NVIDIA_REBUILD_PENDING)));

            env.cmd_log.borrow_mut().clear();
            apply_nvidia_configs(&arch, &env).unwrap();
            assert!(env.cmd_log.borrow().is_empty());
        }
    }

    fn fail_install(env: &MockEnv, path: &str) {
        let args = [
            "install",
            "-m",
            "644",
            "-o",
            "root",
            "-g",
            "root",
            "/tmp/mock_file",
            path,
        ];
        env.failing_commands
            .borrow_mut()
            .insert(("sudo".into(), args.into_iter().map(String::from).collect()));
    }

    #[test]
    fn marker_write_failure_leaves_all_boot_files_untouched() {
        let env = legacy_nvidia_env();
        let original = env.mock_files.borrow().clone();
        fail_install(&env, NVIDIA_REBUILD_PENDING);
        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert_eq!(*env.mock_files.borrow(), original);

        env.failing_commands.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert!(!env.path_exists(Path::new(LEGACY_UVM_BLACKLIST_PATH)));
        assert!(!env.path_exists(Path::new(NVIDIA_REBUILD_PENDING)));
    }

    #[test]
    fn second_write_failure_keeps_marker_without_a_legacy_blacklist() {
        let env = MockEnv::with_conventional_image();
        let udev = "/etc/udev/rules.d/90-nvidia-pm.rules";
        fail_install(&env, udev);
        assert!(apply_nvidia_configs(&NvidiaArch::Turing, &env).is_err());
        assert!(nvidia_rebuild_pending(&env).unwrap());
        assert!(env.path_exists(Path::new("/etc/modprobe.d/nvidia.conf")));
        assert!(!env.path_exists(Path::new(udev)));
        let commands = env.cmd_log.borrow();
        assert_eq!(commands[0].1.last().unwrap(), NVIDIA_REBUILD_PENDING);
        assert!(
            !commands
                .iter()
                .any(|(_, args)| args == &["mkinitcpio", "-P"])
        );
        drop(commands);

        env.failing_commands.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert!(env.path_exists(Path::new(udev)));
        assert!(!nvidia_rebuild_pending(&env).unwrap());
    }

    #[test]
    fn cmdline_only_change_retries_even_when_all_files_already_match() {
        let env = legacy_nvidia_env();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        env.mock_files
            .borrow_mut()
            .insert("/etc/kernel/cmdline".into(), "quiet\n".into());
        env.cmd_log.borrow_mut().clear();
        let rebuild = ("sudo".into(), vec!["mkinitcpio".into(), "-P".into()]);
        env.failing_commands.borrow_mut().insert(rebuild.clone());

        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert!(nvidia_rebuild_pending(&env).unwrap());
        assert_eq!(
            env.cmd_log.borrow()[0].1.last().unwrap(),
            NVIDIA_REBUILD_PENDING
        );
        assert_eq!(
            env.cmd_log.borrow()[1].1.last().unwrap(),
            "/etc/kernel/cmdline"
        );
        assert!(
            plan_nvidia_boot(&NvidiaArch::Modern, &env)
                .unwrap()
                .changes
                .is_empty()
        );

        env.failing_commands.borrow_mut().clear();
        env.cmd_log.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert_eq!(
            env.cmd_log.borrow().as_slice(),
            &[
                rebuild,
                (
                    "sudo".into(),
                    vec![
                        "/usr/bin/rm".into(),
                        "--".into(),
                        NVIDIA_REBUILD_PENDING.into()
                    ]
                ),
            ]
        );
        assert!(!nvidia_rebuild_pending(&env).unwrap());

        env.cmd_log.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn changes_during_elevation_are_not_overwritten() {
        let env = legacy_nvidia_env();
        let path = "/etc/mkinitcpio.conf";
        env.mock_files
            .borrow_mut()
            .insert(path.into(), "MODULES=()\n".into());
        let plan = plan_nvidia_boot(&NvidiaArch::Modern, &env).unwrap();
        let edited = "MODULES=(amdgpu)\n";
        env.mock_files
            .borrow_mut()
            .insert(path.into(), edited.into());
        assert!(rebuild_nvidia_initramfs(&env, plan).is_err());
        assert_eq!(env.mock_files.borrow()[path], edited);
        assert!(nvidia_rebuild_pending(&env).unwrap());

        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert_eq!(
            env.mock_files.borrow()[path],
            "MODULES=(amdgpu nvidia nvidia_modeset nvidia_drm)\n"
        );
        assert!(!nvidia_rebuild_pending(&env).unwrap());
    }

    #[test]
    fn failed_blacklist_removal_keeps_the_rule_and_retries() {
        let env = legacy_nvidia_env();
        // Exercise removal as the only change on an otherwise current machine.
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        env.mock_files.borrow_mut().insert(
            LEGACY_UVM_BLACKLIST_PATH.into(),
            LEGACY_UVM_BLACKLIST_CONTENT.into(),
        );
        env.failing_commands.borrow_mut().insert((
            "sudo".into(),
            vec![
                "/usr/bin/rm".into(),
                "--".into(),
                LEGACY_UVM_BLACKLIST_PATH.into(),
            ],
        ));
        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert!(env.path_exists(Path::new(LEGACY_UVM_BLACKLIST_PATH)));
        assert!(env.path_exists(Path::new(NVIDIA_REBUILD_PENDING)));

        env.failing_commands.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert!(!env.path_exists(Path::new(LEGACY_UVM_BLACKLIST_PATH)));
        assert!(!env.path_exists(Path::new(NVIDIA_REBUILD_PENDING)));
    }

    #[test]
    fn missing_mkinitcpio_config_leaves_the_blacklist_for_a_later_attempt() {
        let env = legacy_nvidia_env();
        env.mock_files.borrow_mut().remove("/etc/mkinitcpio.conf");
        let original = env.mock_files.borrow().clone();
        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert_eq!(*env.mock_files.borrow(), original);
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn customized_blacklist_does_not_trigger_a_rebuild() {
        let env = MockEnv::with_conventional_image();
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        env.cmd_log.borrow_mut().clear();
        let custom = "blacklist nvidia_uvm\n# local policy\n";
        env.mock_files
            .borrow_mut()
            .insert(LEGACY_UVM_BLACKLIST_PATH.into(), custom.into());
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert_eq!(env.mock_files.borrow()[LEGACY_UVM_BLACKLIST_PATH], custom);
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn symlink_marker_stops_setup_before_any_writes() {
        let env = legacy_nvidia_env();
        env.symlink_paths
            .borrow_mut()
            .insert(NVIDIA_REBUILD_PENDING.into(), "/missing/target".into());
        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert!(env.cmd_log.borrow().is_empty());
        assert!(env.is_symlink(Path::new(NVIDIA_REBUILD_PENDING)));
    }

    #[test]
    fn failed_marker_cleanup_leaves_a_retry_for_the_next_pass() {
        let env = MockEnv::with_conventional_image();
        env.failing_commands.borrow_mut().insert((
            "sudo".into(),
            vec![
                "/usr/bin/rm".into(),
                "--".into(),
                NVIDIA_REBUILD_PENDING.into(),
            ],
        ));
        assert!(apply_nvidia_configs(&NvidiaArch::Turing, &env).is_err());
        assert!(nvidia_rebuild_pending(&env).unwrap());

        env.failing_commands.borrow_mut().clear();
        env.cmd_log.borrow_mut().clear();
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert_eq!(env.cmd_log.borrow()[0].1, ["mkinitcpio", "-P"]);
        assert!(!nvidia_rebuild_pending(&env).unwrap());
    }

    #[test]
    fn invalid_utf8_marker_has_the_same_diagnostic_as_other_unexpected_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nvidia-initramfs.pending");
        let sys = crate::live_env::LiveEnv;
        std::fs::write(&path, "custom").unwrap();
        let expected = check_rebuild_marker(&sys, &path).unwrap_err();
        std::fs::write(&path, [0xff]).unwrap();
        let error = check_rebuild_marker(&sys, &path).unwrap_err();
        assert_eq!(error.to_string(), expected.to_string());
        assert!(
            error
                .to_string()
                .contains("Unexpected NVIDIA rebuild marker")
        );
        assert_eq!(std::fs::read(&path).unwrap(), [0xff]);
    }

    #[test]
    fn unexpected_marker_is_preserved_and_stops_cleanup() {
        let env = legacy_nvidia_env();
        env.mock_files
            .borrow_mut()
            .insert(NVIDIA_REBUILD_PENDING.into(), "custom".into());
        assert!(apply_nvidia_configs(&NvidiaArch::Modern, &env).is_err());
        assert!(env.path_exists(Path::new(LEGACY_UVM_BLACKLIST_PATH)));
        assert_eq!(env.mock_files.borrow()[NVIDIA_REBUILD_PENDING], "custom");
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn ignored_nvidia_flags_do_not_hide_missing_active_parameters() {
        let input = "# nvidia-drm.modeset=0\nroot=\"LABEL=Arch Linux\" rw\n# local note\n";
        let updated = nvidia_kernel_cmdline(input).unwrap();
        assert_eq!(
            updated,
            input.replace(
                " rw",
                " rw nvidia-drm.modeset=1 nvidia.NVreg_PreserveVideoMemoryAllocations=1"
            )
        );
        assert!(nvidia_kernel_cmdline(&updated).is_none());
        assert!(nvidia_kernel_cmdline("nvidia_drm.modeset=0\nnvidia-drm.modeset=1").is_none());
        assert!(nvidia_kernel_cmdline("rw\n  # nvidia-drm.modeset=0").is_none());
        assert!(nvidia_kernel_cmdline(r#""nvidia-drm.modeset"="1""#).is_none());
    }

    #[test]
    fn test_kernel_cmdline_adds_modern_nvidia_power_parameters_once() {
        let updated = nvidia_kernel_cmdline("root=UUID=example rw quiet\n").unwrap();
        assert_eq!(
            updated,
            "root=UUID=example rw quiet nvidia-drm.modeset=1 nvidia.NVreg_PreserveVideoMemoryAllocations=1\n"
        );
        assert!(nvidia_kernel_cmdline(&updated).is_none());
    }

    #[test]
    fn test_kernel_cmdline_is_unchanged_when_not_managed() {
        let env = legacy_nvidia_env();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        assert!(!env.path_exists(Path::new("/etc/kernel/cmdline")));
    }

    #[test]
    fn test_kernel_cmdline_preserves_explicit_nvidia_user_settings() {
        let explicit = "quiet nvidia_drm.modeset=0 nvidia.NVreg_PreserveVideoMemoryAllocations=0\n";
        assert!(nvidia_kernel_cmdline(explicit).is_none());
        assert_eq!(
            nvidia_kernel_cmdline("quiet  nvidia_drm.modeset=0\n").unwrap(),
            "quiet  nvidia_drm.modeset=0 nvidia.NVreg_PreserveVideoMemoryAllocations=1\n"
        );
    }

    #[test]
    fn test_enable_nvidia_sleep_services_only_enables_needed_packaged_units() {
        let env = MockEnv::default();
        env.mock_files.borrow_mut().insert(
            "/usr/lib/systemd/system/nvidia-suspend.service".to_string(),
            String::new(),
        );
        env.mock_files.borrow_mut().insert(
            "/usr/lib/systemd/system/nvidia-resume.service".to_string(),
            String::new(),
        );
        env.command_outputs.borrow_mut().insert(
            (
                "systemctl".to_string(),
                vec![
                    "is-enabled".to_string(),
                    "--quiet".to_string(),
                    "nvidia-suspend.service".to_string(),
                ],
            ),
            String::new(),
        );

        enable_nvidia_sleep_services(&env).unwrap();
        assert_eq!(
            env.cmd_log.borrow().as_slice(),
            &[(
                "sudo".to_string(),
                vec![
                    "systemctl".to_string(),
                    "enable".to_string(),
                    "nvidia-resume.service".to_string(),
                ],
            )]
        );
    }

    #[test]
    fn nvidia_preserves_custom_files_and_changes_only_the_stock_gsp_policy() {
        let env = MockEnv::with_conventional_image();
        create_sway_hybrid_script(&env).unwrap();
        env.cmd_log.borrow_mut().clear();
        let options = "/etc/modprobe.d/nvidia.conf";
        let rules = "/etc/udev/rules.d/90-nvidia-pm.rules";
        for path in [options, rules] {
            env.mock_files
                .borrow_mut()
                .insert(path.into(), "# local policy".into());
        }
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
        env.mock_files
            .borrow_mut()
            .insert(options.into(), nvidia_modprobe(false));
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert_eq!(env.mock_files.borrow()[options], nvidia_modprobe(true));
        assert_eq!(env.mock_files.borrow()[rules], "# local policy");
        env.cmd_log.borrow_mut().clear();
        env.symlink_paths
            .borrow_mut()
            .insert(options.into(), "/etc/custom".into());
        env.mock_files
            .borrow_mut()
            .insert(options.into(), nvidia_modprobe(false));
        apply_nvidia_configs(&NvidiaArch::Turing, &env).unwrap();
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn nvidia_skips_ambiguous_cmdline_and_alternative_generators() {
        let mut env = legacy_nvidia_env();
        create_sway_hybrid_script(&env).unwrap();
        env.cmd_log.borrow_mut().clear();
        env.mock_dirs.borrow_mut().insert("/etc/cmdline.d".into());
        env.mock_files.borrow_mut().insert(
            "/etc/cmdline.d/extra.conf".into(),
            "nvidia-drm.modeset=0".into(),
        );
        env.mock_files
            .borrow_mut()
            .insert("/etc/kernel/cmdline".into(), "rw".into());
        assert!(
            !plan_nvidia_boot(&NvidiaArch::Modern, &env)
                .unwrap()
                .changes
                .iter()
                .any(|c| c.path == Path::new("/etc/kernel/cmdline"))
        );
        env.available_commands.insert("dracut".into());
        let original = env.mock_files.borrow().clone();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();
        setup_turing_gpu(KernelFlavor::Mainline, &env).unwrap();
        assert_eq!(*env.mock_files.borrow(), original);
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn unknown_loader_leaves_nvidia_and_initramfs_inputs_alone() {
        let env = legacy_nvidia_env();
        env.mock_files
            .borrow_mut()
            .remove(crate::kernel::inputs::LOADER_INFO);
        create_sway_hybrid_script(&env).unwrap();
        env.cmd_log.borrow_mut().clear();
        let original = env.mock_files.borrow().clone();

        crate::session::migrate_mkinitcpio_to_systemd_initramfs(&env).unwrap();
        setup_turing_gpu(KernelFlavor::Lts, &env).unwrap();
        apply_nvidia_configs(&NvidiaArch::Modern, &env).unwrap();

        assert_eq!(*env.mock_files.borrow(), original);
        assert!(env.cmd_log.borrow().is_empty());
    }

    #[test]
    fn test_setup_turing_gpu_enables_multilib() {
        let mut env = MockEnv::with_systemd_boot();
        env.installed_packages
            .insert("nvidia-580xx-dkms".to_string());
        env.mock_files.borrow_mut().insert(
            "/etc/pacman.conf".to_string(),
            "[options]\nHoldPkg = pacman\n#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n"
                .to_string(),
        );
        let result = setup_turing_gpu(KernelFlavor::Mainline, &env);
        assert!(result.is_ok());
        let binding = env.mock_files.borrow();
        let updated = binding.get("/etc/pacman.conf").unwrap();
        assert!(updated.contains("[multilib]"));
        assert!(updated.contains("Include = /etc/pacman.d/mirrorlist"));

        let log = env.cmd_log.borrow();
        assert!(log.iter().any(|entry| {
            entry.0 == "sudo"
                && entry.1
                    == ["pacman", "-Sy"]
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
        }));
    }

    #[test]
    fn legacy_nvidia_cleanup_only_removes_installed_conflicts() {
        let mut env = MockEnv::default();
        env.installed_packages.insert("nvidia-utils".to_string());
        env.installed_packages.insert("nvidia-settings".to_string());

        remove_conflicting_official_nvidia_packages(&env).unwrap();

        assert_eq!(
            env.cmd_log.borrow().as_slice(),
            &[(
                "sudo".to_string(),
                vec![
                    "pacman".to_string(),
                    "-Rdd".to_string(),
                    "--noconfirm".to_string(),
                    "nvidia-utils".to_string(),
                    "nvidia-settings".to_string(),
                ],
            )]
        );
    }
}
