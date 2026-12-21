use crate::{
    Server,
    document::{Buffer, Role},
    index::{Site, Workspace},
};
use donder_frontend::{
    builtins,
    syntax::{Span, TokenKind},
};
use donder_project_io::{analysis, codec};
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;
mod features;
mod presentation;

type Error = (i32, &'static str);
type Result<T> = std::result::Result<T, Error>;
const BAD: Error = (-32602, "Invalid document, version, range or parameters");
const MISSING: Error = (-32601, "Unknown method");
const RENAME: Error = (
    -32602,
    "Cannot rename here or the replacement would conflict",
);
const TOKENS: &[&str] = &[
    "comment",
    "keyword",
    "type",
    "enumMember",
    "number",
    "string",
    "operator",
    "namespace",
    "property",
    "function",
    "parameter",
    "variable",
];
fn capabilities() -> Value {
    json!({"capabilities":{
        "positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":2},
        "hoverProvider":true,"completionProvider":{"triggerCharacters":[".",":","{"," "]},
        "signatureHelpProvider":{"triggerCharacters":["(",","]},"definitionProvider":true,
        "referencesProvider":true,"renameProvider":{"prepareProvider":true},"documentSymbolProvider":true,
        "documentFormattingProvider":true,"codeActionProvider":{"codeActionKinds":["quickfix"]},
        "semanticTokensProvider":{"legend":{"tokenTypes":TOKENS,"tokenModifiers":["defaultLibrary"]},"full":true,"range":true}
    }})
}
fn uri(value: &Value) -> Result<Url> {
    Url::parse(value.as_str().ok_or(BAD)?).map_err(|_| BAD)
}
fn version(doc: &Value) -> Result<i32> {
    doc["version"]
        .as_i64()
        .and_then(|n| n.try_into().ok())
        .ok_or(BAD)
}

impl Server {
    pub(super) fn dispatch(
        &mut self,
        method: &str,
        p: &Value,
        messages: &mut Vec<Value>,
    ) -> Result<Value> {
        if method == "exit" {
            self.exited = true;
            return Ok(Value::Null);
        }
        if self.shutdown {
            return Err((-32600, "Server has shut down"));
        }
        let w = &mut self.workspace;
        match method {
            "initialize" => {
                if let Some(root) = p["workspaceFolders"][0]
                    .get("uri")
                    .or_else(|| p.get("rootUri"))
                    .filter(|r| !r.is_null())
                {
                    let mut url = uri(root)?;
                    if !url.path().ends_with('/') {
                        url.path_segments_mut().map_err(|_| BAD)?.push("");
                    }
                    w.root = Some(url);
                }
                return Ok(capabilities());
            }
            "initialized" | "$/cancelRequest" | "$/setTrace" => return Ok(Value::Null),
            "shutdown" => {
                self.shutdown = true;
                return Ok(Value::Null);
            }
            "workspace/didChangeWatchedFiles" => {
                w.reload();
                w.publish(messages);
                return Ok(Value::Null);
            }
            _ => (),
        }
        let doc = &p["textDocument"];
        let path = uri(&doc["uri"])?;
        if w.root.is_none() {
            w.root = path.join("./").ok()
        }
        match method {
            "textDocument/didOpen" => {
                let v = version(doc)?;
                if w.docs
                    .get(&path)
                    .and_then(|d| d.version)
                    .is_some_and(|old| old >= v)
                {
                    return Err(BAD);
                }
                w.replace(path, v, doc["text"].as_str().ok_or(BAD)?.to_owned());
            }
            "textDocument/didChange" => {
                let v = version(doc)?;
                let current = w.docs.get(&path).ok_or(BAD)?;
                if current.version.is_none_or(|old| old >= v) {
                    return Err(BAD);
                }
                let edits: Vec<TextDocumentContentChangeEvent> =
                    serde_json::from_value(p["contentChanges"].clone()).map_err(|_| BAD)?;
                let text = current.changes(edits).ok_or(BAD)?;
                w.replace(path, v, text);
            }
            "textDocument/didClose" => {
                w.close(&path);
                messages.push(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":path.as_str(),"diagnostics":[]}}));
            }
            "textDocument/didSave" => w.reload(),
            _ => {
                if !w.fetch(&path, true) {
                    return Err(BAD);
                }
                if doc.get("version").is_some() && Some(version(doc)?) != w.docs[&path].version {
                    return Err((-32801, "Document changed"));
                }
                w.prepare(&path);
                return w.request(&path, method, p);
            }
        }
        w.publish(messages);
        Ok(Value::Null)
    }
}

impl Workspace {
    fn publish(&mut self, messages: &mut Vec<Value>) {
        let opened = self
            .docs
            .iter()
            .filter_map(|(u, b)| b.version.map(|v| (u.clone(), v)))
            .collect::<Vec<_>>();
        for (uri, version) in opened {
            self.prepare(&uri);
            let d = &self.docs[&uri];
            let diagnostics = self
                .diagnostics(&uri)
                .map(|e| {
                    json!({
                        "range":d.range(e.span),"message":e.message,"severity":1,"source":"donder",
                        "code":if d.data.is_some(){"data"}else{"script"},"data":{"version":version}
                    })
                })
                .collect::<Vec<_>>();
            messages.push(
                json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
                "params":{"uri":uri.as_str(),"version":version,"diagnostics":diagnostics}}),
            );
        }
    }
    fn request(&mut self, uri: &Url, method: &str, p: &Value) -> Result<Value> {
        let d = &self.docs[uri];
        let range = || serde_json::from_value::<Range>(p["range"].clone()).map_err(|_| BAD);
        match method {
            "textDocument/documentSymbol" => return Ok(presentation::outline(d)),
            "textDocument/semanticTokens/full" => return Ok(presentation::tokens(self, uri, None)),
            "textDocument/semanticTokens/range" => {
                return Ok(presentation::tokens(self, uri, Some(range()?)));
            }
            "textDocument/formatting" => return Ok(presentation::format(d, &p["options"])),
            "textDocument/codeAction" => {
                let range = range()?;
                let fixes =
                    self.diagnostics(uri)
                        .filter_map(|issue| {
                            let fix = issue.fix.as_ref()?;
                            let site = d.range(issue.span);
                            (site.start<=range.end&&range.start<=site.end).then(||json!({
                        "title":issue.message,"kind":"quickfix","isPreferred":true,
                        "edit":{"changes":{(uri.as_str()):[{"range":site,"newText":fix}]}}
                    }))
                        })
                        .collect();
                return Ok(Value::Array(fixes));
            }
            _ => (),
        }
        let position: Position = serde_json::from_value(p["position"].clone()).map_err(|_| BAD)?;
        let at = d.byte(position).ok_or(BAD)?;
        if method == "textDocument/completion" {
            return Ok(features::complete(self, uri, at));
        }
        if method == "textDocument/signatureHelp" {
            return Ok(features::signature(d, at));
        }
        let token = d.token(at);
        if method == "textDocument/hover" {
            return Ok(features::hover(self, uri, at));
        }
        let Some((_, token)) = token else {
            return Ok(Value::Null);
        };
        let span = token.span;
        let Some(site) = self.site(uri, span) else {
            return if matches!(method, "textDocument/prepareRename" | "textDocument/rename") {
                Err(RENAME)
            } else {
                Ok(Value::Null)
            };
        };
        match method {
            "textDocument/definition" => {
                Ok(json!({"uri":site.0.as_str(),"range":self.docs[&site.0].range(site.1)}))
            }
            "textDocument/references" => {
                let include = p["context"]["includeDeclaration"]
                    .as_bool()
                    .unwrap_or(false);
                let mut refs = vec![];
                for (u, ranges) in self.references(&site, include) {
                    refs.extend(
                        ranges
                            .into_iter()
                            .map(|r| json!({"uri":u.as_str(),"range":r})),
                    );
                }
                Ok(Value::Array(refs))
            }
            "textDocument/prepareRename" if self.symbol(&site).is_some() => {
                Ok(json!(d.range(span)))
            }
            "textDocument/prepareRename" => Err(RENAME),
            "textDocument/rename" => self.rename(&site, p["newName"].as_str().ok_or(BAD)?),
            _ => Err(MISSING),
        }
    }
    fn rename(&mut self, site: &Site, new_name: &str) -> Result<Value> {
        let sym = self.symbol(site).ok_or(RENAME)?;
        let doc = &self.docs[&site.0];
        let valid = if doc.data.is_some() {
            analysis::valid_name(new_name)
        } else {
            let pascal = matches!(sym.role, Role::Declaration(_) | Role::Enum | Role::Variant);
            donder_frontend::valid_identifier(new_name, pascal)
                && !(sym.role == Role::Function && builtins::lookup(new_name).is_some())
        };
        if !valid
            || doc
                .symbols
                .values()
                .any(|s| s.owner == sym.owner && s.name.text == new_name && s.name.span != site.1)
        {
            return Err(RENAME);
        }
        let mut changes = BTreeMap::new();
        for (path, ranges) in self.references(site, true) {
            let edits = ranges
                .into_iter()
                .map(|range| json!({"range":range,"newText":new_name}))
                .collect::<Vec<_>>();
            changes.insert(path.to_string(), edits);
        }
        Ok(json!({"changes":changes}))
    }
}
