//! CmdExecutor callers supply command names. Pin system executables, including
//! the command passed to sudo, independently of the caller's environment.
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SYSTEM_PATH: &str = "/usr/bin:/bin";

pub(crate) fn explicit(path: &Path) -> Command {
    assert!(
        path.is_absolute(),
        "an explicit executable must be absolute"
    );
    let mut cmd = Command::new(path);
    cmd.env("PATH", SYSTEM_PATH);
    cmd
}

fn system_path(program: &str) -> PathBuf {
    Path::new("/usr/bin").join(program)
}

pub(crate) fn system(program: &str) -> Command {
    assert!(valid_name(program), "expected a system command name");
    explicit(&system_path(program))
}

fn valid_name(program: &str) -> bool {
    !program.is_empty()
        && !program.starts_with('-')
        && !matches!(program, "." | "..")
        && !program.contains(['/', '\0'])
}

pub(super) fn executable(program: &str) -> Option<PathBuf> {
    if Path::new(program).is_absolute() {
        Some(program.into())
    } else if valid_name(program) {
        Some(system_path(program))
    } else {
        None
    }
}

pub(super) fn elevated(program: &str) -> Command {
    assert!(valid_name(program), "expected a system command name");
    let mut cmd = system("sudo");
    cmd.arg("--").arg(system_path(program));
    cmd
}

pub(crate) fn build(cmd: &str, args: &[&str]) -> Result<Command> {
    if cmd == "sudo" && args != ["-v"] {
        let Some((program, rest)) = args.split_first() else {
            return Err(ErrorKind::InvalidInput.into());
        };
        if !valid_name(program) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Expected a system command after sudo",
            ));
        }
        let mut child = elevated(program);
        child.args(rest);
        return Ok(child);
    }
    let path = executable(cmd).ok_or(ErrorKind::InvalidInput)?;
    if cmd != "sudo" && path.file_name().is_some_and(|name| name == "sudo") {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut child = explicit(&path);
    child.args(args);
    Ok(child)
}

fn label(child: &Command) -> String {
    if child.get_program() == "/usr/bin/sudo"
        && let Some(target) = child.get_args().nth(1)
    {
        return format!("sudo {}", target.to_string_lossy());
    }
    child.get_program().to_string_lossy().into_owned()
}

pub(super) fn run(child: &mut Command) -> Result<()> {
    let program = label(child);
    let status = child
        .status()
        .map_err(|e| Error::new(e.kind(), format!("Could not start {program}: {e}")))?;
    if !status.success() {
        return Err(Error::other(format!("{program} failed ({status})")));
    }
    Ok(())
}

pub(super) fn output(child: &mut Command) -> Result<String> {
    let program = label(child);
    let out = child
        .output()
        .map_err(|e| Error::new(e.kind(), format!("Could not start {program}: {e}")))?;
    if !out.status.success() {
        return Err(failure(&program, &out));
    }
    String::from_utf8(out.stdout)
        .map_err(|e| Error::new(ErrorKind::InvalidData, format!("{program}: {e}")))
}

fn failure(program: &str, out: &Output) -> Error {
    Error::other(format!(
        "{program} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

pub(super) fn pacman(option: &str, target: &str) -> Result<bool> {
    let out = system("pacman")
        .env("LC_ALL", "C")
        .args([option, "--", target])
        .output()?;
    package_result(option, target, &out)
}

fn package_result(option: &str, target: &str, out: &Output) -> Result<bool> {
    if out.status.success() {
        return Ok(true);
    }
    // A permission, database or process failure must stop package reconciliation.
    let missing = match (option, out.status.code()) {
        ("-Q", Some(1)) => {
            out.stdout.is_empty()
                && out.stderr.trim_ascii()
                    == format!("error: package '{target}' was not found").as_bytes()
        }
        ("-T", Some(127)) => out.stderr.is_empty() && out.stdout.trim_ascii() == target.as_bytes(),
        _ => false,
    };
    if missing {
        Ok(false)
    } else {
        Err(failure("pacman", out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    #[test]
    fn pins_the_program_and_sudo_target_without_rewriting_arguments() {
        let cmd = build("sudo", &["install", "--", "a b", "-target"]).unwrap();
        assert_eq!(cmd.get_program(), "/usr/bin/sudo");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--", "/usr/bin/install", "--", "a b", "-target"]
        );
        assert_eq!(build("git", &[]).unwrap().get_program(), "/usr/bin/git");
        assert_eq!(
            cmd.get_envs()
                .find(|(k, _)| *k == "PATH")
                .unwrap()
                .1
                .unwrap(),
            SYSTEM_PATH
        );
        assert!(build("sudo", &["-v"]).is_ok());
        for name in ["", "./tool", "../tool", "/tmp/tool", "-u", ".."] {
            assert!(build("sudo", &[name]).is_err())
        }
        assert!(build("./git", &[]).is_err());
    }
    #[test]
    fn rejects_invalid_output_and_preserves_diagnostics() {
        assert_eq!(
            output(system("printf").arg("\\377")).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let err = output(system("cat").arg("/dev/null/missing")).unwrap_err();
        assert!(err.to_string().contains("exit status"));
        assert!(err.to_string().contains("/dev/null/missing"));
    }
    #[test]
    fn only_explicit_pacman_misses_are_absence() {
        let mut out = Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: vec![],
            stderr: b"error: package 'foo' was not found\n".to_vec(),
        };
        assert!(!package_result("-Q", "foo", &out).unwrap());
        assert!(package_result("-Q", "bar", &out).is_err());
        out.stderr = b"error: unable to read database".to_vec();
        assert!(package_result("-Q", "foo", &out).is_err());
        out.status = std::process::ExitStatus::from_raw(127 << 8);
        out.stdout = b"foo>=1\n".to_vec();
        assert!(package_result("-T", "foo>=1", &out).is_err());
        out.stderr.clear();
        assert!(!package_result("-T", "foo>=1", &out).unwrap());
    }
}
