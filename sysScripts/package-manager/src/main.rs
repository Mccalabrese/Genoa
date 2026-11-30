use std::process::ExitCode;

use genoa_package_manager::{
    PackageSource, ensure_pinned_yay, install_discovered_package, install_optional_package,
    optional_package, package_is_installed,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("genoa-packages: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args();
    let _program = arguments.next();
    let command = arguments.next().ok_or_else(usage)?;
    match command.as_str() {
        "install" => {
            let id = single_argument(&mut arguments)?;
            let package =
                optional_package(&id).ok_or_else(|| format!("unknown optional package: {id}"))?;
            install_optional_package(package).map_err(|error| error.to_string())
        }
        "install-package" => {
            let source = arguments.next().ok_or_else(usage)?;
            let package_name = single_argument(&mut arguments)?;
            let source = match source.as_str() {
                "official" => PackageSource::Official,
                "aur" => PackageSource::Aur,
                _ => return Err("source must be official or aur".to_string()),
            };
            install_discovered_package(source, &package_name).map_err(|error| error.to_string())
        }
        "setup-yay" => {
            no_arguments(&mut arguments)?;
            ensure_pinned_yay("AUR package search").map_err(|error| error.to_string())
        }
        "status" => {
            let id = single_argument(&mut arguments)?;
            let package =
                optional_package(&id).ok_or_else(|| format!("unknown optional package: {id}"))?;
            let installed = package_is_installed(&package).map_err(|error| error.to_string())?;
            println!(
                "{}",
                if installed {
                    "installed"
                } else {
                    "not-installed"
                }
            );
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn single_argument(arguments: &mut std::env::Args) -> Result<String, String> {
    let argument = arguments.next().ok_or_else(usage)?;
    if arguments.next().is_some() {
        return Err(usage());
    }
    Ok(argument)
}

fn no_arguments(arguments: &mut std::env::Args) -> Result<(), String> {
    if arguments.next().is_some() {
        return Err(usage());
    }
    Ok(())
}

fn usage() -> String {
    "usage: genoa-packages <install|status> <package-id>\n       genoa-packages install-package <official|aur> <package-name>\n       genoa-packages setup-yay".to_string()
}
