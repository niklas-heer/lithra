//! Morrow's language server, with knowledge of Lithra packages and settings.
//!
//! The server handles one message at a time. A reader notes each request before
//! forwarding it, and a writer adds Lithra results to the matching reply.
use lithra::os::{
    Available, Problem, available, listed_packages, package_at, problems, settings_at,
};
use morrow_lsp::{
    json::JsonValue,
    pos::{self, Encoding, Position},
    rpc::{self, Frame},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, BufRead, Error, Read, Write},
    ops::Range,
    path::PathBuf,
};

pub(super) fn run_stdio() -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock())
}

fn serve(input: impl BufRead, output: impl Write) -> io::Result<()> {
    let session = RefCell::new(Session {
        packages: available()?,
        encoding: Encoding::Utf16,
        documents: BTreeMap::new(),
        pending: BTreeMap::new(),
    });
    morrow_lsp::run_with_io(
        Requests {
            input,
            session: &session,
            frame: Vec::new(),
            read: 0,
        },
        Replies {
            output,
            session: &session,
            frame: Vec::new(),
        },
    )
}

enum Request {
    Initialize,
    Completion(String, usize),
    Hover(String, usize),
    Actions(String, Range<usize>),
}

struct Session {
    packages: Vec<Available>,
    encoding: Encoding,
    documents: BTreeMap<String, String>,
    pending: BTreeMap<String, Request>,
}

struct Requests<'a, R> {
    input: R,
    session: &'a RefCell<Session>,
    frame: Vec<u8>,
    read: usize,
}

impl<R: BufRead> Read for Requests<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.fill_buf()?.read(buffer)?;
        self.consume(count);
        Ok(count)
    }
}

impl<R: BufRead> BufRead for Requests<'_, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.read >= self.frame.len() {
            self.frame.clear();
            self.read = 0;
            match rpc::read_message(&mut self.input)? {
                Frame::Eof => {}
                Frame::Message(text) => {
                    if let Ok(message) = serde_json::from_str(&text) {
                        self.session.borrow_mut().observe(&message);
                    }
                    rpc::write_message(&mut self.frame, &text)?;
                }
                // Let the server report malformed framing in its usual form.
                Frame::Invalid(_) => self.frame.extend(b"Content-Length: invalid\r\n\r\n"),
            }
        }
        Ok(self.frame.get(self.read..).unwrap_or_default())
    }

    fn consume(&mut self, count: usize) {
        self.read = self.read.saturating_add(count);
    }
}

struct Replies<'a, W> {
    output: W,
    session: &'a RefCell<Session>,
    frame: Vec<u8>,
}

impl<W: Write> Write for Replies<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.frame.extend_from_slice(data);
        Ok(data.len())
    }

    /// The server flushes once after each complete message.
    fn flush(&mut self) -> io::Result<()> {
        let frame = std::mem::take(&mut self.frame);
        if frame.is_empty() {
            return self.output.flush();
        }
        let Frame::Message(text) = rpc::read_message(&mut frame.as_slice())? else {
            return Err(Error::other("incomplete language server message"));
        };
        let mut message = serde_json::from_str(&text)?;
        self.session.borrow_mut().extend(&mut message);
        rpc::write_message(&mut self.output, &message.to_string())
    }
}

fn position(params: &Value) -> Option<Position> {
    Position::from_json(&JsonValue::parse(&params.get("position")?.to_string()).ok()?)
}

impl Session {
    fn observe(&mut self, message: &Value) {
        let params = message.get("params").unwrap_or(&Value::Null);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let uri = params
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(id) = message.get("id") {
            if method == "initialize" {
                self.pending.insert(id.to_string(), Request::Initialize);
            } else if let Some(request) = self.request(method, uri, params) {
                self.pending.insert(id.to_string(), request);
            }
            return;
        }
        match method {
            "textDocument/didOpen" => {
                if let Some(text) = params.pointer("/textDocument/text").and_then(Value::as_str) {
                    self.documents.insert(uri.into(), text.into());
                }
            }
            "textDocument/didChange" => self.change(uri, params),
            "textDocument/didSave" => {
                if let Some(text) = params.get("text").and_then(Value::as_str) {
                    self.documents.insert(uri.into(), text.into());
                }
            }
            "textDocument/didClose" => {
                self.documents.remove(uri);
            }
            _ => {}
        }
    }

    fn change(&mut self, uri: &str, params: &Value) {
        let Some(document) = self.documents.get_mut(uri) else {
            return;
        };
        let changes = params.get("contentChanges").and_then(Value::as_array);
        for change in changes.into_iter().flatten() {
            let Some(text) = change.get("text").and_then(Value::as_str) else {
                continue;
            };
            let range = change
                .get("range")
                .and_then(|range| JsonValue::parse(&range.to_string()).ok())
                .and_then(|range| pos::offsets(document, &range, self.encoding));
            match range {
                Some((start, end)) => document.replace_range(start..end, text),
                None => text.clone_into(document),
            }
        }
    }

    fn request(&self, method: &str, uri: &str, params: &Value) -> Option<Request> {
        let text = self.documents.get(uri)?;
        let offset = || Some(pos::offset(text, position(params)?, self.encoding));
        match method {
            "textDocument/completion" => Some(Request::Completion(uri.into(), offset()?)),
            "textDocument/hover" => Some(Request::Hover(uri.into(), offset()?)),
            "textDocument/codeAction" => {
                let range = JsonValue::parse(&params.get("range")?.to_string()).ok()?;
                let (start, end) = pos::offsets(text, &range, self.encoding)?;
                Some(Request::Actions(uri.into(), start..end))
            }
            _ => None,
        }
    }

    fn extend(&mut self, message: &mut Value) {
        if message.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
        {
            if let Some(params) = message.get_mut("params") {
                self.diagnose(params);
            }
            return;
        }
        let Some(request) = message
            .get("id")
            .and_then(|id| self.pending.remove(&id.to_string()))
        else {
            return;
        };
        let Some(result) = message.get_mut("result") else {
            return;
        };
        match request {
            Request::Initialize => self.initialize(result),
            Request::Completion(uri, offset) => {
                if let Some(text) = self.documents.get(&uri) {
                    self.complete(text, offset, result);
                }
            }
            Request::Hover(uri, offset) => {
                if let Some(found) = self
                    .documents
                    .get(&uri)
                    .and_then(|text| self.describe(text, offset))
                {
                    *result = found;
                }
            }
            Request::Actions(uri, range) => {
                if let Some(text) = self.documents.get(&uri)
                    && let Some(actions) = result.as_array_mut()
                {
                    for problem in recipe_problems(&uri, text) {
                        actions.extend(self.fix(&uri, text, &range, &problem));
                    }
                }
            }
        }
    }

    fn initialize(&mut self, result: &mut Value) {
        if result
            .pointer("/capabilities/positionEncoding")
            .and_then(Value::as_str)
            == Some("utf-8")
        {
            self.encoding = Encoding::Utf8;
        }
        // Open package completion as soon as someone types a quote.
        if let Some(characters) = result
            .pointer_mut("/capabilities/completionProvider/triggerCharacters")
            .and_then(Value::as_array_mut)
        {
            characters.push("\"".into());
        }
    }

    fn range(&self, text: &str, span: &Range<usize>) -> Value {
        serde_json::from_str(&pos::range(text, span.start, span.end, self.encoding).to_json())
            .unwrap_or_default()
    }

    fn diagnostic(&self, text: &str, problem: &Problem) -> Value {
        let message = problem.help.as_ref().map_or_else(
            || problem.message.clone(),
            |help| format!("{}\nhelp: {help}", problem.message),
        );
        json!({
            "range": self.range(text, &problem.span.clone().unwrap_or_default()),
            "severity": 1,
            "code": problem.code,
            "source": "lithra",
            "message": message,
        })
    }

    fn diagnose(&self, params: &mut Value) {
        let Some(uri) = params.get("uri").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        if let Some(text) = self.documents.get(&uri)
            && let Some(list) = params.get_mut("diagnostics").and_then(Value::as_array_mut)
        {
            list.extend(
                recipe_problems(&uri, text)
                    .iter()
                    .map(|problem| self.diagnostic(text, problem)),
            );
        }
    }

    fn complete(&self, text: &str, offset: usize, result: &mut Value) {
        if let Some(literal) = package_at(text, offset) {
            let start = literal.span.start.saturating_add(1);
            // Replace the rest of the name, but leave text after an unfinished string.
            let tail = text
                .get(offset..literal.span.end)
                .unwrap_or_default()
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || b"+.-".contains(c))
                .count();
            let range = self.range(text, &(start..offset.saturating_add(tail)));
            let used = listed_packages(text);
            let items: Vec<_> = self
                .packages
                .iter()
                .filter(|pkg| pkg.name == literal.value || !used.iter().any(|n| n == pkg.name))
                .map(|pkg| {
                    // Typing rg also finds ripgrep.
                    let filter = [&[pkg.name], pkg.aliases].concat().join(" ");
                    json!({
                        "label": pkg.name,
                        "kind": 9,
                        "detail": pkg.version,
                        "documentation": { "kind": "markdown", "value": document(pkg) },
                        "filterText": filter,
                        "textEdit": { "range": range, "newText": pkg.name },
                    })
                })
                .collect();
            *result = json!({ "isIncomplete": false, "items": items });
            return;
        }
        if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
            for setting in settings_at(text, offset).into_iter().rev() {
                items.insert(
                    0,
                    json!({
                        "label": setting.name,
                        "kind": 5,
                        "detail": setting.kind,
                        "documentation": setting.help,
                        "insertText": format!("{}: ", setting.name),
                        "sortText": format!("!{}", setting.name),
                    }),
                );
            }
        }
    }

    fn describe(&self, text: &str, offset: usize) -> Option<Value> {
        let literal = package_at(text, offset)?;
        let pkg = self.packages.iter().find(|p| p.name == literal.value)?;
        Some(json!({
            "contents": { "kind": "markdown", "value": document(pkg) },
            "range": self.range(text, &literal.span),
        }))
    }

    fn fix(
        &self,
        uri: &str,
        text: &str,
        selected: &Range<usize>,
        problem: &Problem,
    ) -> Option<Value> {
        let name = problem.replacement?;
        let span = problem.span.clone()?;
        if span.start > selected.end || selected.start > span.end {
            return None;
        }
        let mut changes = serde_json::Map::new();
        changes.insert(
            uri.into(),
            json!([{ "range": self.range(text, &span), "newText": format!("\"{name}\"") }]),
        );
        Some(json!({
            "title": format!("Use {name}"),
            "kind": "quickfix",
            "isPreferred": true,
            "diagnostics": [self.diagnostic(text, problem)],
            "edit": { "changes": changes },
        }))
    }
}

fn document(pkg: &Available) -> String {
    let mut text = format!("**{}** {}\n\n{}.", pkg.name, pkg.version, pkg.summary);
    if !pkg.dependencies.is_empty() {
        text.push_str("\n\nAlso locks ");
        text.push_str(&pkg.dependencies.join(", "));
        text.push('.');
    }
    text
}

/// Skip other Morrow files, such as generated bindings and native package recipes.
fn recipe_problems(uri: &str, text: &str) -> Vec<Problem> {
    if !text.contains("System(") {
        return Vec::new();
    }
    let path = pos::uri_to_path(uri).unwrap_or_else(|| PathBuf::from("system.mr"));
    problems(&path, text)
}
