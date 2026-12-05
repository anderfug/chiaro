//! A small, generic LSP client: request ids, notification routing and the
//! document-sync messages the editor needs. Responses are handed back to
//! the app as [`LspEvent::Response`] tagged with the request method, so new
//! features (completion, hover, ...) only need a `request` call plus a match
//! arm in the app.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::transport::{Incoming, Transport};
use crate::diagnostics::Diagnostic;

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
    /// Background work progress (`None` = finished).
    Progress(Option<String>),
    /// A response to a request made with [`LspClient::request`].
    Response {
        id: RequestId,
        method: String,
        result: Result<Value, Value>,
    },
    /// The server process went away.
    Exited,
}

pub struct LspClient {
    transport: Transport,
    next_id: RequestId,
    pending: HashMap<RequestId, String>,
    ready: bool,
    /// Notifications sent before `initialize` completed.
    queued: Vec<Value>,
    progress: HashMap<String, String>,
}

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
            next_id: 1,
            pending: HashMap::new(),
            ready: false,
            queued: Vec::new(),
            progress: HashMap::new(),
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
                    "general": {"positionEncodings": ["utf-16"]},
                    "window": {"workDoneProgress": true},
                    "workspace": {"workspaceFolders": true, "configuration": false},
                    "textDocument": {
                        "synchronization": {"didSave": true, "dynamicRegistration": false},
                        "publishDiagnostics": {"relatedInformation": false, "codeDescriptionSupport": true},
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
        self.pending.insert(id, method.to_string());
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

    pub fn did_open(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": language_id(uri), "version": version, "text": text}}),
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
                let Some(method) = self.pending.remove(&id) else {
                    return;
                };
                let result = match msg.get("error") {
                    Some(err) => Err(err.clone()),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                if method == "initialize" {
                    match &result {
                        Ok(res) => {
                            let server = res
                                .pointer("/serverInfo/name")
                                .and_then(Value::as_str)
                                .unwrap_or("language server");
                            // clangd reports e.g. "Ubuntu clangd version 21.1.8 (6ubuntu1) linux+grpc ...":
                            // keep just the version number.
                            let raw = res
                                .pointer("/serverInfo/version")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let version = raw
                                .split_once("version ")
                                .map_or(raw, |(_, rest)| rest)
                                .split_whitespace()
                                .next()
                                .unwrap_or("");
                            self.notify("initialized", json!({}));
                            self.ready = true;
                            for queued in std::mem::take(&mut self.queued) {
                                self.send(queued);
                            }
                            events.push(LspEvent::Ready {
                                server: format!("{server} {version}").trim().to_string(),
                            });
                        }
                        Err(e) => events.push(LspEvent::Status(format!("initialize failed: {e}"))),
                    }
                    return;
                }
                events.push(LspEvent::Response { id, method, result });
            }
            // Request from the server: answer so it never blocks on us.
            (Some(method), Some(id)) => {
                let result = match method {
                    "workspace/configuration" => {
                        let n = msg
                            .pointer("/params/items")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    "workspace/workspaceFolders" => Value::Null,
                    _ => Value::Null, // workDoneProgress/create, registerCapability, ...
                };
                self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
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
                    "$/progress" => {
                        if let Some(progress) = self.progress_update(&params) {
                            events.push(LspEvent::Progress(progress));
                        }
                    }
                    _ => {}
                }
            }
            (None, None) => {}
        }
    }

    fn progress_update(&mut self, params: &Value) -> Option<Option<String>> {
        let token = match params.get("token")? {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let value = params.get("value")?;
        match value.get("kind").and_then(Value::as_str)? {
            "begin" => {
                let title = value
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("working");
                self.progress.insert(token, title.to_string());
                Some(Some(format!("{title}…")))
            }
            "report" => {
                let title = self.progress.get(&token).cloned().unwrap_or_default();
                let pct = value
                    .get("percentage")
                    .and_then(Value::as_u64)
                    .map(|p| format!(" {p}%"))
                    .unwrap_or_default();
                let msg = value
                    .get("message")
                    .and_then(Value::as_str)
                    .map(|m| format!(" {m}"))
                    .unwrap_or_default();
                Some(Some(format!("{title}{pct}{msg}")))
            }
            "end" => {
                self.progress.remove(&token);
                self.progress.is_empty().then_some(None)
            }
            _ => None,
        }
    }

    /// Polite shutdown: `shutdown` request, `exit` notification, then kill
    /// the process if it lingers.
    pub fn shutdown(mut self) {
        let id = self.request("shutdown", Value::Null);
        let deadline = Instant::now() + Duration::from_millis(500);
        'wait: while Instant::now() < deadline {
            match self
                .transport
                .incoming
                .recv_timeout(Duration::from_millis(50))
            {
                Ok(Incoming::Message(m)) if m.get("id").and_then(Value::as_i64) == Some(id) => {
                    break 'wait;
                }
                Ok(Incoming::Closed) => break 'wait,
                _ => {}
            }
        }
        self.notify("exit", Value::Null);
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.transport.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.transport.child.kill();
        let _ = self.transport.child.wait();
    }
}

fn language_id(uri: &str) -> &'static str {
    let lower = uri.to_ascii_lowercase();
    if [".cpp", ".cc", ".cxx", ".hpp", ".hh", ".hxx"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        "cpp"
    } else {
        "c"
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

    /// End-to-end against a real clangd (skipped when none is on PATH):
    /// a missing header is reported as an include error, and fixing the
    /// text via didChange clears it.
    #[test]
    fn clangd_reports_and_clears_include_error() {
        let Ok(clangd) = which::which("clangd") else {
            eprintln!("clangd not on PATH; skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("cthrough-lsp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.c");
        let bad = "#include \"definitely_missing.h\"\nint main(void) { return 0; }\n";
        std::fs::write(&file, bad).unwrap();
        let uri = path_to_uri(&std::fs::canonicalize(&file).unwrap());

        let mut client = LspClient::start(&clangd, &["--log=error".into()], &dir, || {}).unwrap();
        client.did_open(&uri, 1, bad);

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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
