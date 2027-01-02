//! One private Unix socket per invocation. sudo owns stdin forwarding and
//! may write arbitrary diagnostics to the terminal. Only the authenticated
//! socket carries the start authorization and the bounded final response.
use super::{Failure, VERSION};
use rustix::net::sockopt::socket_peercred;
use serde_json::{Value, json};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;

// JSON can expand a single input byte to a six-byte escape.
const LIMIT: u64 = 6 * 1024 * 1024 + 256;
#[derive(Debug, PartialEq)]
pub enum Reply {
    Changed(bool),
    Contents(Option<String>),
}
pub type Outcome = std::result::Result<Reply, Failure>;
const START: u8 = 1;

// Keep the pathname short and independent of TMPDIR. The worker accepts
// only a random leaf under /tmp, never a caller-selected socket path.
fn private_dir() -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("genoa-root-")
        .rand_bytes(32)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
}

fn address(leaf: &str, uid: u32) -> Result<PathBuf> {
    if !leaf
        .strip_prefix("genoa-root-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    let dir = std::path::Path::new("/tmp").join(leaf);
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(dir.join("reply"))
}

pub fn invoke(cmd: &mut Command) -> Outcome {
    let dir = private_dir()?;
    let nonce = dir
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::from(ErrorKind::InvalidData))?;
    let pid = std::process::id();
    let listener = UnixListener::bind(address(nonce, rustix::process::geteuid().as_raw())?)?;
    listener.set_nonblocking(true)?;
    let mut child = cmd.arg(pid.to_string()).arg(nonce).spawn()?;
    let result = accept(&listener, &mut child).and_then(authorize);
    drop(listener);
    // A complete reply is authoritative even if sudo's own teardown failed.
    if let Err(e) = child.wait() {
        eprintln!("Could not reap root worker: {e}");
    }
    result
}

fn accept(listener: &UnixListener, child: &mut Child) -> std::result::Result<UnixStream, Failure> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(Error::other(format!(
                "sudo exited before authorizing the root operation ({status})"
            ))
            .into());
        }
        match listener.accept() {
            Ok((socket, _)) => {
                if socket_peercred(&socket).map_err(Error::from)?.uid.is_root() {
                    return Ok(socket);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn authorize(mut socket: UnixStream) -> Outcome {
    // A single byte is the authorization boundary. Before it nobody can
    // mutate. After it a lost, oversized or malformed reply is ambiguous.
    socket.write_all(&[START])?;
    let mut bytes = Vec::new();
    socket
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(Failure::Unconfirmed)?;
    decode(&bytes).unwrap_or_else(|e| Err(Failure::Unconfirmed(e)))
}

pub fn serve(args: &[String], run: impl FnOnce(&[String]) -> Outcome) -> Result<i32> {
    let [request @ .., pid, nonce] = args else {
        return Err(ErrorKind::InvalidInput.into());
    };
    if request.first().map(String::as_str) != Some(VERSION) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let pid = pid.parse().map_err(|_| ErrorKind::InvalidInput)?;
    let uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or(ErrorKind::PermissionDenied)?;
    let socket = connect(pid, nonce, uid)?;
    respond(socket, || run(request))
}

fn connect(pid: u32, nonce: &str, uid: u32) -> Result<UnixStream> {
    let socket = UnixStream::connect(address(nonce, uid)?)?;
    check_caller(&socket, pid, uid)?;
    Ok(socket)
}

fn check_caller(socket: &UnixStream, pid: u32, uid: u32) -> Result<()> {
    let peer = socket_peercred(socket)?;
    if peer.uid.as_raw() != uid || peer.pid.as_raw_nonzero().get() as u32 != pid {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn respond(mut socket: UnixStream, run: impl FnOnce() -> Outcome) -> Result<i32> {
    socket.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut command = [0u8];
    socket.read_exact(&mut command)?;
    if command != [START] {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let result = run();
    socket.write_all(&encode(&result))?;
    Ok(i32::from(result.is_err()))
}

fn encode(result: &Outcome) -> Vec<u8> {
    let (phase, e) = match result {
        Ok(Reply::Contents(contents)) => {
            return json!({"v":2,"contents":contents}).to_string().into_bytes();
        }
        Ok(Reply::Changed(changed)) => {
            return json!({"v":2,"changed":changed}).to_string().into_bytes();
        }
        Err(Failure::Rejected(e)) => ("rejected", e),
        Err(Failure::Committed(e)) => ("committed", e),
        Err(Failure::Unconfirmed(e)) => ("unconfirmed", e),
    };
    let message: String = e.to_string().chars().take(2048).collect();
    use ErrorKind::*;
    let kind = match e.kind() {
        InvalidInput => "InvalidInput",
        InvalidData => "InvalidData",
        NotFound => "NotFound",
        PermissionDenied => "PermissionDenied",
        AlreadyExists => "AlreadyExists",
        NotADirectory => "NotADirectory",
        IsADirectory => "IsADirectory",
        UnexpectedEof => "UnexpectedEof",
        WriteZero => "WriteZero",
        Interrupted => "Interrupted",
        StorageFull => "StorageFull",
        ReadOnlyFilesystem => "ReadOnlyFilesystem",
        BrokenPipe => "BrokenPipe",
        TimedOut => "TimedOut",
        _ => "Other",
    };
    json!({"v":2,"phase":phase,"errno":e.raw_os_error(),"kind":kind,"message":message})
        .to_string()
        .into_bytes()
}

fn decode(bytes: &[u8]) -> Result<Outcome> {
    let invalid = ErrorKind::InvalidData;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid.into());
    }
    let v: Value = serde_json::from_slice(bytes).map_err(|e| Error::new(invalid, e))?;
    if v["v"] != 2 {
        return Err(invalid.into());
    }
    let fields = v.as_object().ok_or(invalid)?.len();
    if fields == 2
        && let Some(changed) = v["changed"].as_bool()
    {
        return Ok(Ok(Reply::Changed(changed)));
    }
    if fields == 2
        && let Some(contents) = v.get("contents")
    {
        let text = if contents.is_null() {
            None
        } else {
            Some(contents.as_str().ok_or(invalid)?.to_owned())
        };
        return Ok(Ok(Reply::Contents(text)));
    }
    if fields != 5 || v.get("errno").is_none() {
        return Err(invalid.into());
    }
    let label = v["kind"].as_str().ok_or(invalid)?;
    let kind = if v["errno"].is_null() {
        use ErrorKind::*;
        match label {
            "InvalidInput" => InvalidInput,
            "InvalidData" => InvalidData,
            "NotFound" => NotFound,
            "PermissionDenied" => PermissionDenied,
            "AlreadyExists" => AlreadyExists,
            "NotADirectory" => NotADirectory,
            "IsADirectory" => IsADirectory,
            "UnexpectedEof" => UnexpectedEof,
            "WriteZero" => WriteZero,
            "Interrupted" => Interrupted,
            "StorageFull" => StorageFull,
            "ReadOnlyFilesystem" => ReadOnlyFilesystem,
            "BrokenPipe" => BrokenPipe,
            "TimedOut" => TimedOut,
            // Unknown kinds degrade the category, never the commit phase.
            _ => Other,
        }
    } else {
        let errno = i32::try_from(v["errno"].as_i64().ok_or(invalid)?).map_err(|_| invalid)?;
        Error::from_raw_os_error(errno).kind()
    };
    let detail = Error::new(kind, v["message"].as_str().ok_or(invalid)?.to_owned());
    Ok(Err(match v["phase"].as_str() {
        Some("rejected") => Failure::Rejected(detail),
        Some("committed") => Failure::Committed(detail),
        Some("unconfirmed") => Failure::Unconfirmed(detail),
        _ => return Err(invalid.into()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_preserves_phase_kind_and_detail() {
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::InvalidInput,
            ErrorKind::NotFound,
            ErrorKind::StorageFull,
            ErrorKind::TimedOut,
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::BrokenPipe,
        ] {
            let (caller, worker) = UnixStream::pair().unwrap();
            let task = std::thread::spawn(move || {
                respond(worker, || {
                    Err(Failure::Rejected(Error::new(kind, "diagnostic\ntext")))
                })
            });
            let failure = authorize(caller).unwrap_err();
            assert!(matches!(failure, Failure::Rejected(_)));
            let error = failure.into_io();
            assert_eq!(error.kind(), kind);
            assert!(error.to_string().contains("diagnostic\ntext"));
            assert_eq!(task.join().unwrap().unwrap(), 1);
        }
        let bytes = encode(&Err(Failure::Committed(Error::from_raw_os_error(28))));
        let e = decode(&bytes).unwrap().unwrap_err();
        assert!(matches!(e, Failure::Committed(_)));
        assert_eq!(e.into_io().kind(), ErrorKind::StorageFull);
        for changed in [true, false] {
            assert_eq!(
                decode(&encode(&Ok(Reply::Changed(changed))))
                    .unwrap()
                    .unwrap(),
                Reply::Changed(changed)
            );
        }
    }

    #[test]
    fn migration_replies_distinguish_missing_from_empty() {
        for contents in [None, Some(String::new()), Some("abc\n".into())] {
            let reply = Ok(Reply::Contents(contents.clone()));
            assert_eq!(
                decode(&encode(&reply)).unwrap().unwrap(),
                Reply::Contents(contents)
            );
        }
    }

    #[test]
    fn lost_reply_after_start_is_unconfirmed() {
        for reply in [
            vec![],
            b"changed\n".to_vec(),
            vec![b'x'; LIMIT as usize + 1],
        ] {
            let (caller, mut worker) = UnixStream::pair().unwrap();
            let task = std::thread::spawn(move || {
                worker.read_exact(&mut [0]).unwrap();
                let _ = worker.write_all(&reply);
            });
            assert!(matches!(authorize(caller), Err(Failure::Unconfirmed(_))));
            task.join().unwrap();
        }
    }

    #[test]
    fn no_start_means_no_mutation() {
        let (caller, worker) = UnixStream::pair().unwrap();
        drop(caller);
        assert!(respond(worker, || panic!("unauthorized mutation")).is_err());
    }

    #[test]
    fn peer_must_match_both_caller_uid_and_pid() {
        let pid = std::process::id();
        let uid = rustix::process::geteuid().as_raw();
        let (_caller, worker) = UnixStream::pair().unwrap();
        check_caller(&worker, pid, uid).unwrap();
        assert!(check_caller(&worker, pid.wrapping_add(1), uid).is_err());
        assert!(check_caller(&worker, pid, uid.wrapping_add(1)).is_err());
    }

    #[test]
    fn private_address_checks_ownership_permissions_and_spelling() {
        let dir = private_dir().unwrap();
        let leaf = dir.path().file_name().unwrap().to_str().unwrap();
        let uid = rustix::process::geteuid().as_raw();
        assert_eq!(address(leaf, uid).unwrap(), dir.path().join("reply"));
        assert!(address(leaf, uid.wrapping_add(1)).is_err());
        assert!(address("../other", uid).is_err());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(address(leaf, uid).is_err());
    }

    #[test]
    fn unknown_kinds_preserve_the_phase_but_unknown_phases_are_ambiguous() {
        for phase in ["rejected", "committed", "unknown"] {
            let frame =
                json!({"v":2,"phase":phase,"errno":null,"kind":"FutureKind","message":"test"})
                    .to_string();
            let decoded = decode(frame.as_bytes());
            if phase == "unknown" {
                assert!(decoded.is_err());
                continue;
            }
            let failure = decoded.unwrap().unwrap_err();
            assert_eq!(
                matches!(failure, Failure::Committed(_)),
                phase == "committed"
            );
            assert_eq!(failure.into_io().kind(), ErrorKind::Other);
        }
    }

    #[test]
    #[ignore = "requires permission to create an AF_UNIX listener"]
    fn private_socket_authenticates_the_listener_before_start() {
        let pid = std::process::id();
        let uid = rustix::process::geteuid().as_raw();
        assert!(matches!(
            invoke(&mut Command::new("/usr/bin/false")),
            Err(Failure::Rejected(_))
        ));
        let dir = private_dir().unwrap();
        let nonce = dir.path().file_name().unwrap().to_str().unwrap();
        let listener = UnixListener::bind(address(nonce, uid).unwrap()).unwrap();
        assert!(connect(pid, nonce, uid.wrapping_add(1)).is_err());
        let worker = connect(pid, nonce, uid).unwrap();
        let (caller, _) = listener.accept().unwrap();
        let task = std::thread::spawn(move || respond(worker, || Ok(Reply::Changed(true))));
        assert_eq!(authorize(caller).unwrap(), Reply::Changed(true));
        assert_eq!(task.join().unwrap().unwrap(), 0);
    }
}
