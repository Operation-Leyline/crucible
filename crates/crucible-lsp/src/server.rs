//! The language server: keeps open documents, compiles the package each one
//! belongs to on every change, and answers editor requests from the latest
//! compilation. `crucible.toml` manifests are checked too.

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};

use crossbeam_channel::{Receiver, TryRecvError};
use crucible_lang::{Compiled, is_package};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument,
    DidSaveTextDocument, Notification as _,
};
use lsp_types::request::{
    CodeActionRequest, CodeLensRequest, Completion, DocumentHighlightRequest, DocumentLinkRequest,
    DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, GotoTypeDefinition,
    HoverRequest, InlayHintRequest, PrepareRenameRequest, RangeFormatting, References,
    RegisterCapability, Rename, Request as _, SemanticTokensFullRequest, SignatureHelpRequest,
    WorkspaceSymbolRequest,
};
use lsp_types::{
    CodeActionProviderCapability, CodeLensOptions, CompletionOptions,
    DidChangeWatchedFilesRegistrationOptions, DocumentLinkOptions, FileChangeType, FileEvent,
    FileSystemWatcher, FoldingRangeProviderCapability, GlobPattern, HoverProviderCapability,
    InitializeParams, OneOf, Registration, RegistrationParams, RenameOptions,
    SemanticTokenModifier, SemanticTokenType, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensServerCapabilities, ServerCapabilities,
    SignatureHelpOptions, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, TextDocumentSyncSaveOptions, TypeDefinitionProviderCapability, Url,
    WatchKind,
};
use serde_json::Value;

use crate::analysis::{Index, TOKEN_MODIFIERS, TOKEN_TYPES};
use crate::policy;

mod compilation;
mod requests;

type Error = Box<dyn std::error::Error + Send + Sync>;
/// A request's result, or an LSP error code and message.
type Reply = Result<Value, (i32, String)>;

/// Whether the client said it runs [`SHOW_REFERENCES`]: initialization
/// options `{ "showReferences": true }`. A usage lens it cannot run would
/// fail when clicked, so other clients get none.
pub fn shows_references(params: &InitializeParams) -> bool {
    params
        .initialization_options
        .as_ref()
        .and_then(|options| options.get("showReferences"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn capabilities(params: &InitializeParams) -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                ..Default::default()
            },
        )),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: TOKEN_TYPES
                        .iter()
                        .map(|name| SemanticTokenType::new(name))
                        .collect(),
                    token_modifiers: TOKEN_MODIFIERS
                        .iter()
                        .map(|name| SemanticTokenModifier::new(name))
                        .collect(),
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                range: None,
                ..Default::default()
            },
        )),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![
                "@".into(),
                ":".into(),
                "[".into(),
                "\"".into(),
                "{".into(),
                "$".into(),
            ]),
            ..Default::default()
        }),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        document_highlight_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        inlay_hint_provider: Some(OneOf::Left(true)),
        document_link_provider: Some(DocumentLinkOptions {
            resolve_provider: Some(false),
            work_done_progress_options: Default::default(),
        }),
        code_lens_provider: shows_references(params).then_some(CodeLensOptions {
            resolve_provider: Some(false),
        }),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".into(), ",".into()]),
            retrigger_characters: None,
            work_done_progress_options: Default::default(),
        }),
        ..Default::default()
    }
}

/// The command a usage-count code lens carries: show the references of the
/// declaration at `[uri, position]`. It runs in the editor, which knows how
/// to show usages; the server only counts them.
pub const SHOW_REFERENCES: &str = "crucible.showReferences";

/// Directories never searched for packages: build output, dependencies and
/// version control hold copies, not the user's models.
const SKIPPED_DIRS: &[&str] = &["target", "node_modules", "build", "out", "dist"];

/// Whether discovery skips a directory with this name. Discovery and the
/// file watcher ask the same question about the same spelling, so a package
/// discovery finds is one whose changes are seen.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || SKIPPED_DIRS.contains(&name)
}

/// How deep below a workspace folder packages are looked for, and how many
/// directories at most in each folder: a folder as large as a home
/// directory is searched in bounded time, in the background.
const DISCOVERY_DEPTH: usize = 12;
const DISCOVERY_BUDGET: usize = 20_000;

/// Walks `dir` for packages, calling `found` for each; stops when `found`
/// returns false (nobody is listening) or the budget of directories is spent.
fn discover(
    dir: &Path,
    depth: usize,
    budget: &mut usize,
    found: &mut dyn FnMut(&Path) -> bool,
) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    if is_package(dir) && !found(dir) {
        return false;
    }
    if depth == 0 {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !skipped(name))
        })
        .collect();
    children.sort();
    children
        .iter()
        .all(|child| discover(child, depth - 1, budget, found))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Model,
    Manifest,
}

struct Document {
    text: String,
    /// The file on disk, when the URI names one.
    path: Option<PathBuf>,
    /// The package directory, or the file itself when it belongs to none. A
    /// manifest without `[model]` belongs to none.
    unit: Option<PathBuf>,
    kind: Kind,
}

/// The latest compilation of one package (or of one file outside any).
struct Unit {
    compiled: Compiled,
    index: Index,
    /// How many of `compiled.files` are the unit's own; the rest are imports.
    own: usize,
    /// A file outside any package: problems with the package itself, such
    /// as having no service, do not apply.
    standalone: bool,
    /// Why the package could not be read, if it could not.
    load_error: Option<String>,
    /// How often each declaration is referred to in the unit's own files.
    usages: HashMap<String, usize>,
    /// The package policy's findings, at the names they concern, and the
    /// breaking changes against its baseline.
    policy: Vec<policy::Finding>,
    /// Baseline problems with no place in the sources: shown on the
    /// manifest's `[model.baseline]`.
    baseline_notes: Vec<(bool, String)>,
}

pub struct Server {
    connection: Connection,
    snippets: bool,
    /// The client watches files for us and reports changes made outside the
    /// editor: a checkout, a generator, a file created in a terminal.
    watch: bool,
    /// The workspace folders, searched for packages at startup.
    roots: Vec<PathBuf>,
    /// The packages found under `roots`. They stay compiled with no file
    /// open, so references, rename and workspace symbols see all of them.
    packages: Vec<PathBuf>,
    /// Packages found by the background search, still to compile: the
    /// editor's requests are answered first, so a large workspace never
    /// holds them up.
    queue: VecDeque<PathBuf>,
    /// The background search's results; `None` once it has finished.
    discovery: Option<Receiver<PathBuf>>,
    /// A unit key's spelling on disk. Keys are normalized (lowercase on
    /// Windows) for comparison; locations sent to the editor use this.
    spelling: HashMap<PathBuf, PathBuf>,
    documents: HashMap<Url, Document>,
    units: HashMap<PathBuf, Unit>,
    /// The frozen releases the guard has read, kept across compiles: an
    /// edit to a `.cru` file reloads none, and a release is read again only
    /// when its file changes.
    releases: crucible_lang::Releases,
    /// Each unit's last guard and versions, by a digest of what they read.
    checks: std::cell::RefCell<HashMap<PathBuf, (u64, crucible_lang::Checked)>>,
}

impl Server {
    pub fn new(connection: Connection, params: &InitializeParams) -> Self {
        let snippets = params
            .capabilities
            .text_document
            .as_ref()
            .and_then(|text| text.completion.as_ref())
            .and_then(|completion| completion.completion_item.as_ref())
            .and_then(|item| item.snippet_support)
            .unwrap_or(false);
        let watch = params
            .capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.did_change_watched_files.as_ref())
            .and_then(|watched| watched.dynamic_registration)
            .unwrap_or(false);
        #[allow(deprecated)] // `root_uri` is how older clients name the workspace.
        let roots = match &params.workspace_folders {
            Some(folders) => folders
                .iter()
                .filter_map(|folder| folder.uri.to_file_path().ok())
                .collect(),
            None => params
                .root_uri
                .iter()
                .filter_map(|uri| uri.to_file_path().ok())
                .collect(),
        };
        Self {
            connection,
            snippets,
            watch,
            roots,
            packages: Vec::new(),
            queue: VecDeque::new(),
            discovery: None,
            spelling: HashMap::new(),
            documents: HashMap::new(),
            units: HashMap::new(),
            releases: crucible_lang::Releases::default(),
            checks: std::cell::RefCell::default(),
        }
    }

    /// Asks the client to report changes to model files and manifests, and
    /// compiles every package in the workspace.
    fn start(&mut self) -> Result<(), Error> {
        if self.watch {
            // Releases too: freezing or switching branches changes the
            // baseline a package is compared against.
            let watchers = [
                "**/*.cru",
                "**/crucible.toml",
                "**/releases/*.json",
                "**/crucible.lock",
            ]
            .into_iter()
            .map(|pattern| FileSystemWatcher {
                glob_pattern: GlobPattern::String(pattern.to_owned()),
                kind: None,
            })
            // A deleted folder is reported as the folder, which the globs
            // above do not match: deletions of anything are wanted.
            .chain(std::iter::once(FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/*".to_owned()),
                kind: Some(WatchKind::Delete),
            }))
            .collect::<Vec<_>>();
            let params = RegistrationParams {
                registrations: vec![Registration {
                    id: "crucible-watched-files".into(),
                    method: DidChangeWatchedFiles::METHOD.into(),
                    register_options: Some(serde_json::to_value(
                        DidChangeWatchedFilesRegistrationOptions { watchers },
                    )?),
                }],
            };
            self.send(Message::Request(Request::new(
                RequestId::from("crucible-register-watchers".to_owned()),
                RegisterCapability::METHOD.into(),
                params,
            )))?;
        }
        // Searching a large folder takes a while: do it on another thread
        // and compile what it finds between the editor's requests.
        let (sender, receiver) = crossbeam_channel::unbounded();
        let roots = self.roots.clone();
        std::thread::spawn(move || {
            // Each folder gets its own budget: a large first folder must not
            // leave the others unsearched.
            for root in roots {
                let mut budget = DISCOVERY_BUDGET;
                let listening = discover(&root, DISCOVERY_DEPTH, &mut budget, &mut |dir| {
                    sender.send(dir.to_path_buf()).is_ok()
                });
                if !listening && budget > 0 {
                    break;
                }
            }
        });
        self.discovery = Some(receiver);
        Ok(())
    }

    /// A package the background search found: remember it and queue it.
    fn found(&mut self, dir: &Path) {
        // The search may report a package a watched change has removed since.
        if !is_package(dir) {
            return;
        }
        let key = normalize(dir);
        self.spelling.insert(key.clone(), dir.to_path_buf());
        if !self.packages.contains(&key) {
            self.packages.push(key.clone());
            self.queue.push_back(key);
        }
    }

    /// Compiles the next queued package nothing has compiled yet.
    fn compile_queued(&mut self) -> Result<(), Error> {
        while let Some(key) = self.queue.pop_front() {
            if !self.units.contains_key(&key) {
                return self.recompile(&key);
            }
        }
        Ok(())
    }

    /// The nearest compiled unit around `path`.
    fn enclosing_unit(&self, path: &Path) -> Option<PathBuf> {
        path.ancestors()
            .skip(1)
            .map(normalize)
            .find(|dir| self.units.contains_key(dir))
    }

    /// Records where an open document's unit is on disk, as it is spelled.
    fn remember_spelling(&mut self, uri: &Url) {
        let Some(document) = self.documents.get(uri) else {
            return;
        };
        let (Some(path), Some(unit)) = (document.path.as_deref(), document.unit.as_ref()) else {
            return;
        };
        if let Some(dir) = path.ancestors().find(|dir| normalize(dir) == *unit) {
            self.spelling.insert(unit.clone(), dir.to_path_buf());
        }
    }

    /// The packages to recompile after files changed on disk. Only the
    /// packages a change touches are looked at again; the workspace is never
    /// searched twice.
    fn files_changed(&mut self, changes: &[FileEvent]) -> Vec<PathBuf> {
        let mut dirty: Vec<PathBuf> = Vec::new();
        let push = |dirty: &mut Vec<PathBuf>, unit: PathBuf| {
            if !dirty.contains(&unit) {
                dirty.push(unit);
            }
        };
        let mut manifests = false;
        for change in changes {
            let Ok(path) = change.uri.to_file_path() else {
                continue;
            };
            let key = normalize(&path);
            // Build output and dependencies below a workspace folder hold
            // copies, as discovery knows; above it, names are the user's.
            // Compared as spelled, as discovery compares them.
            let depth = self
                .roots
                .iter()
                .find(|root| key.starts_with(normalize(root)))
                .map(|root| root.components().count());
            if let Some(depth) = depth
                && path
                    .components()
                    .skip(depth)
                    .any(|part| part.as_os_str().to_str().is_some_and(skipped))
            {
                continue;
            }
            let is_file = path
                .extension()
                .is_some_and(|ext| ext == "cru" || ext == "toml" || ext == "json" || ext == "lock");
            if change.typ == FileChangeType::DELETED && !is_file {
                // A directory went: every package in it goes with it, and an
                // outer package that held its files is compiled again.
                let gone: Vec<PathBuf> = self
                    .units
                    .iter()
                    .filter(|(unit, compiled)| {
                        unit.starts_with(&key)
                            || compiled.compiled.files[..compiled.own]
                                .iter()
                                .any(|file| normalize(Path::new(&file.path)).starts_with(&key))
                    })
                    .map(|(unit, _)| unit)
                    .chain(self.packages.iter().filter(|unit| unit.starts_with(&key)))
                    .cloned()
                    .collect();
                self.packages.retain(|package| !package.starts_with(&key));
                for unit in gone {
                    push(&mut dirty, unit);
                }
                // The package around it too: a release or an empty source
                // directory may have gone with it.
                if let Some(unit) = self.enclosing_unit(&path) {
                    push(&mut dirty, unit);
                }
                manifests = true;
                continue;
            }
            if path.file_name().is_some_and(|name| name == "crucible.toml") {
                manifests = true;
                if let Some(dir) = path.parent() {
                    let unit = normalize(dir);
                    if is_package(dir) {
                        self.spelling.insert(unit.clone(), dir.to_path_buf());
                        if !self.packages.contains(&unit) {
                            self.packages.push(unit.clone());
                        }
                    } else {
                        self.packages.retain(|package| *package != unit);
                    }
                    push(&mut dirty, unit);
                    // A package leaves out a nested package's directory, so a
                    // manifest appearing or going changes what the packages
                    // around it compile.
                    for outer in dir.ancestors().skip(1).map(normalize) {
                        if self.units.contains_key(&outer) || self.packages.contains(&outer) {
                            push(&mut dirty, outer);
                        }
                    }
                }
                continue;
            }
            // Every package that compiled this file (one whose `sources`
            // name another's directory holds it too), or the nearest one for
            // a new file.
            let mut found = false;
            for (unit, compiled) in &self.units {
                let holds = compiled.compiled.files[..compiled.own]
                    .iter()
                    .any(|file| normalize(Path::new(&file.path)) == key);
                if holds {
                    push(&mut dirty, unit.clone());
                    found = true;
                }
            }
            if !found && let Some(unit) = self.enclosing_unit(&path) {
                push(&mut dirty, unit);
            }
        }
        if manifests {
            // Which package an open document belongs to may have changed.
            let updates: Vec<(Url, Option<PathBuf>)> = self
                .documents
                .iter()
                .map(|(uri, document)| {
                    (
                        uri.clone(),
                        unit_of(document.kind, document.path.as_deref(), uri, &document.text),
                    )
                })
                .collect();
            for (uri, unit) in updates {
                let Some(document) = self.documents.get_mut(&uri) else {
                    continue;
                };
                if document.unit != unit {
                    if let Some(old) = document.unit.take() {
                        push(&mut dirty, old);
                    }
                    if let Some(new) = &unit {
                        push(&mut dirty, new.clone());
                    }
                    document.unit = unit;
                    self.remember_spelling(&uri);
                }
            }
        }
        dirty
    }

    pub fn run(mut self) -> Result<(), Error> {
        self.start()?;
        let mut next: Option<Message> = None;
        loop {
            let message = match next.take() {
                Some(message) => message,
                None => match self.next_message()? {
                    Some(message) => message,
                    None => break,
                },
            };
            match message {
                Message::Request(request) => {
                    if self.connection.handle_shutdown(&request)? {
                        return Ok(());
                    }
                    self.request(request)?;
                }
                Message::Notification(notification) => {
                    // Edits arrive in bursts while typing: apply every queued
                    // notification first, then compile each package once.
                    let mut dirty: Vec<PathBuf> = Vec::new();
                    let mut pending = Some(notification);
                    while let Some(notification) = pending.take() {
                        for unit in self.notification(notification)? {
                            if !dirty.contains(&unit) {
                                dirty.push(unit);
                            }
                        }
                        match self.connection.receiver.try_recv() {
                            Ok(Message::Notification(queued)) => pending = Some(queued),
                            Ok(other) => next = Some(other),
                            Err(_) => {}
                        }
                    }
                    for unit in dirty {
                        self.recompile(&unit)?;
                    }
                }
                Message::Response(_) => {}
            }
        }
        Ok(())
    }

    /// The next message from the editor, doing background work while there
    /// is none: taking in the packages discovery found and compiling them
    /// one at a time. `None` when the editor has gone.
    fn next_message(&mut self) -> Result<Option<Message>, Error> {
        loop {
            let receiver = self.connection.receiver.clone();
            if !self.queue.is_empty() {
                match receiver.try_recv() {
                    Ok(message) => return Ok(Some(message)),
                    Err(TryRecvError::Disconnected) => return Ok(None),
                    Err(TryRecvError::Empty) => {}
                }
                if let Some(discovery) = &self.discovery {
                    let found: Vec<PathBuf> = discovery.try_iter().collect();
                    for dir in found {
                        self.found(&dir);
                    }
                }
                self.compile_queued()?;
                continue;
            }
            let Some(discovery) = self.discovery.clone() else {
                return Ok(receiver.recv().ok());
            };
            crossbeam_channel::select! {
                recv(receiver) -> message => return Ok(message.ok()),
                recv(discovery) -> dir => match dir {
                    Ok(dir) => self.found(&dir),
                    Err(_) => self.discovery = None,
                },
            }
        }
    }

    fn send(&self, message: Message) -> Result<(), Error> {
        self.connection.sender.send(message)?;
        Ok(())
    }

    // ---- documents ---------------------------------------------------------

    /// Applies one notification to the open documents. Returns the packages
    /// to recompile; the caller compiles once per burst of edits.
    fn notification(&mut self, notification: Notification) -> Result<Vec<PathBuf>, Error> {
        let uri = match notification.method.as_str() {
            DidChangeWatchedFiles::METHOD => {
                let params: lsp_types::DidChangeWatchedFilesParams =
                    serde_json::from_value(notification.params)?;
                return Ok(self.files_changed(&params.changes));
            }
            DidOpenTextDocument::METHOD => {
                let params: lsp_types::DidOpenTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let document = params.text_document;
                let path = document.uri.to_file_path().ok();
                let kind = if path
                    .as_deref()
                    .and_then(Path::file_name)
                    .is_some_and(|name| name == "crucible.toml")
                {
                    Kind::Manifest
                } else {
                    Kind::Model
                };
                let unit = unit_of(kind, path.as_deref(), &document.uri, &document.text);
                self.documents.insert(
                    document.uri.clone(),
                    Document {
                        text: document.text,
                        path,
                        unit,
                        kind,
                    },
                );
                self.remember_spelling(&document.uri);
                document.uri
            }
            DidChangeTextDocument::METHOD => {
                let params: lsp_types::DidChangeTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let Some(document) = self.documents.get_mut(&params.text_document.uri) else {
                    return Ok(Vec::new());
                };
                // Full synchronisation: the last change is the whole text.
                if let Some(change) = params.content_changes.into_iter().last() {
                    document.text = change.text;
                }
                if document.kind == Kind::Manifest {
                    document.unit = unit_of(
                        Kind::Manifest,
                        document.path.as_deref(),
                        &params.text_document.uri,
                        &document.text,
                    );
                    // Adding `[model]` makes a package discovery never saw.
                    self.remember_spelling(&params.text_document.uri);
                }
                params.text_document.uri
            }
            DidSaveTextDocument::METHOD => {
                let params: lsp_types::DidSaveTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                params.text_document.uri
            }
            DidCloseTextDocument::METHOD => {
                let params: lsp_types::DidCloseTextDocumentParams =
                    serde_json::from_value(notification.params)?;
                let Some(document) = self.documents.remove(&params.text_document.uri) else {
                    return Ok(Vec::new());
                };
                self.publish(params.text_document.uri, Vec::new())?;
                return Ok(document.unit.into_iter().collect());
            }
            _ => return Ok(Vec::new()),
        };
        let Some(document) = self.documents.get(&uri) else {
            return Ok(Vec::new());
        };
        match document.unit.clone() {
            Some(unit) => Ok(vec![unit]),
            // A policy-only manifest: its syntax is all there is to check.
            None => {
                let diagnostics = self.manifest_diagnostics(&uri);
                self.publish(uri, diagnostics)?;
                Ok(Vec::new())
            }
        }
    }

    // ---- requests ----------------------------------------------------------

    fn request(&self, request: Request) -> Result<(), Error> {
        let id = request.id.clone();
        let reply = self.dispatch(request);
        let response = match reply {
            Ok(result) => Response::new_ok(id, result),
            Err((code, message)) => Response::new_err(id, code, message),
        };
        self.send(Message::Response(response))
    }

    fn dispatch(&self, request: Request) -> Reply {
        fn params<P: serde::de::DeserializeOwned>(value: Value) -> Result<P, (i32, String)> {
            serde_json::from_value(value)
                .map_err(|error| (ErrorCode::InvalidParams as i32, error.to_string()))
        }
        fn json(value: impl serde::Serialize) -> Reply {
            serde_json::to_value(value)
                .map_err(|error| (ErrorCode::InternalError as i32, error.to_string()))
        }
        match request.method.as_str() {
            SemanticTokensFullRequest::METHOD => {
                let p: lsp_types::SemanticTokensParams = params(request.params)?;
                json(self.semantic_tokens(&p.text_document.uri))
            }
            Completion::METHOD => {
                let p: lsp_types::CompletionParams = params(request.params)?;
                let at = p.text_document_position;
                let trigger = p.context.and_then(|context| context.trigger_character);
                json(self.completion(&at.text_document.uri, at.position, trigger.as_deref()))
            }
            GotoDefinition::METHOD => {
                let p: lsp_types::GotoDefinitionParams = params(request.params)?;
                let at = p.text_document_position_params;
                json(self.definition(&at.text_document.uri, at.position))
            }
            References::METHOD => {
                let p: lsp_types::ReferenceParams = params(request.params)?;
                let at = p.text_document_position;
                json(self.references(
                    &at.text_document.uri,
                    at.position,
                    p.context.include_declaration,
                ))
            }
            PrepareRenameRequest::METHOD => {
                let p: lsp_types::TextDocumentPositionParams = params(request.params)?;
                json(self.prepare_rename(&p.text_document.uri, p.position))
            }
            Rename::METHOD => {
                let p: lsp_types::RenameParams = params(request.params)?;
                let at = p.text_document_position;
                json(self.rename(&at.text_document.uri, at.position, &p.new_name)?)
            }
            DocumentHighlightRequest::METHOD => {
                let p: lsp_types::DocumentHighlightParams = params(request.params)?;
                let at = p.text_document_position_params;
                json(self.highlights(&at.text_document.uri, at.position))
            }
            HoverRequest::METHOD => {
                let p: lsp_types::HoverParams = params(request.params)?;
                let at = p.text_document_position_params;
                json(self.hover(&at.text_document.uri, at.position))
            }
            DocumentSymbolRequest::METHOD => {
                let p: lsp_types::DocumentSymbolParams = params(request.params)?;
                json(self.symbols(&p.text_document.uri))
            }
            WorkspaceSymbolRequest::METHOD => {
                let p: lsp_types::WorkspaceSymbolParams = params(request.params)?;
                json(self.workspace_symbols(&p.query))
            }
            FoldingRangeRequest::METHOD => {
                let p: lsp_types::FoldingRangeParams = params(request.params)?;
                json(self.folding(&p.text_document.uri))
            }
            Formatting::METHOD => {
                let p: lsp_types::DocumentFormattingParams = params(request.params)?;
                json(self.formatting(&p.text_document.uri, &p.options, None))
            }
            RangeFormatting::METHOD => {
                let p: lsp_types::DocumentRangeFormattingParams = params(request.params)?;
                json(self.formatting(&p.text_document.uri, &p.options, Some(p.range)))
            }
            GotoTypeDefinition::METHOD => {
                let p: lsp_types::request::GotoTypeDefinitionParams = params(request.params)?;
                let at = p.text_document_position_params;
                json(self.type_definition(&at.text_document.uri, at.position))
            }
            InlayHintRequest::METHOD => {
                let p: lsp_types::InlayHintParams = params(request.params)?;
                json(self.inlay_hints(&p.text_document.uri, p.range))
            }
            DocumentLinkRequest::METHOD => {
                let p: lsp_types::DocumentLinkParams = params(request.params)?;
                json(self.links(&p.text_document.uri))
            }
            CodeLensRequest::METHOD => {
                let p: lsp_types::CodeLensParams = params(request.params)?;
                json(self.code_lenses(&p.text_document.uri))
            }
            SignatureHelpRequest::METHOD => {
                let p: lsp_types::SignatureHelpParams = params(request.params)?;
                let at = p.text_document_position_params;
                json(self.signature_help(&at.text_document.uri, at.position))
            }
            CodeActionRequest::METHOD => {
                let p: lsp_types::CodeActionParams = params(request.params)?;
                json(self.code_actions(&p))
            }
            _ => Err((
                ErrorCode::MethodNotFound as i32,
                format!("unsupported request {}", request.method),
            )),
        }
    }
}

/// The package directory a document belongs to: for a model file, the
/// nearest enclosing package, or the file itself; for a manifest, its
/// directory when it declares `[model]`.
fn unit_of(kind: Kind, path: Option<&Path>, uri: &Url, text: &str) -> Option<PathBuf> {
    match kind {
        Kind::Manifest => {
            let declares_model = text
                .lines()
                .any(|line| line.trim_start().starts_with("[model]"));
            declares_model
                .then(|| path.and_then(Path::parent).map(normalize))
                .flatten()
        }
        Kind::Model => Some(match path {
            None => PathBuf::from(uri.as_str()),
            Some(path) => path
                .ancestors()
                .skip(1)
                .find(|dir| is_package(dir))
                .map_or_else(|| normalize(path), normalize),
        }),
    }
}

/// `path` without `.` components.
fn clean(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

/// One spelling per file for comparisons: no `.` components, and on Windows
/// one case and separator, so editor URIs and paths read from disk match.
fn normalize(path: &Path) -> PathBuf {
    let clean = clean(path);
    if cfg!(windows) {
        PathBuf::from(clean.to_string_lossy().replace('/', "\\").to_lowercase())
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_capabilities() {
        let params = InitializeParams::default();
        let caps = capabilities(&params);

        assert!(caps.text_document_sync.is_some());
        if let Some(TextDocumentSyncCapability::Options(opts)) = caps.text_document_sync {
            assert_eq!(opts.change, Some(TextDocumentSyncKind::FULL));
        } else {
            panic!("Expected text document sync to be Options");
        }

        assert!(caps.semantic_tokens_provider.is_some());
    }
}
