//! Signature help: the function and parameter list shown above the cursor
//! while typing a call (`textDocument/signatureHelp`). `App` sends the
//! requests, the editor decides when and paints the popup.

use std::ops::Range;

use serde_json::Value;

/// One function signature with the parameter the cursor is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    /// e.g. `gpio_put(uint gpio, bool value) -> void`.
    pub label: String,
    /// Byte ranges of the parameters in `label`.
    pub params: Vec<Range<usize>>,
    /// Index into `params`.
    pub active: Option<usize>,
    /// One-line summary from the doc comment (`\brief`, or its first
    /// paragraph); may be empty.
    pub summary: String,
    /// The doc comment's `\param` text for each parameter (may be empty).
    pub param_docs: Vec<String>,
}

impl Signature {
    /// Byte range of the active parameter in `label`.
    pub fn active_range(&self) -> Option<Range<usize>> {
        self.params.get(self.active?).cloned()
    }

    /// The active parameter's name and `\param` text, if documented.
    pub fn active_doc(&self) -> Option<(&str, &str)> {
        let i = self.active?;
        let doc = self.param_docs.get(i).filter(|d| !d.is_empty())?;
        Some((param_name(&self.label[self.params[i].clone()]), doc))
    }
}

/// The name in a parameter label: `uart_inst_t *uart` → `uart`.
fn param_name(label: &str) -> &str {
    let label = label.split('[').next().unwrap_or(label).trim_end();
    let start = label
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    &label[start..]
}

/// What the editor asks `App` to request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trigger {
    /// Cursor (char index) at the time of the request.
    pub cursor: usize,
    /// `(` or `,` when typing one of those asked for it.
    pub character: Option<char>,
    /// A signature is already showing (cursor moved or text changed).
    pub retrigger: bool,
}

impl Trigger {
    /// `SignatureHelpContext` for the request.
    pub fn context(&self) -> Value {
        match self.character {
            Some(c) => serde_json::json!({
                "triggerKind": 2,
                "triggerCharacter": c.to_string(),
                "isRetrigger": self.retrigger,
            }),
            None => serde_json::json!({
                "triggerKind": if self.retrigger { 3 } else { 1 },
                "isRetrigger": self.retrigger,
            }),
        }
    }
}

/// Byte offset of UTF-16 offset `units` in `s`.
fn byte_of_utf16(s: &str, units: u64) -> Option<usize> {
    let mut n = 0u64;
    for (i, c) in s.char_indices() {
        if n >= units {
            return Some(i);
        }
        n += c.len_utf16() as u64;
    }
    (n >= units).then_some(s.len())
}

/// A doc comment as clangd passes it on (doxygen commands left in, as in
/// pico-sdk): the summary and the `\param` texts by name.
fn parse_doc(doc: Option<&Value>) -> (String, Vec<(String, String)>) {
    let text = match doc {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Object(m)) => m.get("value").and_then(Value::as_str).unwrap_or(""),
        _ => "",
    };
    let mut summary: Vec<&str> = Vec::new();
    let mut summary_done = false;
    let mut params: Vec<(String, Vec<&str>)> = Vec::new();
    // What plain lines continue: the summary or the last `\param`.
    let mut in_param = false;
    for line in text.lines().map(str::trim) {
        let command = line
            .strip_prefix('\\')
            .or_else(|| line.strip_prefix('@'))
            .map(|rest| {
                // Command name, then the rest (`param[in] a x` → `param`, `[in] a x`).
                let end = rest
                    .find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            });
        match command {
            Some(("brief" | "short", rest)) if !summary_done => {
                summary = vec![rest.trim()];
                in_param = false;
            }
            Some(("param", rest)) => {
                let rest = rest.trim_start();
                // `\param[in] name text`
                let rest = rest
                    .strip_prefix('[')
                    .and_then(|r| r.split_once(']'))
                    .map_or(rest, |(_, r)| r.trim_start());
                let (name, doc) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                params.push((name.to_string(), vec![doc.trim()]));
                in_param = true;
                summary_done |= !summary.is_empty();
            }
            Some(_) => {
                in_param = false;
                summary_done |= !summary.is_empty();
            }
            None if line.is_empty() => {
                in_param = false;
                summary_done |= !summary.is_empty();
            }
            None if in_param => params.last_mut().expect("in a param").1.push(line),
            None if !summary_done => summary.push(line),
            None => {}
        }
    }
    let join = |parts: &[&str]| clean(&parts.join(" "));
    let params = params
        .into_iter()
        .map(|(name, parts)| (name, join(&parts)))
        .collect();
    (join(&summary), params)
}

/// Drop inline doxygen markup (`\ref uart0` → `uart0`) and extra spaces.
fn clean(s: &str) -> String {
    s.split_whitespace()
        .filter(|w| {
            !matches!(
                *w,
                "\\ref"
                    | "@ref"
                    | "\\p"
                    | "@p"
                    | "\\c"
                    | "@c"
                    | "\\a"
                    | "@a"
                    | "\\b"
                    | "@b"
                    | "\\e"
                    | "@e"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a `SignatureHelp` reply; `None` when there is nothing to show
/// (clangd answers `null` once the cursor is outside any call).
pub fn parse(result: &Value) -> Option<Signature> {
    let sigs = result.get("signatures")?.as_array()?;
    let index = result
        .get("activeSignature")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let sig = sigs.get(index).or_else(|| sigs.first())?;
    let label = sig.get("label")?.as_str()?.to_string();
    let mut params = Vec::new();
    let mut search_from = 0;
    for p in sig
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let range = match p.get("label") {
            Some(Value::Array(offsets)) => {
                let (Some(a), Some(b)) = (
                    offsets.first().and_then(Value::as_u64),
                    offsets.get(1).and_then(Value::as_u64),
                ) else {
                    continue;
                };
                match (byte_of_utf16(&label, a), byte_of_utf16(&label, b)) {
                    (Some(a), Some(b)) if a <= b => a..b,
                    _ => continue,
                }
            }
            Some(Value::String(s)) if !s.is_empty() => {
                let Some(at) = label[search_from..].find(s.as_str()) else {
                    continue;
                };
                search_from + at..search_from + at + s.len()
            }
            _ => continue,
        };
        search_from = range.end;
        params.push(range);
    }
    let active = sig
        .get("activeParameter")
        .or_else(|| result.get("activeParameter"))
        .and_then(Value::as_u64)
        .map(|a| a as usize)
        .filter(|&a| a < params.len());
    let (summary, documented) = parse_doc(sig.get("documentation"));
    let param_docs = params
        .iter()
        .map(|r| {
            let name = param_name(&label[r.clone()]);
            documented
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, d)| d.clone())
                .unwrap_or_default()
        })
        .collect();
    Some(Signature {
        label,
        params,
        active,
        summary,
        param_docs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_offset_labels_and_active_parameter() {
        let reply = json!({
            "activeSignature": 0,
            "activeParameter": 1,
            "signatures": [{
                "label": "gpio_put(uint gpio, bool value) -> void",
                "parameters": [{"label": [9, 18]}, {"label": [20, 30]}],
                "documentation": {"kind": "plaintext", "value": "\\brief Drive a single GPIO high/low\n\\ingroup hardware_gpio\n\\param gpio GPIO number\n\\param value If false clear the GPIO, otherwise set it."},
            }],
        });
        let sig = parse(&reply).unwrap();
        assert_eq!(sig.label, "gpio_put(uint gpio, bool value) -> void");
        assert_eq!(&sig.label[sig.params[0].clone()], "uint gpio");
        assert_eq!(&sig.label[sig.active_range().unwrap()], "bool value");
        assert_eq!(sig.summary, "Drive a single GPIO high/low");
        assert_eq!(
            sig.active_doc(),
            Some(("value", "If false clear the GPIO, otherwise set it."))
        );
    }

    #[test]
    fn utf16_offsets_and_string_labels() {
        // `é` is 2 bytes but 1 UTF-16 unit.
        let reply = json!({
            "signatures": [{
                "label": "f(int é, int b)",
                "parameters": [{"label": [2, 7]}, {"label": [9, 14]}],
                "activeParameter": 0,
            }],
            "activeParameter": 1,
        });
        let sig = parse(&reply).unwrap();
        assert_eq!(&sig.label[sig.active_range().unwrap()], "int é");
        assert_eq!(&sig.label[sig.params[1].clone()], "int b");

        let reply = json!({
            "signatures": [{"label": "g(int a, int a2)", "parameters": [{"label": "int a"}, {"label": "int a2"}]}],
            "activeParameter": 1,
        });
        let sig = parse(&reply).unwrap();
        assert_eq!(sig.params, vec![2..7, 9..15]);
        assert_eq!(sig.active, Some(1));
        assert_eq!(sig.summary, "");
        assert_eq!(sig.active_doc(), None);
    }

    #[test]
    fn doxygen_docs_as_pico_sdk_writes_them() {
        // clangd 21's documentation for pico-sdk's uart_init, verbatim.
        let doc = "\\brief Initialise a UART\n\\ingroup hardware_uart\nPut the UART into a known state, and enable it. Must be called before other functions.\nThis function always enables the FIFOs.\n\\note There is no guarantee\nand this function will return the configured baud rate.\n\\param uart UART instance. \\ref uart0 or \\ref uart1\n\\param baudrate Baudrate of UART in Hz\n\\return Actual set baudrate";
        let reply = json!({"signatures": [{
            "label": "uart_init(uart_inst_t *uart, uint baudrate) -> uint",
            "parameters": [{"label": [10, 27]}, {"label": [29, 42]}],
            "documentation": {"kind": "plaintext", "value": doc},
        }], "activeParameter": 0});
        let sig = parse(&reply).unwrap();
        assert_eq!(sig.summary, "Initialise a UART");
        assert_eq!(
            sig.active_doc(),
            Some(("uart", "UART instance. uart0 or uart1"))
        );
        assert_eq!(sig.param_docs[1], "Baudrate of UART in Hz");

        // No `\brief`: the first paragraph, skipping commands before it.
        let (summary, params) = parse_doc(Some(&json!(
            "Add two numbers.\nFast.\n\nMore detail.\n@param[in] a first"
        )));
        assert_eq!(summary, "Add two numbers. Fast.");
        assert_eq!(params, vec![("a".to_string(), "first".to_string())]);
    }

    #[test]
    fn nothing_to_show() {
        assert_eq!(parse(&Value::Null), None);
        assert_eq!(parse(&json!({"signatures": []})), None);
    }
}
