//! Fixed optional-package catalogue and the narrow AUR bootstrap used by
//! Genoa Settings and the installer’s legacy NVIDIA exception.

#[cfg(feature = "installer")]
use inquire::Confirm;
use std::{
    io,
    process::{Command, Stdio},
};

#[cfg(feature = "installer")]
const GIT: &str = "/usr/bin/git";
#[cfg(feature = "installer")]
const MAKEPKG: &str = "/usr/bin/makepkg";
const PACMAN: &str = "/usr/bin/pacman";
#[cfg(feature = "installer")]
const SUDO: &str = "/usr/bin/sudo";
#[cfg(feature = "installer")]
const YAY: &str = "/usr/bin/yay";
#[cfg(feature = "installer")]
const TRUSTED_SYSTEM_PATH: &str = "/usr/bin:/bin";
#[cfg(feature = "installer")]
const YAY_AUR_URL: &str = "https://aur.archlinux.org/yay.git";
#[cfg(feature = "installer")]
const YAY_PINNED_REF: &str = "refs/genoa/pinned-yay";
// This full commit is reviewed alongside each signed Genoa release.
#[cfg(feature = "installer")]
const YAY_AUR_COMMIT: &str = "cb43f84828ab4f9700f7c6f9c6d7a923d4cfaff0";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageSource {
    Official,
    Aur,
}

impl PackageSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Official => "Arch repository",
            Self::Aur => "AUR",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OptionalPackage {
    pub id: &'static str,
    pub name: &'static str,
    pub package_name: &'static str,
    pub description: &'static str,
    pub source: PackageSource,
}

const OPTIONAL_PACKAGES: &[OptionalPackage] = &[
    OptionalPackage {
        id: "pinta",
        name: "Pinta",
        package_name: "pinta",
        description: "Simple image editor and drawing application.",
        source: PackageSource::Official,
    },
    OptionalPackage {
        id: "zoom",
        name: "Zoom",
        package_name: "zoom",
        description: "Video meetings and screen-sharing client.",
        source: PackageSource::Aur,
    },
    OptionalPackage {
        id: "slack",
        name: "Slack",
        package_name: "slack-desktop",
        description: "Team messaging desktop client.",
        source: PackageSource::Aur,
    },
    OptionalPackage {
        id: "ledger-live",
        name: "Ledger Live",
        package_name: "ledger-live-bin",
        description: "Ledger hardware-wallet companion application.",
        source: PackageSource::Aur,
    },
    OptionalPackage {
        id: "vscode",
        name: "Visual Studio Code",
        package_name: "visual-studio-code-bin",
        description: "Microsoft's binary Visual Studio Code distribution.",
        source: PackageSource::Aur,
    },
    OptionalPackage {
        id: "victor-mono",
        name: "Victor Mono",
        package_name: "ttf-victor-mono",
        description: "Programming font with cursive italics.",
        source: PackageSource::Aur,
    },
    OptionalPackage {
        id: "pear-desktop",
        name: "Pear Desktop",
        package_name: "pear-desktop-bin",
        description: "Pear Desktop client.",
        source: PackageSource::Aur,
    },
];

pub const LEGACY_NVIDIA_AUR_PACKAGES: &[&str] = &[
    "nvidia-580xx-dkms",
    "nvidia-580xx-utils",
    "nvidia-580xx-settings",
    "libva-nvidia-driver",
];

#[must_use]
pub const fn optional_packages() -> &'static [OptionalPackage] {
    OPTIONAL_PACKAGES
}

#[must_use]
pub fn optional_package(id: &str) -> Option<OptionalPackage> {
    OPTIONAL_PACKAGES
        .iter()
        .copied()
        .find(|package| package.id == id)
}

/// # Errors
///
/// Returns an error when Pacman cannot be executed.
pub fn package_is_installed(package: &OptionalPackage) -> io::Result<bool> {
    let status = Command::new(PACMAN)
        .args(["-Qq", package.package_name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

/// Installs one catalogue package after a visible terminal confirmation.
///
/// # Errors
///
/// Returns an error when the approved package transaction fails.
#[cfg(feature = "installer")]
pub fn install_optional_package(package: OptionalPackage) -> io::Result<()> {
    println!("\n{} ({})", package.name, package.source.label());
    println!("Package: {}", package.package_name);
    println!("{}", package.description);

    let question = match package.source {
        PackageSource::Official => "Install this optional Arch package?",
        PackageSource::Aur => {
            "Install this optional AUR package? Its PKGBUILD will run as your user."
        }
    };
    if !Confirm::new(question)
        .with_default(false)
        .prompt()
        .unwrap_or(false)
    {
        println!("No changes were made.");
        return Ok(());
    }

    match package.source {
        PackageSource::Official => install_pacman_package(package.package_name),
        PackageSource::Aur => {
            ensure_pinned_yay("this optional AUR application")?;
            install_aur_packages(&[package.package_name])
        }
    }
}

/// # Errors
///
/// Returns an error when Pacman cannot complete the transaction.
#[cfg(feature = "installer")]
pub fn install_pacman_package(package: &str) -> io::Result<()> {
    run_checked(
        trusted_command(SUDO).args([PACMAN, "-S", "--needed", package]),
        "Pacman installation",
    )
}

/// Ensures the user explicitly approves the reviewed Yay revision before it
/// is built. Existing Yay installs are left alone.
///
/// # Errors
///
/// Returns an error when approval is declined or the pinned build cannot be
/// downloaded, verified, or installed.
#[cfg(feature = "installer")]
pub fn ensure_pinned_yay(purpose: &str) -> io::Result<()> {
    if std::path::Path::new(YAY).is_file() {
        return Ok(());
    }

    println!("\nYay is required for {purpose}, but is not installed.");
    println!("Source: {YAY_AUR_URL}");
    println!("Pinned revision: {YAY_AUR_COMMIT}");
    println!("Building an AUR package runs its PKGBUILD as your user.");
    if !Confirm::new("Build this reviewed Yay revision now?")
        .with_default(false)
        .prompt()
        .unwrap_or(false)
    {
        return Err(io::Error::other("Yay bootstrap was declined"));
    }

    let checkout = tempfile::Builder::new().prefix("genoa-yay-").tempdir()?;
    let checkout_path = checkout
        .path()
        .to_str()
        .ok_or_else(|| io::Error::other("temporary Yay path is not valid UTF-8"))?;
    let pinned_refspec = format!("{YAY_AUR_COMMIT}:{YAY_PINNED_REF}");

    run_checked(
        trusted_command(GIT).args(["init", "--quiet", checkout_path]),
        "Yay checkout initialization",
    )?;
    run_checked(
        trusted_command(GIT).current_dir(checkout.path()).args([
            "fetch",
            "--depth=1",
            "--no-tags",
            YAY_AUR_URL,
            &pinned_refspec,
        ]),
        "Yay source download",
    )?;
    run_checked(
        trusted_command(GIT).current_dir(checkout.path()).args([
            "checkout",
            "--detach",
            YAY_PINNED_REF,
        ]),
        "Yay checkout",
    )?;

    let revision = trusted_command(GIT)
        .current_dir(checkout.path())
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    if !revision.status.success() {
        return Err(io::Error::other(
            "could not verify the Yay checkout revision",
        ));
    }
    let revision = String::from_utf8_lossy(&revision.stdout);
    if revision.trim() != YAY_AUR_COMMIT {
        return Err(io::Error::other(format!(
            "Yay checkout verification failed: expected {YAY_AUR_COMMIT}, got {}",
            revision.trim()
        )));
    }

    run_checked(
        trusted_command(MAKEPKG).current_dir(checkout.path()).args([
            "--syncdeps",
            "--install",
            "--noconfirm",
        ]),
        "Yay build and installation",
    )?;
    if !std::path::Path::new(YAY).is_file() {
        return Err(io::Error::other(
            "Yay installation completed without /usr/bin/yay",
        ));
    }
    println!("Yay is ready.");
    Ok(())
}

/// Installs AUR packages through the already-approved helper.
///
/// # Errors
///
/// Returns an error when Yay is absent or its package transaction fails.
#[cfg(feature = "installer")]
pub fn install_aur_packages(packages: &[&str]) -> io::Result<()> {
    if packages.is_empty() {
        return Ok(());
    }
    if !std::path::Path::new(YAY).is_file() {
        return Err(io::Error::other("Yay is not installed"));
    }
    let mut command = trusted_command(YAY);
    command.args(["-S", "--needed"]);
    command.args(packages);
    run_checked(&mut command, "AUR package installation")
}

#[cfg(feature = "installer")]
fn trusted_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", TRUSTED_SYSTEM_PATH);
    command
}

#[cfg(feature = "installer")]
fn run_checked(command: &mut Command, operation: &str) -> io::Result<()> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{operation} failed with {status}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::{PackageSource, optional_package, optional_packages};

    #[test]
    fn optional_catalogue_has_unique_stable_ids() {
        let packages = optional_packages();
        assert_eq!(packages.len(), 7);
        for (index, package) in packages.iter().enumerate() {
            assert!(!package.id.is_empty());
            assert!(!package.package_name.is_empty());
            assert!(
                packages[..index]
                    .iter()
                    .all(|previous| previous.id != package.id)
            );
        }
    }

    #[test]
    fn pinta_is_the_one_official_optional_package() -> Result<(), &'static str> {
        let pinta = optional_package("pinta").ok_or("Pinta must be in the catalogue")?;
        assert_eq!(pinta.source, PackageSource::Official);
        assert_eq!(pinta.package_name, "pinta");
        assert!(optional_package("not-in-the-catalogue").is_none());
        Ok(())
    }
}
