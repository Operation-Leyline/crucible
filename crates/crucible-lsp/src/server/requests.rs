use std::collections::HashMap;

use crucible_lang::{FormatOptions, Parsed, format, format_lines};
use lsp_server::ErrorCode;
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeLens, Command, CompletionResponse,
    DocumentHighlight, DocumentHighlightKind, DocumentLink, DocumentSymbol, DocumentSymbolResponse,
    GotoDefinitionResponse, Hover, HoverContents, InlayHint, InlayHintKind, InlayHintLabel,
    Location, MarkupContent, MarkupKind, ParameterInformation, ParameterLabel, Position,
    PrepareRenameResponse, Range, SemanticToken, SemanticTokens, SemanticTokensResult,
    SignatureHelp, SignatureInformation, SymbolInformation, TextEdit, Url, WorkspaceEdit,
    WorkspaceSymbolResponse,
};
use serde_json::Value;

use super::{Document, Kind, SHOW_REFERENCES, Server, Unit, clean};
use crate::analysis::{self, Index, Symbol};
use crate::insight::{self, HintKind};
use crate::lines::Lines;
use crate::{actions, completion, folding, hover, manifest};

impl Server {
    /// A model document's text, parse and its unit's index (empty when the
    /// package has not compiled yet).
    fn model(&self, uri: &Url) -> Option<(&Document, Parsed, Option<&Unit>)> {
        let document = self.documents.get(uri)?;
        if document.kind != Kind::Model {
            return None;
        }
        let unit = document.unit.as_ref().and_then(|unit| self.units.get(unit));
        Some((document, crucible_lang::parse(&document.text), unit))
    }

    pub(super) fn semantic_tokens(&self, uri: &Url) -> Option<SemanticTokensResult> {
        let (document, parsed, unit) = self.model(uri)?;
        let empty = Index::default();
        let index = unit.map_or(&empty, |unit| &unit.index);
        let lines = Lines::new(&document.text);
        let mut data = Vec::new();
        let (mut last_line, mut last_start) = (0, 0);
        for highlight in analysis::highlights(&parsed, index) {
            // A token may not span lines in LSP; split it at each line end.
            let text = &document.text[highlight.start as usize..highlight.end as usize];
            let mut offset = highlight.start as usize;
            for piece in text.split('\n') {
                let trimmed = piece.trim_end_matches('\r');
                let length: usize = trimmed.chars().map(char::len_utf16).sum();
                if length > 0 {
                    let position = lines.position(offset);
                    let delta_line = position.line - last_line;
                    let delta_start = if delta_line == 0 {
                        position.character - last_start
                    } else {
                        position.character
                    };
                    data.push(SemanticToken {
                        delta_line,
                        delta_start,
                        length: length as u32,
                        token_type: highlight.role as u32,
                        token_modifiers_bitset: highlight.modifiers,
                    });
                    last_line = position.line;
                    last_start = position.character;
                }
                offset += piece.len() + 1;
            }
        }
        Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        }))
    }

    pub(super) fn completion(
        &self,
        uri: &Url,
        position: Position,
        trigger: Option<&str>,
    ) -> Option<CompletionResponse> {
        if let Some(document) = self.documents.get(uri)
            && document.kind == Kind::Manifest
        {
            let offset = Lines::new(&document.text).offset(position);
            return Some(CompletionResponse::Array(manifest::complete(
                &document.text,
                offset,
            )));
        }
        let (document, parsed, unit) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        let offset = lines.offset(position);
        let context = completion::context(&parsed, &document.text, offset);
        if context == completion::Context::Binding {
            // Before the package compiles, the open file's own resources.
            let package = unit.map_or(&[][..], |unit| &unit.compiled.parsed);
            return Some(CompletionResponse::Array(completion::bindings(
                &parsed,
                package,
                &document.text,
                offset,
                &lines,
            )));
        }
        // `$` opens the list only where it binds: a `$` in prose or a
        // value would otherwise pop keywords up.
        if trigger == Some("$") {
            return None;
        }
        let empty = Index::default();
        let index = unit.map_or(&empty, |unit| &unit.index);
        Some(CompletionResponse::Array(completion::complete(
            context,
            index,
            self.snippets,
        )))
    }

    /// The declaration the name under the caret refers to, with the name's
    /// range in the document.
    fn declaration_at(
        &self,
        uri: &Url,
        position: Position,
    ) -> Option<(&Unit, String, &analysis::Declaration, Range)> {
        let (document, parsed, unit) = self.model(uri)?;
        let unit = unit?;
        let lines = Lines::new(&document.text);
        let offset = lines.offset(position);
        // A doc link's name (`[Name]`, the `Name` of `[Name.member]`) refers
        // to the declaration as a reference does (decision 80).
        let (start, end, name) =
            analysis::ident_at(&parsed, &document.text, offset).or_else(|| {
                let link = analysis::doc_link_at(&parsed, &document.text, offset)?;
                (offset as u32 <= link.name_end()).then(|| (link.start, link.name_end(), link.name))
            })?;
        let declaration = unit.index.declarations.get(&name)?;
        // Only a name used as a reference or declaration counts: `id` the
        // keyword does not refer to a type that happens to be called `id`.
        let refers = analysis::occurrences(&parsed, &document.text, &unit.index, &name)
            .iter()
            .any(|(s, _, _)| *s == start);
        refers.then(|| (unit, name, declaration, lines.range(start, end)))
    }

    pub(super) fn definition(
        &self,
        uri: &Url,
        position: Position,
    ) -> Option<GotoDefinitionResponse> {
        if let Some(location) = self.doc_link_member(uri, position) {
            return Some(GotoDefinitionResponse::Scalar(location));
        }
        let (unit, _, declaration, _) = self.declaration_at(uri, position)?;
        self.location_of(unit, declaration, uri)
            .map(GotoDefinitionResponse::Scalar)
    }

    /// From the member of a `[Name.member]` doc link, the member or enum
    /// value it names; the declaration when the member is not written in a
    /// file the editor can open, or not found (the compiler reports that).
    fn doc_link_member(&self, uri: &Url, position: Position) -> Option<Location> {
        let (document, parsed, unit) = self.model(uri)?;
        let unit = unit?;
        let offset = Lines::new(&document.text).offset(position) as u32;
        let link = analysis::doc_link_at(&parsed, &document.text, offset as usize)?;
        let (member, start, _) = link.member.as_ref()?;
        if offset < *start {
            return None;
        }
        let declaration = unit.index.declarations.get(&link.name)?;
        let found = analysis::member_location(&unit.compiled.parsed, &link.name, member)
            .filter(|(file, _, _)| *file < unit.own);
        match found {
            Some((file, start, end)) => {
                let target = self.uri_of(unit, file, uri)?;
                let lines = Lines::new(&unit.compiled.files[file].text);
                Some(Location {
                    uri: target,
                    range: lines.range(start, end),
                })
            }
            None => self.location_of(unit, declaration, uri),
        }
    }

    /// Where a declaration's name is, if it is in a file the editor can open.
    fn location_of(
        &self,
        unit: &Unit,
        declaration: &analysis::Declaration,
        fallback: &Url,
    ) -> Option<Location> {
        if declaration.file >= unit.own {
            // A bundled import has no file to open; hover shows its text.
            return None;
        }
        let target = self.uri_of(unit, declaration.file, fallback)?;
        let lines = Lines::new(&unit.compiled.files[declaration.file].text);
        Some(Location {
            uri: target,
            range: lines.range(declaration.name_start, declaration.name_end),
        })
    }

    /// From a member's name, its type; from a type's name, the type itself.
    pub(super) fn type_definition(
        &self,
        uri: &Url,
        position: Position,
    ) -> Option<GotoDefinitionResponse> {
        let (document, parsed, unit) = self.model(uri)?;
        let unit = unit?;
        let offset = Lines::new(&document.text).offset(position) as u32;
        let package = &unit.compiled.parsed;
        if let Some(name) = insight::type_name_at(&parsed, package, offset) {
            let declaration = unit.index.declarations.get(&name)?;
            return self
                .location_of(unit, declaration, uri)
                .map(GotoDefinitionResponse::Scalar);
        }
        self.definition(uri, position)
    }

    pub(super) fn inlay_hints(&self, uri: &Url, range: Range) -> Option<Vec<InlayHint>> {
        let (document, parsed, unit) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        let package = unit.map_or(&[][..], |unit| &unit.compiled.parsed);
        let (start, end) = (lines.offset(range.start), lines.offset(range.end));
        Some(
            insight::inlay_hints(&parsed, package, start as u32, end as u32)
                .into_iter()
                .map(|hint| InlayHint {
                    position: lines.position(hint.offset as usize),
                    label: InlayHintLabel::String(hint.label),
                    kind: Some(match hint.kind {
                        HintKind::Type => InlayHintKind::TYPE,
                        HintKind::Value => InlayHintKind::PARAMETER,
                    }),
                    text_edits: None,
                    tooltip: None,
                    padding_left: Some(hint.kind == HintKind::Value),
                    padding_right: None,
                    data: None,
                })
                .collect(),
        )
    }

    pub(super) fn links(&self, uri: &Url) -> Option<Vec<DocumentLink>> {
        let (document, parsed, _) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        Some(
            insight::links(&parsed, &document.text)
                .into_iter()
                .filter_map(|(start, end, url)| {
                    Some(DocumentLink {
                        range: lines.range(start, end),
                        target: Some(Url::parse(&url).ok()?),
                        tooltip: None,
                        data: None,
                    })
                })
                .collect(),
        )
    }

    /// A usage count above each declaration in the file.
    pub(super) fn code_lenses(&self, uri: &Url) -> Option<Vec<CodeLens>> {
        let (document, parsed, unit) = self.model(uri)?;
        let unit = unit?;
        let lines = Lines::new(&document.text);
        Some(
            analysis::outline(&parsed)
                .into_iter()
                .map(|symbol| {
                    let count = unit.usages.get(&symbol.name).copied().unwrap_or(0);
                    let title = match count {
                        0 => "no usages".to_owned(),
                        1 => "1 usage".to_owned(),
                        n => format!("{n} usages"),
                    };
                    let range = lines.range(symbol.name_start, symbol.name_end);
                    CodeLens {
                        range,
                        command: Some(Command {
                            title,
                            command: SHOW_REFERENCES.to_owned(),
                            arguments: Some(vec![
                                Value::String(uri.to_string()),
                                serde_json::to_value(range.start).unwrap_or(Value::Null),
                            ]),
                        }),
                        data: None,
                    }
                })
                .collect(),
        )
    }

    pub(super) fn signature_help(&self, uri: &Url, position: Position) -> Option<SignatureHelp> {
        let (document, parsed, unit) = self.model(uri)?;
        let offset = Lines::new(&document.text).offset(position);
        let package = unit.map_or(&[][..], |unit| &unit.compiled.parsed);
        let signature = insight::signature_at(&parsed, package, &document.text, offset)?;
        Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label: signature.label,
                documentation: (!signature.documentation.is_empty())
                    .then_some(lsp_types::Documentation::String(signature.documentation)),
                parameters: Some(
                    signature
                        .parameters
                        .into_iter()
                        .map(|parameter| ParameterInformation {
                            label: ParameterLabel::Simple(parameter),
                            documentation: None,
                        })
                        .collect(),
                ),
                active_parameter: Some(signature.active),
            }],
            active_signature: Some(0),
            active_parameter: Some(signature.active),
        })
    }

    /// Every occurrence of `name` across the unit's own files.
    fn occurrences(&self, unit: &Unit, name: &str, fallback: &Url) -> Vec<(Url, Range, bool)> {
        let mut out = Vec::new();
        for file in 0..unit.own {
            let source = &unit.compiled.files[file];
            let found =
                analysis::occurrences(&unit.compiled.parsed[file], &source.text, &unit.index, name);
            if found.is_empty() {
                continue;
            }
            let Some(uri) = self.uri_of(unit, file, fallback) else {
                continue;
            };
            let lines = Lines::new(&source.text);
            for (start, end, declaration) in found {
                out.push((uri.clone(), lines.range(start, end), declaration));
            }
        }
        out
    }

    pub(super) fn references(
        &self,
        uri: &Url,
        position: Position,
        declaration: bool,
    ) -> Option<Vec<Location>> {
        let (unit, name, _, _) = self.declaration_at(uri, position)?;
        Some(
            self.occurrences(unit, &name, uri)
                .into_iter()
                .filter(|(_, _, is_declaration)| declaration || !is_declaration)
                .map(|(uri, range, _)| Location { uri, range })
                .collect(),
        )
    }

    pub(super) fn prepare_rename(
        &self,
        uri: &Url,
        position: Position,
    ) -> Option<PrepareRenameResponse> {
        let (unit, name, declaration, range) = self.declaration_at(uri, position)?;
        // Imported and built-in declarations are not the package's to rename.
        (declaration.file < unit.own).then_some(PrepareRenameResponse::RangeWithPlaceholder {
            range,
            placeholder: name,
        })
    }

    pub(super) fn rename(
        &self,
        uri: &Url,
        position: Position,
        new_name: &str,
    ) -> Result<Option<WorkspaceEdit>, (i32, String)> {
        let failed = |message: String| (ErrorCode::RequestFailed as i32, message);
        let Some((unit, name, declaration, _)) = self.declaration_at(uri, position) else {
            return Ok(None);
        };
        if declaration.file >= unit.own {
            return Err(failed(format!(
                "`{name}` is declared in an imported package"
            )));
        }
        let valid = new_name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && new_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(failed(format!("`{new_name}` is not a valid name")));
        }
        if analysis::BUILTIN_TYPES.contains(&new_name) {
            return Err(failed(format!(
                "`{new_name}` is a built-in type and cannot be declared"
            )));
        }
        if new_name != name && unit.index.declarations.contains_key(new_name) {
            return Err(failed(format!("`{new_name}` is already declared")));
        }
        // A doc link's label starts with an uppercase letter (decision 80):
        // under a lowercase name, every `[Old]` would silently become prose.
        if !new_name.starts_with(|c: char| c.is_ascii_uppercase()) && self.doc_linked(unit, &name) {
            return Err(failed(format!(
                "doc links name `{name}`, and a doc link names a declaration that starts with an uppercase letter: `[{new_name}]` would be prose"
            )));
        }
        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        for (uri, range, _) in self.occurrences(unit, &name, uri) {
            changes.entry(uri).or_default().push(TextEdit {
                range,
                new_text: new_name.to_owned(),
            });
        }
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    /// Whether a doc comment in the package links `name`.
    fn doc_linked(&self, unit: &Unit, name: &str) -> bool {
        (0..unit.own).any(|file| {
            analysis::doc_links(&unit.compiled.parsed[file], &unit.compiled.files[file].text)
                .iter()
                .any(|link| link.name == name)
        })
    }

    pub(super) fn highlights(
        &self,
        uri: &Url,
        position: Position,
    ) -> Option<Vec<DocumentHighlight>> {
        let (unit, name, _, _) = self.declaration_at(uri, position)?;
        let (document, parsed, _) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        Some(
            analysis::occurrences(&parsed, &document.text, &unit.index, &name)
                .into_iter()
                .map(|(start, end, declaration)| DocumentHighlight {
                    range: lines.range(start, end),
                    kind: Some(if declaration {
                        DocumentHighlightKind::WRITE
                    } else {
                        DocumentHighlightKind::READ
                    }),
                })
                .collect(),
        )
    }

    pub(super) fn hover(&self, uri: &Url, position: Position) -> Option<Hover> {
        if let Some(document) = self.documents.get(uri)
            && document.kind == Kind::Manifest
        {
            let offset = Lines::new(&document.text).offset(position);
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: manifest::hover(&document.text, offset)?,
                }),
                range: None,
            });
        }
        let (document, parsed, unit) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        // Before the package first compiles, the open file still explains
        // its own keywords and declarations.
        let own;
        let (index, package) = match unit {
            Some(unit) => (&unit.index, &unit.compiled.parsed[..]),
            None => {
                own = Index::new(std::slice::from_ref(&parsed));
                (&own, &[][..])
            }
        };
        let (start, end, value) = hover::hover(
            &parsed,
            &document.text,
            index,
            package,
            lines.offset(position),
        )?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: Some(lines.range(start, end)),
        })
    }

    pub(super) fn symbols(&self, uri: &Url) -> Option<DocumentSymbolResponse> {
        let (document, parsed, _) = self.model(uri)?;
        let lines = Lines::new(&document.text);
        Some(DocumentSymbolResponse::Nested(
            analysis::outline(&parsed)
                .into_iter()
                .map(|symbol| to_lsp(symbol, &lines))
                .collect(),
        ))
    }

    #[allow(deprecated)] // `SymbolInformation::deprecated` must still be written.
    pub(super) fn workspace_symbols(&self, query: &str) -> Option<WorkspaceSymbolResponse> {
        let query = query.to_lowercase();
        let matches = |name: &str| {
            let mut wanted = query.chars().peekable();
            for c in name.to_lowercase().chars() {
                if wanted.peek() == Some(&c) {
                    wanted.next();
                }
            }
            wanted.peek().is_none()
        };
        let mut out = Vec::new();
        for (key, unit) in &self.units {
            // A lone file's URI is its document's; a package's files have
            // their own paths.
            let fallback = self
                .documents
                .iter()
                .find(|(_, document)| document.unit.as_ref() == Some(key))
                .map(|(uri, _)| uri.clone())
                .or_else(|| {
                    let dir = self.spelling.get(key).unwrap_or(key);
                    Url::from_directory_path(clean(dir)).ok()
                });
            let Some(fallback) = fallback else { continue };
            for file in 0..unit.own {
                let source = &unit.compiled.files[file];
                let lines = Lines::new(&source.text);
                let Some(uri) = self.uri_of(unit, file, &fallback) else {
                    continue;
                };
                for symbol in analysis::outline(&unit.compiled.parsed[file]) {
                    if matches(&symbol.name) {
                        out.push(SymbolInformation {
                            name: symbol.name,
                            kind: symbol.kind,
                            tags: None,
                            deprecated: None,
                            location: Location {
                                uri: uri.clone(),
                                range: lines.range(symbol.name_start, symbol.name_end),
                            },
                            container_name: Some(unit.compiled.namespace.clone()),
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Some(WorkspaceSymbolResponse::Flat(out))
    }

    pub(super) fn folding(&self, uri: &Url) -> Option<Vec<lsp_types::FoldingRange>> {
        let (document, parsed, _) = self.model(uri)?;
        Some(folding::folding_ranges(
            &parsed,
            &Lines::new(&document.text),
        ))
    }

    /// The whole document formatted, or with `range` only the lines it
    /// touches.
    pub(super) fn formatting(
        &self,
        uri: &Url,
        options: &lsp_types::FormattingOptions,
        range: Option<Range>,
    ) -> Option<Vec<TextEdit>> {
        let (document, _, _) = self.model(uri)?;
        let text = &document.text;
        let indent = if options.insert_spaces {
            " ".repeat(options.tab_size.clamp(1, 16) as usize)
        } else {
            "\t".to_owned()
        };
        let options = FormatOptions { indent };
        let lines = Lines::new(text);
        let (start, end, formatted) = match range {
            None => (0, text.len(), format(text, &options)),
            Some(range) => {
                let formatted = format_lines(text, &options);
                // Byte offset of each line's start, and the text's end.
                let mut starts: Vec<usize> = std::iter::once(0)
                    .chain(text.match_indices('\n').map(|(at, _)| at + 1))
                    .collect();
                starts.push(text.len());
                let first = (range.start.line as usize).min(formatted.len() - 1);
                // A selection ending at a line's start does not touch it.
                let last = if range.end.character == 0 && range.end.line > range.start.line {
                    range.end.line as usize - 1
                } else {
                    range.end.line as usize
                }
                .clamp(first, formatted.len() - 1);
                (
                    starts[first],
                    starts[last + 1],
                    formatted[first..=last].concat(),
                )
            }
        };
        if formatted == text[start..end] {
            return Some(Vec::new());
        }
        Some(vec![TextEdit {
            range: lines.range(start as u32, end as u32),
            new_text: formatted,
        }])
    }

    pub(super) fn code_actions(
        &self,
        params: &lsp_types::CodeActionParams,
    ) -> Option<Vec<CodeActionOrCommand>> {
        let uri = &params.text_document.uri;
        let (document, _, unit) = self.model(uri)?;
        let empty = Index::default();
        let index = unit.map_or(&empty, |unit| &unit.index);
        let lines = Lines::new(&document.text);
        let mut out = Vec::new();
        for diagnostic in &params.context.diagnostics {
            // A naming finding renames the declaration everywhere, or a
            // member or enum value where it is declared.
            if let Some(new_name) = diagnostic
                .data
                .as_ref()
                .and_then(|data| data.get("rename"))
                .and_then(Value::as_str)
            {
                let edit = match self.rename(uri, diagnostic.range.start, new_name) {
                    Ok(Some(edit)) => edit,
                    // A member or enum value is not a declaration rename
                    // knows. Edit it in place only when nothing else in the
                    // package spells its name (a URI label, `paginated(..)`,
                    // an example), and never into a name the language
                    // cannot hold, such as kebab-case.
                    // A rename the server refused (a clash, an import)
                    // never becomes a single-site edit.
                    Ok(None)
                        if valid_name(new_name)
                            && unit.is_some_and(|unit| {
                                let start = lines.offset(diagnostic.range.start);
                                let end = lines.offset(diagnostic.range.end);
                                // A client may send any range; never panic on one.
                                document
                                    .text
                                    .get(start..end)
                                    .is_some_and(|old| name_occurrences(unit, old) == 1)
                            }) =>
                    {
                        WorkspaceEdit {
                            changes: Some(HashMap::from([(
                                uri.clone(),
                                vec![TextEdit {
                                    range: diagnostic.range,
                                    new_text: new_name.to_owned(),
                                }],
                            )])),
                            ..Default::default()
                        }
                    }
                    _ => continue,
                };
                out.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("Rename to `{new_name}`"),
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: Some(vec![diagnostic.clone()]),
                    edit: Some(edit),
                    is_preferred: Some(true),
                    ..Default::default()
                }));
                continue;
            }
            // The deprecated `public`: the diagnostic's range is the word.
            if actions::deprecated_public(&diagnostic.message) {
                let range = diagnostic.range;
                let start = lines.offset(range.start);
                let end = lines.offset(range.end);
                // A client may send any range: rewrite only the word itself.
                if document.text.get(start..end) == Some("public") {
                    out.push(CodeActionOrCommand::CodeAction(CodeAction {
                        title: "Replace `public` with `anonymous`".to_owned(),
                        kind: Some(CodeActionKind::QUICKFIX),
                        diagnostics: Some(vec![diagnostic.clone()]),
                        edit: Some(WorkspaceEdit {
                            changes: Some(HashMap::from([(
                                uri.clone(),
                                vec![TextEdit {
                                    range,
                                    new_text: "anonymous".to_owned(),
                                }],
                            )])),
                            ..Default::default()
                        }),
                        is_preferred: Some(true),
                        ..Default::default()
                    }));
                }
                continue;
            }
            let Some(name) = actions::unknown_type(&diagnostic.message) else {
                continue;
            };
            let edit = |range: Range, text: String| WorkspaceEdit {
                changes: Some(HashMap::from([(
                    uri.clone(),
                    vec![TextEdit {
                        range,
                        new_text: text,
                    }],
                )])),
                ..Default::default()
            };
            for (rank, candidate) in actions::similar_types(name, index).into_iter().enumerate() {
                out.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("Change to `{candidate}`"),
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: Some(vec![diagnostic.clone()]),
                    edit: Some(edit(diagnostic.range, candidate)),
                    is_preferred: Some(rank == 0),
                    ..Default::default()
                }));
            }
            let end = lines.position(document.text.len());
            let separator = if document.text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            out.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: format!("Declare structure `{name}`"),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![diagnostic.clone()]),
                edit: Some(edit(
                    Range::new(end, end),
                    format!("{separator}structure {name} {{\n}}\n"),
                )),
                ..Default::default()
            }));
        }
        Some(out)
    }
}

/// Whether `name` can name a declaration or member.
fn valid_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// How often `name` is written as a whole word in the unit's own files,
/// strings and comments included.
fn name_occurrences(unit: &Unit, name: &str) -> usize {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    unit.compiled.files[..unit.own]
        .iter()
        .map(|file| {
            file.text
                .match_indices(name)
                .filter(|(at, _)| {
                    !file.text[..*at].ends_with(word)
                        && !file.text[at + name.len()..].starts_with(word)
                })
                .count()
        })
        .sum()
}

#[allow(deprecated)] // `DocumentSymbol::deprecated` must still be written.
fn to_lsp(symbol: Symbol, lines: &Lines) -> DocumentSymbol {
    DocumentSymbol {
        name: symbol.name,
        detail: (!symbol.detail.is_empty()).then_some(symbol.detail),
        kind: symbol.kind,
        tags: None,
        deprecated: None,
        range: lines.range(symbol.start, symbol.end),
        selection_range: lines.range(symbol.name_start, symbol.name_end),
        children: Some(
            symbol
                .children
                .into_iter()
                .map(|child| to_lsp(child, lines))
                .collect(),
        ),
    }
}
