//! clangd glue: starting it, sending edits and requests, handling replies.

use super::*;

/// Send a document's unsent edits to clangd now (requests must see the
/// current text, not the debounced one).
pub(super) fn send_pending_change(lsp: &mut LspClient, doc: &mut Document) {
    if doc.lsp_pending {
        doc.version += 1;
        doc.lsp_pending = false;
        lsp.did_change(&doc.uri, doc.version, &doc.text);
    }
}

/// Send a position request (`textDocument/completion`, `signatureHelp`, ...)
/// at char index `cursor`. Flushes pending edits first: clangd must answer
/// on the current text, not the debounced one.
fn request_at(
    lsp: &mut LspClient,
    doc: &mut Document,
    method: &str,
    cursor: usize,
    context: Option<serde_json::Value>,
) -> RequestId {
    send_pending_change(lsp, doc);
    let pos = LineIndex::new(&doc.text).lsp_of(&doc.text, byte_index(&doc.text, cursor));
    let mut params = serde_json::json!({
        "textDocument": {"uri": doc.uri},
        "position": {"line": pos.line, "character": pos.character},
    });
    if let Some(context) = context {
        params["context"] = context;
    }
    lsp.request(method, params)
}

/// Quiet time after the last keystroke before the text is sent to clangd.
const DID_CHANGE_DEBOUNCE: Duration = Duration::from_millis(300);
/// New diagnostics are only shown after this much quiet time; fixed ones
/// disappear as soon as clangd reports them gone.
const DIAGNOSTICS_HOLD: Duration = Duration::from_millis(2000);

/// A signature help request in flight.
#[derive(Clone, Copy)]
pub(super) struct SignatureReq {
    id: RequestId,
    doc: DocId,
    /// Cursor (char index) and document version the request was sent for.
    cursor: usize,
    version: i32,
}

impl App {
    pub(super) fn start_lsp(&mut self) {
        let (Some(root), Some(db_dir)) =
            (self.root().map(Path::to_path_buf), self.compile_db_dir())
        else {
            return;
        };
        let Some(clangd) = self.tc.clangd.clone() else {
            self.lsp_status = "clangd not found: install it or set `clangd` in config.toml".into();
            return;
        };
        self.completion_req = None;
        self.signature_req = None;
        let args = self.tc.clangd_args(&db_dir);
        self.log_line(format!("starting {} {}", clangd.display(), args.join(" ")));
        match LspClient::start(&clangd, &args, &root, self.wake()) {
            Ok(mut client) => {
                for doc in self.docs.values_mut() {
                    let Some(lang) = doc.lang else { continue };
                    doc.version += 1;
                    doc.lsp_pending = false;
                    client.did_open(&doc.uri, lang, doc.version, &doc.text);
                    doc.built = false;
                }
                self.lsp = Some(client);
                self.lsp_status = "clangd starting…".into();
            }
            Err(e) => {
                self.lsp_status = "clangd failed to start".into();
                self.log_line(format!("failed to start clangd: {e}"));
            }
        }
    }

    pub(super) fn restart_lsp(&mut self) {
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
        for doc in self.docs.values_mut() {
            doc.set_diagnostics(Vec::new(), Duration::ZERO);
        }
        self.start_lsp();
    }

    pub(super) fn poll_lsp(&mut self) {
        let Some(lsp) = self.lsp.as_mut() else { return };
        let events = lsp.poll();
        for event in events {
            match event {
                LspEvent::Ready { server } => {
                    self.lsp_status = format!("{server} ready");
                    self.log_line(format!("{server} initialized"));
                }
                LspEvent::Diagnostics {
                    uri,
                    mut diagnostics,
                } => {
                    if self.cfg.hide_unused_includes {
                        diagnostics.retain(|d| d.code.as_deref() != Some("unused-includes"));
                    }
                    let Some(path) = uri_to_path(&uri) else {
                        continue;
                    };
                    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                    if let Some(doc) = self.docs.values_mut().find(|d| d.canonical == canonical) {
                        doc.set_diagnostics(diagnostics, DIAGNOSTICS_HOLD);
                        // The first diagnostics mean clangd has parsed the file
                        // with its headers. A completion answered before that
                        // came from clangd's fallback (no headers): ask again.
                        if !std::mem::replace(&mut doc.built, true)
                            && doc.completion.is_some()
                            && doc.completion_wanted.is_none()
                        {
                            doc.completion_wanted = Some(completion::Trigger {
                                cursor: doc.cursor_char,
                                character: None,
                            });
                        }
                    }
                }
                LspEvent::Status(s) => {
                    self.log_line(format!("clangd: {s}"));
                    self.lsp_status = format!("clangd: {s}");
                }
                LspEvent::Response { id, result } => {
                    if let Some((req, doc_id)) = self.completion_req
                        && req == id
                    {
                        self.completion_req = None;
                        if let Some(value) = result {
                            self.apply_completion(doc_id, &value);
                        }
                    } else if let Some(req) = self.signature_req
                        && req.id == id
                    {
                        self.signature_req = None;
                        self.apply_signature(req, result);
                    } else if let Some((_, from)) =
                        self.definition_req.take_if(|(req, _)| *req == id)
                    {
                        match result.as_ref().and_then(navigation::parse_location) {
                            Some((path, pos)) => self.go_to_definition(from, &path, pos),
                            None => self.status = "No definition found".into(),
                        }
                    }
                }
                LspEvent::Exited => {
                    self.completion_req = None;
                    self.signature_req = None;
                    self.definition_req = None;
                    self.lsp_status = "clangd exited".into();
                    self.log_line("clangd exited");
                    self.lsp = None;
                    break;
                }
            }
        }
    }

    /// Send the completion request an editor asked for. One request is in
    /// flight at a time; typing meanwhile just updates the wanted request,
    /// which goes out when the reply arrives.
    pub(super) fn request_completion(&mut self) {
        // While clangd starts, the wanted request waits.
        let Some(lsp) = self.lsp.as_mut().filter(|l| l.is_ready()) else {
            return;
        };
        if self.completion_req.is_some() {
            return;
        }
        let Some((doc, trigger)) = self.docs.values_mut().find_map(|d| {
            let trigger = d.completion_wanted.take()?;
            Some((d, trigger))
        }) else {
            return;
        };
        if !doc.is_c_like() {
            doc.completion = None;
            return;
        }
        let id = request_at(
            lsp,
            doc,
            "textDocument/completion",
            trigger.cursor,
            Some(trigger.context()),
        );
        self.completion_req = Some((id, doc.id));
    }

    /// Send the go-to-definition request an editor asked for (Ctrl+B). One at
    /// a time; asking again meanwhile does nothing.
    pub(super) fn request_definition(&mut self) {
        let Some(id) = self
            .docs
            .values_mut()
            .find_map(|d| std::mem::take(&mut d.definition_wanted).then_some(d.id))
        else {
            return;
        };
        let Some(from) = self.current_pos() else {
            return;
        };
        let doc = self.docs.get_mut(&id).expect("found above");
        let Some(lsp) = self.lsp.as_mut().filter(|l| l.is_ready()) else {
            self.status = "clangd is not ready".into();
            return;
        };
        if self.definition_req.is_some() || !doc.is_c_like() {
            return;
        }
        let cursor = doc.cursor_char;
        let req = request_at(lsp, doc, "textDocument/definition", cursor, None);
        self.definition_req = Some((req, from));
    }

    /// Send the signature help request an editor asked for (same pattern as
    /// [`Self::request_completion`]).
    pub(super) fn request_signature(&mut self) {
        let Some(lsp) = self.lsp.as_mut().filter(|l| l.is_ready()) else {
            return;
        };
        if self.signature_req.is_some() {
            return;
        }
        let Some((doc, trigger)) = self.docs.values_mut().find_map(|d| {
            let trigger = d.signature_wanted.take()?;
            Some((d, trigger))
        }) else {
            return;
        };
        if !doc.is_c_like() {
            doc.signature = None;
            return;
        }
        let id = request_at(
            lsp,
            doc,
            "textDocument/signatureHelp",
            trigger.cursor,
            Some(trigger.context()),
        );
        self.signature_req = Some(SignatureReq {
            id,
            doc: doc.id,
            cursor: trigger.cursor,
            version: doc.version,
        });
    }

    /// A signature help reply. If the cursor or text moved on while clangd
    /// was answering (e.g. `f(x);` typed before the first reply), the hint is
    /// for the old spot: ask again for the current one instead.
    pub(super) fn apply_signature(&mut self, req: SignatureReq, result: Option<serde_json::Value>) {
        let Some(doc) = self.docs.get_mut(&req.doc) else {
            return;
        };
        let sig = result.and_then(|value| signature::parse(&value));
        let stale = doc.cursor_char != req.cursor || doc.version != req.version || doc.lsp_pending;
        if !stale {
            doc.signature = sig;
        } else if sig.is_some() && doc.signature_wanted.is_none() {
            doc.signature_wanted = Some(signature::Trigger {
                cursor: doc.cursor_char,
                character: None,
                retrigger: doc.signature.is_some(),
            });
        }
        self.ctx.request_repaint();
    }

    /// A completion reply: fill the document's session (if still open).
    pub(super) fn apply_completion(&mut self, doc_id: DocId, value: &serde_json::Value) {
        let Some(doc) = self.docs.get_mut(&doc_id) else {
            return;
        };
        // The open file counts with its unsaved text (new functions, locals).
        let local = doc.declared_names();
        let symbols = &self.symbols;
        let (start, items) = completion::parse(value, &doc.text, doc.cursor_char, |name| {
            local.contains(name) || symbols.contains(name)
        });
        let Some(session) = doc.completion.as_mut() else {
            return;
        };
        if completion::prefix_ok(&doc.text, start, doc.cursor_char) {
            session.start = start;
        }
        session.items = items;
        session.selected = 0;
        self.ctx.request_repaint();
    }

    /// Send debounced didChange notifications.
    pub(super) fn flush_changes(&mut self) {
        let Some(lsp) = self.lsp.as_mut() else { return };
        let mut next_wake: Option<Duration> = None;
        for doc in self
            .docs
            .values_mut()
            .filter(|d| d.lsp_pending && d.is_c_like())
        {
            let elapsed = doc.last_edit.elapsed();
            if elapsed >= DID_CHANGE_DEBOUNCE {
                doc.version += 1;
                doc.lsp_pending = false;
                lsp.did_change(&doc.uri, doc.version, &doc.text);
            } else {
                let wait = DID_CHANGE_DEBOUNCE - elapsed;
                next_wake = Some(next_wake.map_or(wait, |w| w.min(wait)));
            }
        }
        if let Some(wait) = next_wake {
            self.ctx.request_repaint_after(wait);
        }
    }

    /// Show diagnostics that were held back while typing.
    pub(super) fn release_held_diagnostics(&mut self) {
        let wake = self
            .docs
            .values_mut()
            .filter_map(|d| d.release_held(DIAGNOSTICS_HOLD))
            .min();
        if let Some(wait) = wake {
            self.ctx.request_repaint_after(wait);
        }
    }
}
