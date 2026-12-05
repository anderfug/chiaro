//! JSON-RPC framing (`Content-Length` headers) over a child process' stdio.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde_json::Value;

/// Something that arrived from the server process.
#[derive(Debug)]
pub enum Incoming {
    Message(Value),
    /// stdout closed: the server exited or crashed.
    Closed,
}

/// Read one framed message. Returns `Ok(None)` on clean EOF before a header.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return if content_length.is_none() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF inside header",
                ))
            };
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            // Tolerate stray blank lines between messages.
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().ok();
        }
        // Other headers (Content-Type) are ignored.
    }
    let len = content_length.unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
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

        let (out_tx, out_rx) = unbounded::<Value>();
        let (in_tx, in_rx) = unbounded::<Incoming>();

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
    use std::io::Read;

    /// A reader that hands out at most `chunk` bytes per read call, to
    /// simulate messages split across pipe reads.
    struct Trickle {
        data: Vec<u8>,
        pos: usize,
        chunk: usize,
    }
    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.chunk.min(buf.len()).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn roundtrip_split_reads() {
        let a = json!({"jsonrpc": "2.0", "id": 1, "result": {"x": "æøå"}});
        let b = json!({"jsonrpc": "2.0", "method": "foo", "params": [1, 2, 3]});
        let mut data = Vec::new();
        write_message(&mut data, &a).unwrap();
        write_message(&mut data, &b).unwrap();
        for chunk in [1, 3, 7, 4096] {
            let mut r = BufReader::with_capacity(
                2,
                Trickle {
                    data: data.clone(),
                    pos: 0,
                    chunk,
                },
            );
            assert_eq!(read_message(&mut r).unwrap(), Some(a.clone()));
            assert_eq!(read_message(&mut r).unwrap(), Some(b.clone()));
            assert_eq!(read_message(&mut r).unwrap(), None);
        }
    }

    #[test]
    fn extra_headers_ignored() {
        let body = br#"{"id":2}"#;
        let raw = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        let mut data = raw.into_bytes();
        data.extend_from_slice(body);
        let mut r = BufReader::new(&data[..]);
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({"id": 2})));
    }
}
