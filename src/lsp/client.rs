//! A small, generic LSP client: request ids, notification routing and the
//! document-sync messages the editor needs. Responses are handed back to
//! the app as [`LspEvent::Response`]; the app matches them by the id
//! [`LspClient::request`] returned.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use super::transport::{Incoming, Transport};
use crate::diagnostics::Diagnostic;
use crate::lang::Lang;

pub type RequestId = i64;

#[derive(Debug)]
pub enum LspEvent {
    /// `initialize` succeeded; documents can now be opened.
    Ready { server: String },
    Diagnostics {
        uri: String,
        diagnostics: Vec<Diagnostic>,
    },
    /// A message from the server worth logging.
    Status(String),
    /// The result of a request made with [`LspClient::request`] (`None` if
    /// it failed).
    Response {
        id: RequestId,
        result: Option<Value>,
    },
    /// The server process went away.
    Exited,
}

pub struct LspClient {
    transport: Transport,
    next_id: RequestId,
    ready: bool,
    /// Notifications sent before `initialize` completed.
    queued: Vec<Value>,
}

/// The id of the `initialize` request, the first one sent.
const INITIALIZE_ID: RequestId = 1;

impl LspClient {
    /// Start the server and send `initialize`.
    pub fn start(
        program: &Path,
        args: &[String],
        root: &Path,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(root);
        let transport = Transport::spawn(cmd, wake)?;
        let mut client = Self {
            transport,
            next_id: INITIALIZE_ID,
            ready: false,
            queued: Vec::new(),
        };
        let root_uri = path_to_uri(root);
        let name = root
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".into());
        client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": {"name": "cthrough", "version": env!("CARGO_PKG_VERSION")},
                "rootUri": root_uri,
                "workspaceFolders": [{"uri": root_uri, "name": name}],
                "capabilities": {
                    "workspace": {"workspaceFolders": true, "configuration": false},
                    "textDocument": {
                        "synchronization": {"didSave": true, "dynamicRegistration": false},
                        // Hover and definition are declared ahead of use.
                        "completion": {
                            "completionItem": {"snippetSupport": false, "documentationFormat": ["plaintext"]},
                            "contextSupport": true
                        },
                        "signatureHelp": {
                            "signatureInformation": {
                                "documentationFormat": ["plaintext"],
                                "parameterInformation": {"labelOffsetSupport": true},
                                "activeParameterSupport": true
                            },
                            "contextSupport": true
                        },
                        "hover": {"contentFormat": ["plaintext"]},
                        "definition": {"linkSupport": false}
                    }
                }
            }),
        );
        Ok(client)
    }

    /// Has the server finished initializing? Requests must wait for this.
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// Send a request; the response arrives as [`LspEvent::Response`].
    pub fn request(&mut self, method: &str, params: Value) -> RequestId {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// Send a notification. Document notifications are queued until the
    /// server finished initializing.
    pub fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if self.ready || method == "initialized" || method == "exit" {
            self.send(msg);
        } else {
            self.queued.push(msg);
        }
    }

    fn send(&self, msg: Value) {
        let _ = self.transport.outgoing.send(msg);
    }

    pub fn did_open(&mut self, uri: &str, lang: Lang, version: i32, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": lang.lsp_id(), "version": version, "text": text}}),
        );
    }

    pub fn did_change(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}),
        );
    }

    pub fn did_save(&mut self, uri: &str) {
        self.notify(
            "textDocument/didSave",
            json!({"textDocument": {"uri": uri}}),
        );
    }

    pub fn did_close(&mut self, uri: &str) {
        self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        );
    }

    /// Drain everything the server sent since the last call.
    pub fn poll(&mut self) -> Vec<LspEvent> {
        let mut events = Vec::new();
        while let Ok(incoming) = self.transport.incoming.try_recv() {
            match incoming {
                Incoming::Message(msg) => self.handle(msg, &mut events),
                Incoming::Closed => {
                    self.ready = false;
                    events.push(LspEvent::Exited);
                }
            }
        }
        events
    }

    fn handle(&mut self, msg: Value, events: &mut Vec<LspEvent>) {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        match (method, id) {
            // Response to one of our requests.
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { return };
                let result = match msg.get("error") {
                    Some(err) => {
                        log::debug!("request {id} failed: {err}");
                        None
                    }
                    None => Some(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                if id != INITIALIZE_ID {
                    events.push(LspEvent::Response { id, result });
                    return;
                }
                let Some(res) = result else {
                    events.push(LspEvent::Status("initialize failed".into()));
                    return;
                };
                self.notify("initialized", json!({}));
                self.ready = true;
                for queued in std::mem::take(&mut self.queued) {
                    self.send(queued);
                }
                let server = res.pointer("/serverInfo/name").and_then(Value::as_str);
                events.push(LspEvent::Ready {
                    server: server.unwrap_or("language server").to_string(),
                });
            }
            // Request from the server (workDoneProgress/create,
            // registerCapability, ...): answer so it never blocks on us.
            (Some(_), Some(id)) => {
                self.send(json!({"jsonrpc": "2.0", "id": id, "result": null}));
            }
            // Notification from the server.
            (Some(method), None) => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                match method {
                    "textDocument/publishDiagnostics" => {
                        let uri = params
                            .get("uri")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let diagnostics = params
                            .get("diagnostics")
                            .and_then(Value::as_array)
                            .map(|arr| arr.iter().filter_map(Diagnostic::from_lsp).collect())
                            .unwrap_or_default();
                        events.push(LspEvent::Diagnostics { uri, diagnostics });
                    }
                    "window/showMessage" | "window/logMessage" => {
                        let ty = params.get("type").and_then(Value::as_i64).unwrap_or(4);
                        let text = params.get("message").and_then(Value::as_str).unwrap_or("");
                        if method == "window/showMessage" || ty <= 2 {
                            events.push(LspEvent::Status(text.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            (None, None) => {}
        }
    }

    /// Ask the server to exit, then make sure it does.
    pub fn shutdown(mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        std::thread::sleep(Duration::from_millis(200));
        let _ = self.transport.child.kill();
        let _ = self.transport.child.wait();
    }
}

pub fn path_to_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("file://{}", path.display()))
}

pub fn uri_to_path(uri: &str) -> Option<std::path::PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// End-to-end against a real clangd (skipped when none is on PATH):
    /// a missing header is reported as an include error, and fixing the
    /// text via didChange clears it.
    #[test]
    fn clangd_reports_and_clears_include_error() {
        let Ok(clangd) = which::which("clangd") else {
            eprintln!("clangd not on PATH; skipping");
            return;
        };
        let dir = crate::testutil::TempDir::new("lsp");
        let bad = "#include \"definitely_missing.h\"\nint main(void) { return 0; }\n";
        let file = dir.write("main.c", bad);
        let uri = path_to_uri(&std::fs::canonicalize(&file).unwrap());

        let mut client = LspClient::start(&clangd, &["--log=error".into()], &dir, || {}).unwrap();
        client.did_open(&uri, Lang::C, 1, bad);

        let wait_for = |client: &mut LspClient, pred: &dyn Fn(&[Diagnostic]) -> bool| -> bool {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                for ev in client.poll() {
                    if let LspEvent::Diagnostics {
                        uri: u,
                        diagnostics,
                    } = ev
                        && u == uri
                        && pred(&diagnostics)
                    {
                        return true;
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };

        assert!(
            wait_for(&mut client, &|d| d.iter().any(Diagnostic::is_include_error)),
            "expected an include error"
        );
        client.did_change(
            &uri,
            2,
            "#include <stddef.h>\nint main(void) { return 0; }\n",
        );
        assert!(
            wait_for(&mut client, &|d| d.is_empty()),
            "expected diagnostics to clear"
        );
        client.shutdown();
    }
}
