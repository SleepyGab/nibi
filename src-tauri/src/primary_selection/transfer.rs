//! Text transfers to and from the wl-clipboard subprocesses.
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) fn read_text(mut command: Command, timeout: Duration) -> io::Result<Option<String>> {
    let (reader, writer) = UnixStream::pair()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    drop(command); // Close the parent's copy of the writer so reads can observe EOF.

    let result = read_before_exit(reader, &mut child, Instant::now() + timeout);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(left)
    }
}

fn read_before_exit(
    mut reader: UnixStream,
    child: &mut Child,
    deadline: Instant,
) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        reader.set_read_timeout(Some(remaining(deadline)?))?;
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into())
            }
            Err(e) => return Err(e),
        }
    }

    // EOF may precede exit. Keep the same deadline for both phases.
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        thread::sleep(remaining(deadline)?.min(Duration::from_millis(5)));
    };
    if !status.success() {
        if bytes.is_empty() {
            return Ok(None); // wl-paste found no matching selection.
        }
        return Err(io::Error::other(format!(
            "wl-paste exited with {status} after partial output"
        )));
    }
    let text =
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((!text.is_empty()).then_some(text))
}

pub(crate) fn write_text(mut command: Command, text: &str) -> io::Result<()> {
    // Pass selection data on stdin: a saved selection can exceed Linux's
    // per-argument limit. wl-copy's background owner must not inherit output pipes.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("wl-copy stdin unavailable"))
        .and_then(|mut stdin| stdin.write_all(text.as_bytes()));
    let status = child.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("wl-copy exited with {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn large_utf8_selection_is_saved_and_restored_in_full() {
        let expected = "selected 文本\n".repeat(131072);
        let source = shell("awk 'BEGIN {for (i=0; i<131072; i++) print \"selected 文本\"}'");
        let saved = read_text(source, Duration::from_millis(500))
            .unwrap()
            .unwrap();
        assert_eq!(saved, expected);
        let sink = shell("awk '$0 != \"selected 文本\" {bad=1} END {exit (bad || NR != 131072)}'");
        write_text(sink, &saved).unwrap();
    }

    #[test]
    fn stalled_selection_times_out_before_or_after_stdout_closes() {
        for script in ["exec sleep 10", "exec 1>&-; exec sleep 10"] {
            let start = Instant::now();
            let error = read_text(shell(script), Duration::from_millis(100)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }

    #[test]
    fn empty_selection_is_distinct_from_a_partial_transfer() {
        for script in ["exit 0", "exit 1"] {
            assert_eq!(
                read_text(shell(script), Duration::from_secs(2)).unwrap(),
                None
            );
        }
        assert!(read_text(shell("printf partial; exit 1"), Duration::from_secs(2)).is_err());
    }
}
