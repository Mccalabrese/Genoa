use std::process::ExitCode;

use genoa_package_manager::{install_optional_package, optional_package, package_is_installed};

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
    let id = arguments.next().ok_or_else(usage)?;
    if arguments.next().is_some() {
        return Err(usage());
    }
    let package = optional_package(&id).ok_or_else(|| format!("unknown optional package: {id}"))?;

    match command.as_str() {
        "install" => install_optional_package(package).map_err(|error| error.to_string()),
        "status" => {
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

fn usage() -> String {
    "usage: genoa-packages <install|status> <package-id>".to_string()
}
