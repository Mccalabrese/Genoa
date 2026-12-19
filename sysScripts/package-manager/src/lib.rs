//! Fixed optional-package catalogue and the narrow AUR bootstrap used by
//! Genoa Settings and the installer’s legacy NVIDIA exception.

#[cfg(feature = "installer")]
use inquire::Confirm;
use std::{
    collections::HashSet,
    io::{self, Read},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(feature = "installer")]
const GIT: &str = "/usr/bin/git";
#[cfg(feature = "installer")]
const MAKEPKG: &str = "/usr/bin/makepkg";
const PACMAN: &str = "/usr/bin/pacman";
#[cfg(feature = "installer")]
const SUDO: &str = "/usr/bin/sudo";
const YAY: &str = "/usr/bin/yay";
const TRUSTED_SYSTEM_PATH: &str = "/usr/bin:/bin";
#[cfg(feature = "installer")]
const YAY_AUR_URL: &str = "https://aur.archlinux.org/yay.git";
#[cfg(feature = "installer")]
const YAY_PINNED_REF: &str = "refs/genoa/pinned-yay";
// This full commit is reviewed alongside each signed Genoa release.
#[cfg(feature = "installer")]
const YAY_AUR_COMMIT: &str = "cb43f84828ab4f9700f7c6f9c6d7a923d4cfaff0";
const MAX_SEARCH_TERMS: usize = 3;
const MAX_SEARCH_OUTPUT_BYTES: u64 = 64 * 1024;
const MAX_SEARCH_RESULTS_PER_SOURCE: usize = 30;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(8);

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageSearchResult {
    pub package_name: String,
    pub source: PackageSource,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct PackageSearch {
    pub results: Vec<PackageSearchResult>,
    pub aur_searched: bool,
    pub aur_error: Option<String>,
    pub truncated: bool,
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
        id: "discord",
        name: "Discord",
        package_name: "discord",
        description: "Voice and text chat desktop client.",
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

/// Searches configured Pacman repositories and, when present, the user's
/// already-installed Yay helper.
///
/// Search terms are deliberately limited to simple package keywords rather
/// than arbitrary Pacman regular expressions.
///
/// # Errors
///
/// Returns an error when the query is unsafe or either search command fails.
pub fn search_packages(query: &str) -> io::Result<PackageSearch> {
    let terms = validated_search_terms(query)?;
    let (mut results, mut truncated) =
        search_source(PACMAN, &["-Ssq"], &terms, PackageSource::Official)?;
    let mut known_names: HashSet<String> = results
        .iter()
        .map(|result| result.package_name.clone())
        .collect();
    let aur_searched = std::path::Path::new(YAY).is_file();
    let aur_error = if aur_searched {
        match search_source(YAY, &["-Ssq", "--aur"], &terms, PackageSource::Aur) {
            Ok((aur_results, aur_truncated)) => {
                results.extend(
                    aur_results
                        .into_iter()
                        .filter(|result| known_names.insert(result.package_name.clone())),
                );
                truncated |= aur_truncated;
                None
            }
            Err(error) => Some(error.to_string()),
        }
    } else {
        None
    };
    Ok(PackageSearch {
        results,
        aur_searched,
        aur_error,
        truncated,
    })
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

    confirm_and_install(package.source, package.package_name)
}

/// Installs a package selected from the bounded package search.
///
/// # Errors
///
/// Returns an error when the package name is invalid or an approved package
/// transaction fails.
#[cfg(feature = "installer")]
pub fn install_discovered_package(source: PackageSource, package_name: &str) -> io::Result<()> {
    let package_name = validated_package_name(package_name)?;
    println!("\n{} package: {package_name}", source.label());
    confirm_and_install(source, package_name)
}

#[cfg(feature = "installer")]
fn confirm_and_install(source: PackageSource, package_name: &str) -> io::Result<()> {
    let question = match source {
        PackageSource::Official => "Install this Arch repository package?",
        PackageSource::Aur => "Install this AUR package? Its live PKGBUILD will run as your user.",
    };
    if !Confirm::new(question)
        .with_default(false)
        .prompt()
        .unwrap_or(false)
    {
        println!("No changes were made.");
        return Ok(());
    }

    match source {
        PackageSource::Official => install_pacman_package(package_name),
        PackageSource::Aur => {
            ensure_pinned_yay("this optional AUR application")?;
            install_aur_packages(&[package_name])
        }
    }
}

/// # Errors
///
/// Returns an error when Pacman cannot complete the transaction.
#[cfg(feature = "installer")]
pub fn install_pacman_package(package: &str) -> io::Result<()> {
    let package = validated_package_name(package)?;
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
    let packages = packages
        .iter()
        .map(|package| validated_package_name(package))
        .collect::<io::Result<Vec<_>>>()?;
    let mut command = trusted_command(YAY);
    command.args(["-S", "--needed"]);
    command.args(&packages);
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

fn search_source(
    program: &str,
    arguments: &[&str],
    terms: &[&str],
    source: PackageSource,
) -> io::Result<(Vec<PackageSearchResult>, bool)> {
    let mut command = Command::new(program);
    command
        .env("PATH", TRUSTED_SYSTEM_PATH)
        .args(arguments)
        .args(terms)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("package search did not provide stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("package search did not provide stderr"))?;
    let output_reader = thread::Builder::new()
        .name("genoa-package-search-output".to_string())
        .spawn(move || read_limited_search_output(stdout))
        .map_err(|error| {
            io::Error::other(format!("could not read package search output: {error}"))
        })?;
    let error_reader = match thread::Builder::new()
        .name("genoa-package-search-errors".to_string())
        .spawn(move || read_limited_search_output(stderr))
    {
        Ok(reader) => reader,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = output_reader.join();
            return Err(io::Error::other(format!(
                "could not read package search errors: {error}"
            )));
        }
    };

    let deadline = Instant::now() + SEARCH_TIMEOUT;
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            if let Err(error) = child.kill()
                && error.kind() != io::ErrorKind::InvalidInput
            {
                let _ = child.wait();
                let _ = output_reader.join();
                let _ = error_reader.join();
                return Err(error);
            }
            break child.wait()?;
        }
        thread::sleep(Duration::from_millis(25));
    };
    let (output, truncated) = output_reader
        .join()
        .map_err(|_| io::Error::other("package search output reader stopped unexpectedly"))??;
    let (errors, errors_truncated) = error_reader
        .join()
        .map_err(|_| io::Error::other("package search error reader stopped unexpectedly"))??;
    if timed_out {
        return Err(io::Error::other("package search timed out after 8 seconds"));
    }
    let errors = String::from_utf8_lossy(&errors);
    if !status.success() && (status.code() != Some(1) || !errors.trim().is_empty()) {
        return Err(io::Error::other(format!(
            "{} package search failed with {status}: {}",
            source.label(),
            bounded_error_message(&errors, errors_truncated)
        )));
    }

    let output = String::from_utf8_lossy(&output);
    if source == PackageSource::Aur && yay_search_reported_error(&output) {
        return Err(io::Error::other(
            "Yay could not reach the AUR search service",
        ));
    }
    let mut package_names = output
        .lines()
        .map(str::trim)
        .filter(|package_name| is_valid_package_name(package_name));
    let results = package_names
        .by_ref()
        .take(MAX_SEARCH_RESULTS_PER_SOURCE)
        .map(|package_name| PackageSearchResult {
            package_name: package_name.to_string(),
            source,
        })
        .collect();
    let result_limit_reached = package_names.next().is_some();
    Ok((results, truncated || result_limit_reached))
}

fn read_limited_search_output(mut stdout: impl Read) -> io::Result<(Vec<u8>, bool)> {
    let capacity = usize::try_from(MAX_SEARCH_OUTPUT_BYTES)
        .map_err(|_| io::Error::other("package search output limit is too large"))?;
    let mut output = Vec::with_capacity(capacity);
    let mut buffer = [0_u8; 4096];
    let mut truncated = false;
    loop {
        let read = stdout.read(&mut buffer)?;
        if read == 0 {
            return Ok((output, truncated));
        }
        let remaining = capacity.saturating_sub(output.len());
        let copied = remaining.min(read);
        output.extend_from_slice(&buffer[..copied]);
        truncated |= copied < read;
    }
}

fn validated_search_terms(query: &str) -> io::Result<Vec<&str>> {
    let query = query.trim();
    if query.is_empty() || query.len() > 64 {
        return Err(io::Error::other(
            "search for one to three package keywords, up to 64 characters",
        ));
    }
    let terms: Vec<&str> = query.split_ascii_whitespace().collect();
    if terms.is_empty()
        || terms.len() > MAX_SEARCH_TERMS
        || terms.iter().any(|term| {
            term.is_empty()
                || term.starts_with('-')
                || !term
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    {
        return Err(io::Error::other(
            "search terms may contain letters, numbers, hyphens, and underscores only",
        ));
    }
    Ok(terms)
}

#[cfg(feature = "installer")]
fn validated_package_name(package_name: &str) -> io::Result<&str> {
    if is_valid_package_name(package_name) {
        Ok(package_name)
    } else {
        Err(io::Error::other("invalid package name"))
    }
}

fn is_valid_package_name(package_name: &str) -> bool {
    !package_name.is_empty()
        && package_name.len() <= 128
        && package_name.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric()
                || (index > 0 && matches!(byte, b'@' | b'.' | b'+' | b'-' | b'_'))
        })
}

fn yay_search_reported_error(output: &str) -> bool {
    output.contains("Error during AUR search")
}

fn bounded_error_message(error: &str, truncated: bool) -> String {
    let error = error.trim();
    if error.is_empty() {
        return "no diagnostic output".to_string();
    }
    let mut message = error.chars().take(400).collect::<String>();
    if truncated || error.chars().count() > 400 {
        message.push('…');
    }
    message
}

#[cfg(test)]
mod tests {
    use super::{
        PackageSource, is_valid_package_name, optional_package, optional_packages,
        validated_search_terms, yay_search_reported_error,
    };

    #[test]
    fn optional_catalogue_has_unique_stable_ids() {
        let packages = optional_packages();
        assert_eq!(packages.len(), 8);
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
    fn official_optional_packages_are_in_the_catalogue() -> Result<(), &'static str> {
        let pinta = optional_package("pinta").ok_or("Pinta must be in the catalogue")?;
        assert_eq!(pinta.source, PackageSource::Official);
        assert_eq!(pinta.package_name, "pinta");
        let discord = optional_package("discord").ok_or("Discord must be in the catalogue")?;
        assert_eq!(discord.source, PackageSource::Official);
        assert_eq!(discord.package_name, "discord");
        assert!(optional_package("not-in-the-catalogue").is_none());
        Ok(())
    }

    #[test]
    fn package_search_rejects_regexes_and_option_like_terms() {
        assert!(validated_search_terms("obs studio").is_ok());
        assert!(validated_search_terms("--help").is_err());
        assert!(validated_search_terms(".").is_err());
        assert!(validated_search_terms("one two three four").is_err());
    }

    #[test]
    fn package_names_cannot_be_options_or_shell_syntax() {
        assert!(is_valid_package_name("obs-studio"));
        assert!(!is_valid_package_name("--needed"));
        assert!(!is_valid_package_name("obs;sudo"));
    }

    #[test]
    fn yay_network_errors_are_not_shown_as_empty_results() {
        assert!(yay_search_reported_error(
            " -> Error during AUR search: request failed"
        ));
        assert!(!yay_search_reported_error("zoom"));
    }
}
