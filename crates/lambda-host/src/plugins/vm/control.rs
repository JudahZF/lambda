//! Operator restarts and resets of the VM (plan section 07). The engine never runs as root
//! and never calls systemctl: it quits QEMU over QMP, and systemd starts the unit again
//! (`Restart=always`). A VM that does not run gets the request file `recover`, which the
//! root-owned `lambda-vm-recover.path` takes: it clears the start limit and starts the VM. A
//! reset first writes `reset`; the unit's start script then makes a new C: drive
//! (`nix/vm-module.nix`, `nix/lambda-vm/start.sh`).
//!
//! Not real-time: it runs on the control thread, with short timeouts.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use lambda_protocol::VmRequest;

/// How long QEMU may take for each QMP step. It answers at once while it runs.
const QMP_TIMEOUT: Duration = Duration::from_secs(1);

/// Sends `request` to the VM whose runtime directory is `run`. It returns once QEMU accepted
/// the quit or the request file is written; it does not wait for the new VM.
///
/// # Errors
///
/// No QMP answer, and the request file could not be written.
pub(crate) fn send(run: &Path, request: VmRequest) -> io::Result<()> {
    if request == VmRequest::Reset {
        fs::write(run.join("reset"), b"")?;
    }
    if quit(&run.join("qmp.sock")).is_ok() {
        return Ok(());
    }
    fs::write(run.join("recover"), b"")
}

/// Quits QEMU: the QMP greeting, `qmp_capabilities`, then `quit`, each with its answer.
fn quit(socket: &Path) -> io::Result<()> {
    let mut writer = UnixStream::connect(socket)?;
    writer.set_read_timeout(Some(QMP_TIMEOUT))?;
    writer.set_write_timeout(Some(QMP_TIMEOUT))?;
    let mut reader = BufReader::new(writer.try_clone()?);
    answer(&mut reader, "\"QMP\"")?;
    writer.write_all(b"{\"execute\": \"qmp_capabilities\"}\n")?;
    answer(&mut reader, "\"return\"")?;
    writer.write_all(b"{\"execute\": \"quit\"}\n")?;
    answer(&mut reader, "\"return\"")
}

/// Reads QMP lines until one holds `key`. Events are skipped; an error answer fails.
fn answer(reader: &mut impl BufRead, key: &str) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line.contains("\"event\"") {
            continue;
        }
        if line.contains("\"error\"") {
            return Err(io::Error::other(format!("QMP: {}", line.trim())));
        }
        if line.contains(key) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread;

    use super::*;

    fn run_dir(name: &str) -> PathBuf {
        let run = std::env::temp_dir().join(format!("lambda-vm-{name}-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&run).unwrap();
        run
    }

    /// A fake QEMU monitor: it greets, answers each command (with an event before the quit
    /// answer, as QEMU sends SHUTDOWN), and returns the commands it received.
    fn fake_qmp(run: &Path) -> thread::JoinHandle<Vec<String>> {
        let listener = UnixListener::bind(run.join("qmp.sock")).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"{\"QMP\": {\"version\": {}, \"capabilities\": []}}\n")
                .unwrap();
            let mut commands = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let quit = line.contains("\"quit\"");
                commands.push(line.trim().to_owned());
                line.clear();
                if quit {
                    stream
                        .write_all(b"{\"timestamp\": {}, \"event\": \"SHUTDOWN\"}\n")
                        .unwrap();
                }
                stream.write_all(b"{\"return\": {}}\n").unwrap();
                if quit {
                    break;
                }
            }
            commands
        })
    }

    #[test]
    fn a_restart_of_a_running_vm_quits_qemu_and_writes_no_request_file() {
        let run = run_dir("quit");
        let qemu = fake_qmp(&run);
        send(&run, VmRequest::Restart).unwrap();
        let commands = qemu.join().unwrap();
        assert_eq!(
            commands,
            [
                "{\"execute\": \"qmp_capabilities\"}",
                "{\"execute\": \"quit\"}"
            ]
        );
        assert!(!run.join("recover").exists());
        assert!(!run.join("reset").exists());
        fs::remove_dir_all(run).unwrap();
    }

    #[test]
    fn a_stopped_vm_gets_the_recover_request_and_a_reset_also_the_reset_request() {
        let run = run_dir("recover");
        send(&run, VmRequest::Restart).unwrap();
        assert!(run.join("recover").exists());
        assert!(!run.join("reset").exists());
        fs::remove_file(run.join("recover")).unwrap();
        send(&run, VmRequest::Reset).unwrap();
        assert!(run.join("recover").exists());
        assert!(run.join("reset").exists());
        fs::remove_dir_all(run).unwrap();
    }

    #[test]
    fn a_runtime_directory_that_is_gone_fails() {
        let run = std::env::temp_dir().join(format!("lambda-vm-gone-{}", uuid::Uuid::now_v7()));
        assert!(send(&run, VmRequest::Restart).is_err());
    }
}
