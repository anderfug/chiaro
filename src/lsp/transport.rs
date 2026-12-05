//! JSON-RPC framing (`Content-Length` headers) over a child process' stdio.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use serde_json::Value;

/// Something that arrived from the server process.
#[derive(Debug)]
pub enum Incoming {
    Message(Value),
    /// stdout closed: the server exited or crashed.
    Closed,
}

/// Read one framed message; `Ok(None)` when the stream ended.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut len = 0;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        // Other headers (Content-Type) are ignored.
        if let Some(value) = line.strip_prefix("Content-Length:") {
            len = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

/// Write one framed message.
pub fn write_message<W: Write>(writer: &mut W, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// A running server process with reader/writer threads.
pub struct Transport {
    pub child: Child,
    pub outgoing: Sender<Value>,
    pub incoming: Receiver<Incoming>,
}

impl Transport {
    /// Spawn `cmd` and start pumping messages. `wake` is called whenever a
    /// message arrives (used to request a UI repaint).
    pub fn spawn(mut cmd: Command, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (out_tx, out_rx) = channel::<Value>();
        let (in_tx, in_rx) = channel::<Incoming>();

        thread::Builder::new()
            .name("lsp-writer".into())
            .spawn(move || writer_loop(stdin, out_rx))?;
        thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || reader_loop(stdout, in_tx, wake))?;
        thread::Builder::new()
            .name("lsp-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("clangd: {line}");
                }
            })?;

        Ok(Self {
            child,
            outgoing: out_tx,
            incoming: in_rx,
        })
    }
}

fn writer_loop(mut stdin: ChildStdin, rx: Receiver<Value>) {
    for msg in rx {
        if let Err(e) = write_message(&mut stdin, &msg) {
            log::warn!("lsp write failed: {e}");
            break;
        }
    }
}

fn reader_loop(stdout: ChildStdout, tx: Sender<Incoming>, wake: impl Fn()) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_message(&mut reader) {
            Ok(Some(msg)) => {
                if tx.send(Incoming::Message(msg)).is_err() {
                    return;
                }
                wake();
            }
            Ok(None) => break,
            Err(e) => {
                log::warn!("lsp read failed: {e}");
                break;
            }
        }
    }
    let _ = tx.send(Incoming::Closed);
    wake();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip() {
        let a = json!({"jsonrpc": "2.0", "id": 1, "result": {"x": "æøå"}});
        let b = json!({"jsonrpc": "2.0", "method": "foo", "params": [1, 2, 3]});
        let mut data = Vec::new();
        write_message(&mut data, &a).unwrap();
        write_message(&mut data, &b).unwrap();
        let mut r = BufReader::new(&data[..]);
        assert_eq!(read_message(&mut r).unwrap(), Some(a));
        assert_eq!(read_message(&mut r).unwrap(), Some(b));
        assert_eq!(read_message(&mut r).unwrap(), None);
    }
}
