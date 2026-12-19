use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
};

use call_chain::get_call_chain;
use code_action::{self, CodeActionContext};
use code_lens::{self, CodeLensError};
use command::{self, reload_gradle_project, reload_maven_project};
use common::{
    COMMAND_CMD, COMMAND_RELOAD_DEPENDENCIES, COMMAND_TOGGLE_AUTOCOMPILE,
    COMMAND_UPDATE_DEPENDENCIES,
};
use common::{TaskProgress, project_kind::ProjectKind};
use compile::CompileErrorMessage;
use config::{Configuration, FormatterConfig};
use document::{Document, DocumentError, get_class_path, get_document_map_key, open_document};
use document_link::get_document_link;
use dto::Class;
use editorconfig::{EditorConfig, IndentStyle};
use hover::{self, class_action};
use inlay_hint::get_inlay_hint;
use lsp_extra::{
    SERVER_NAME, progress_end_option_token, progress_start_option_token,
    progress_update_percentage_option_token, read_forward, send_diagnostic, source_to_uri,
    to_ast_point,
};
use lsp_server::Connection;
use lsp_types::{
    ClientCapabilities, CodeActionOrCommand, CodeActionParams, CodeActionResponse, CodeLens,
    CodeLensParams, Command, CompletionItem, CompletionItemKind, CompletionList, CompletionParams,
    CompletionResponse, Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    DocumentFormattingParams, DocumentLink, DocumentLinkParams, DocumentOnTypeFormattingParams,
    DocumentSymbolParams, DocumentSymbolResponse, ExecuteCommandParams, FoldingRange,
    FormattingOptions, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverParams, InlayHint,
    InlayHintParams, InsertTextFormat, Location, Position, ProgressToken, Range, ReferenceParams,
    SignatureHelp, SignatureHelpParams, TextEdit, Uri, WorkspaceFolder,
};
use my_string::NuVec;
use project::{Project, get_project_artifacts, project_kind_to_project};
use references::{self, ReferenceUnit, ReferencesContext};
use serde_json::Value;
use tokio::task::JoinSet;
use variables::VariableContext;

use crate::snipptes;
use definition::{self, DefinitionContext};

pub struct Backend {
    pub error_files: Arc<Mutex<HashSet<String>>>,
    pub projects: Arc<RwLock<Vec<Project>>>,
    pub document_map: Arc<RwLock<HashMap<NuVec, Document>>>,
    pub class_map: Arc<RwLock<HashMap<NuVec, Class>>>,
    pub reference_map: Arc<Mutex<HashMap<NuVec, Vec<ReferenceUnit>>>>,
    pub client_capabilities: Arc<Option<ClientCapabilities>>,
    pub connection: Arc<Connection>,
    pub config: Configuration,
}

impl Backend {
    #[must_use]
    pub fn new(connection: Connection) -> Self {
        Self {
            connection: Arc::new(connection),
            error_files: Arc::new(Mutex::new(HashSet::new())),
            document_map: Arc::new(RwLock::new(HashMap::new())),
            class_map: Arc::new(RwLock::new(HashMap::new())),
            reference_map: Arc::new(Mutex::new(HashMap::new())),
            client_capabilities: Arc::new(None),
            config: Configuration::default(),
            projects: Arc::new(RwLock::new(Vec::new())),
        }
    }

    fn compile(path: &str, project: &Project) -> Option<Vec<CompileErrorMessage>> {
        let cache_dir = &common::CACHE_DIR;
        if path.starts_with(cache_dir.as_str()) {
            return None;
        }
        match &project.kind {
            ProjectKind::Maven { executable } => {
                match maven::compile::generate_classpath(executable) {
                    Ok(classpath) => {
                        match compile::maven_compile_java_file(path, &classpath, &project.dir) {
                            Ok(errors) => return Some(errors),
                            Err(e) => eprintln!("Compile error: {e:?}"),
                        }
                    }
                    e => eprintln!("Failed to load classpath {e:?}"),
                }
            }
            ProjectKind::Gradle { executable, .. } => {
                if let Some(errors) = gradle::compile::compile_java(executable, &project.dir) {
                    return Some(errors);
                }
            }
            ProjectKind::Unknown => match compile::compile_java_file(path) {
                Ok(errors) => return Some(errors),
                Err(e) => eprintln!("Compile error: {e:?}"),
            },
        }
        None
    }

    fn publish_compile_errors(
        &self,
        errors: Vec<CompileErrorMessage>,
        current_file: &Uri,
    ) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut emap = HashMap::<String, Vec<CompileErrorMessage>>::new();
        let Ok(mut error_files) = self.error_files.lock() else {
            eprintln!("error_files mutex poisoned");
            return Vec::new();
        };
        for e in errors {
            error_files.insert(e.path.clone());
            if let Some(list) = emap.get_mut(&e.path) {
                list.push(e);
            } else {
                emap.insert(e.path.clone(), vec![e]);
            }
        }

        for path in error_files.iter() {
            let Some(path) = path.get(..) else {
                continue;
            };
            if let Ok(uri) = source_to_uri(&NuVec::new(path.as_bytes())) {
                if let Some(errs) = emap.get(path) {
                    if &uri == current_file {
                        out.extend(errs.iter().map(compile_error_to_diagnostic));
                    } else {
                        let errs: Vec<Diagnostic> =
                            errs.iter().map(compile_error_to_diagnostic).collect();
                        // When not current file then we don't know the version
                        send_diagnostic(&self.connection.clone(), uri, errs, None);
                    }
                } else {
                    // When not current file then we don't know the version
                    send_diagnostic(&self.connection.clone(), uri, vec![], None);
                }
            }
        }
        out
    }

    pub async fn initialized(
        progress: Option<ProgressToken>,
        con: Arc<Connection>,
        class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
        reference_map: Arc<Mutex<HashMap<NuVec, Vec<ReferenceUnit>>>>,
        path: &OsString,
        projects: Arc<RwLock<Vec<Project>>>,
    ) {
        let progress = Arc::new(progress);
        progress_start_option_token(&con, &progress, "Init");
        let mut handles = JoinSet::new();
        {
            let con = con.clone();
            let class_map = class_map.clone();
            let path = path.to_owned();
            handles.spawn(async move {
                let task = "Load jdk";
                let progress = Arc::new(Option::Some(ProgressToken::String(task.to_owned())));
                let (sender, receiver) =
                    tokio::sync::watch::channel::<TaskProgress>(TaskProgress {
                        percentage: 0,
                        error: false,
                        message: "...".to_string(),
                    });

                progress_start_option_token(&con.clone(), &progress, task);
                tokio::select! {
                    () = read_forward(receiver, con.clone(), task.to_owned(), progress.clone())  => {},
                    _ = jdk::load_classes(class_map, sender, &path) => {}
                }
                progress_end_option_token(&con.clone(), &progress, task);
            });
        }
        {
            let Ok(projs) = projects.read() else {
                return;
            };

            let project_artifacts = get_project_artifacts(&projs);

            for p in projs.clone() {
                load_project_deps_main(
                    &progress,
                    &mut handles,
                    &project_artifacts,
                    &p,
                    &con,
                    class_map,
                );

                {
                    let con = con.clone();
                    let project_dir = PathBuf::from(p.dir.clone());
                    let class_map = class_map.clone();
                    let reference_map = reference_map.clone();
                    handles.spawn(async move {
                        load_project_files(p, con, project_dir, class_map, reference_map).await;
                    });
                }
            }
        }

        let _ = handles.join_all().await;

        progress_end_option_token(&con, &progress, "Init");
    }

    pub fn did_open(&self, params: &DidOpenTextDocumentParams) {
        let dk = get_document_map_key(&params.text_document.uri);
        if !dk.to_lowercase().ends_with(b".java") {
            return;
        }

        let mut current_file_diagnostics = Vec::new();
        if self.config.auto_compile {
            self.compile_project_file(
                &params.text_document.uri,
                dk.to_str(),
                &mut current_file_diagnostics,
            );
        }
        match open_document(
            &dk,
            &params.text_document.text,
            Some(params.text_document.version),
            &self.document_map,
        ) {
            Ok(()) => {}
            Err(DocumentError::Diagnostic(diag)) => {
                current_file_diagnostics.push(*diag);
            }
            Err(e) => {
                eprintln!("Error while on_open: {e:?}");
            }
        }
        send_diagnostic(
            &self.connection,
            params.text_document.uri.clone(),
            current_file_diagnostics,
            Some(params.text_document.version),
        );
    }
    pub fn did_close(&self, params: &DidCloseTextDocumentParams) {
        let key = get_document_map_key(&params.text_document.uri);
        eprintln!("Closing file: {key}");

        let Ok(mut dm) = self.document_map.write() else {
            eprintln!("document_map mutex poisoned");
            return;
        };
        dm.remove(&key);
    }

    pub fn did_change(&self, params: &DidChangeTextDocumentParams) {
        let dk = get_document_map_key(&params.text_document.uri);
        if !dk.to_lowercase().ends_with(b".java") {
            return;
        }

        let Ok(mut dm) = self.document_map.write() else {
            eprintln!("document_map mutex poisoned");
            return;
        };
        let Some(document) = dm.get_mut(&dk) else {
            eprintln!("on_change document not found");
            return;
        };
        let mut errors = Vec::new();
        if let Err(DocumentError::Diagnostic(diag)) =
            document.apply_text_changes(&params.content_changes)
        {
            errors.push(*diag);
        }
        document.version = Some(params.text_document.version);
        send_diagnostic(
            &self.connection.clone(),
            params.text_document.uri.clone(),
            errors,
            document.version,
        );
    }

    pub fn did_save(&self, params: &DidSaveTextDocumentParams) {
        let dk = get_document_map_key(&params.text_document.uri);
        if !dk.to_lowercase().ends_with(b".java") {
            return;
        }
        let mut current_file_diagnostics = Vec::new();

        let Ok(dm) = self.document_map.read() else {
            eprintln!("document_map mutex poisoned");
            return;
        };
        let Some(document) = dm.get(&dk) else {
            eprintln!("on_change document not found");
            return;
        };
        if self.config.auto_compile {
            self.compile_project_file(
                &params.text_document.uri,
                dk.to_str(),
                &mut current_file_diagnostics,
            );
        }
        if let Err(DocumentError::Diagnostic(diag)) = document.reparse_no_change() {
            current_file_diagnostics.push(*diag);
        }
        let classes = parser::update_project_java_file(dk, &document.ast);
        for class in classes {
            let class_path = class.class_path.clone();
            match references::reference_update_class(&class, &self.class_map, &self.reference_map) {
                Ok(()) => {}
                Err(e) => eprintln!("Got reference error: {e:?}"),
            }
            if let Ok(mut class_map) = self.class_map.write() {
                class_map.insert(class_path, class);
            } else {
                eprintln!("class_map mutex poisoned");
            }
        }

        send_diagnostic(
            &self.connection,
            params.text_document.uri.clone(),
            current_file_diagnostics,
            document.version,
        );
    }

    /// Only run javac on project files
    ///
    /// # Reason
    /// The jdk classes (String), will result in compiler errors.
    fn compile_project_file(
        &self,
        uri: &Uri,
        path_str: &str,
        current_file_diagnostics: &mut Vec<Diagnostic>,
    ) {
        let Some(project) = self.get_project(uri) else {
            return;
        };
        if let Some(errors) = Self::compile(path_str, &project) {
            current_file_diagnostics.extend(self.publish_compile_errors(errors, uri));
        }
    }

    pub fn hover(&self, params: &HoverParams) -> Option<Hover> {
        let dk = get_document_map_key(&params.text_document_position_params.text_document.uri);
        if !dk.to_lowercase().ends_with(b".java") {
            return None;
        }
        let Ok(dm) = self.document_map.read() else {
            eprintln!("document_map mutex poisoned");
            return None;
        };
        let document = dm.get(&dk)?;
        let point = to_ast_point(params.text_document_position_params.position);
        let imports = imports::imports(&document.ast);

        let class = self.get_class(document)?;

        let vars = match variables::get_vars(
            &document.ast,
            &VariableContext {
                point: Some(point),
                imports: &imports,
                class: &class,
                class_map: self.class_map.clone(),
            },
        ) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Could not get vars: {e:?}");
                None
            }
        }?;

        match hover::base(
            &document.ast,
            &point,
            &vars,
            &imports,
            &self.class_map,
            self.config.plaintext_hover,
        ) {
            Ok(hover) => Some(hover),
            Err(e) => {
                eprintln!("Error while hover: {e:?}");
                None
            }
        }
    }

    pub fn formatting(&self, params: DocumentFormattingParams) -> Option<Vec<TextEdit>> {
        let uri = params.text_document.uri;
        self.base_formatting(&params.options, &uri)
    }

    pub fn on_type_formatting(
        &self,
        params: DocumentOnTypeFormattingParams,
    ) -> Option<Vec<TextEdit>> {
        let uri = params.text_document_position.text_document.uri;
        self.base_formatting(&params.options, &uri)
    }

    fn base_formatting(&self, options: &FormattingOptions, uri: &Uri) -> Option<Vec<TextEdit>> {
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        if matches!(&self.config.formatter, config::FormatterConfig::None) {
            Configuration::missing("formatter");
            return None;
        }
        let Ok(mut dm) = self.document_map.write() else {
            eprintln!("document_map mutex poisoned");
            return None;
        };
        let Some(document) = dm.get_mut(&get_document_map_key(uri)) else {
            eprintln!("Document is not opened.");
            return None;
        };
        // Skip format if ast is invalid
        document.reparse_no_change().ok()?;

        let editorconfig = if let Some(project) = self.get_project(uri) {
            let mut editorconfig = project.editorconfig;
            if options.insert_spaces {
                if editorconfig.indent_style.is_none() {
                    editorconfig.indent_style = Some(IndentStyle::Space);
                }
                if editorconfig.indent_size.is_none() {
                    editorconfig.indent_size = Some(options.tab_size as usize);
                }
            } else if editorconfig.indent_style.is_none() {
                editorconfig.indent_style = Some(IndentStyle::Tab);
            }
            editorconfig
        } else {
            EditorConfig::default()
        };
        let in_string = document.rope.to_string();
        match formatter::format(
            &self.config.formatter,
            &document.ast,
            in_string.as_bytes(),
            &editorconfig.to_filled(),
        ) {
            Ok(o) => {
                let out = String::from_utf8_lossy(&o);
                let lines = document.rope.lines().len();
                let lines = u32::try_from(lines).unwrap_or_default();
                Some(vec![TextEdit::new(
                    Range::new(Position::new(0, 0), Position::new(lines, 0)),
                    out.to_string(),
                )])
            }
            Err(e) => {
                eprintln!("Got formatter error {e:?}");
                None
            }
        }
    }

    pub fn completion(&self, params: CompletionParams) -> Option<CompletionResponse> {
        let params = params.text_document_position;
        let uri = params.text_document.uri;
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        let document = self.get_document(&uri)?;

        let mut out = vec![];
        let point = to_ast_point(params.position);
        let imports = imports::imports(&document.ast);

        if let Some(imp) = completion::imports(&document, &point, &self.class_map) {
            return Some(CompletionResponse::List(CompletionList {
                is_incomplete: true,
                items: imp,
            }));
        }
        if let Some(par) = completion::parameter(&document, &point) {
            out.extend(completion::classes(
                &document,
                &point,
                &imports,
                &self.class_map,
            ));
            out.extend(par);
            return Some(CompletionResponse::Array(out));
        }

        out.push(snippet_completion("main", snipptes::MAIN));
        out.push(snippet_completion("function", snipptes::FUNCTION));
        out.push(snippet_completion("if", snipptes::IF));
        out.push(snippet_completion("switch", snipptes::SWITCH));

        let class = self.get_class(&document)?;

        let vars = match variables::get_vars(
            &document.ast,
            &VariableContext {
                point: Some(point),
                imports: &imports,
                class: &class,
                class_map: self.class_map.clone(),
            },
        ) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Could not get vars: {e:?}");
                None
            }
        }?;

        match completion::complete_call_chain(
            &document,
            &point,
            &vars,
            &imports,
            &class,
            &self.class_map.clone(),
        ) {
            Ok(call_chain) => {
                out.extend(call_chain);
            }
            Err(e) => {
                eprintln!("Error while completion: {e:?}");
            }
        }
        out.extend(completion::static_methods(
            &document.ast,
            &imports,
            &self.class_map,
        ));
        out.extend(completion::complete_vars(&vars));
        out.extend(completion::classes(
            &document,
            &point,
            &imports,
            &self.class_map,
        ));

        Some(CompletionResponse::Array(out))
    }

    pub fn goto_definition(&self, params: GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        let params = params.text_document_position_params;
        let uri = params.text_document.uri;

        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        let document = self.get_document(&uri)?;

        let point = to_ast_point(params.position);
        let imports = imports::imports(&document.ast);
        let class = self.get_class(&document)?;

        let vars = match variables::get_vars(
            &document.ast,
            &VariableContext {
                point: Some(point),
                imports: &imports,
                class: &class,
                class_map: self.class_map.clone(),
            },
        ) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Could not get vars: {e:?}");
                None
            }
        }?;

        let context = DefinitionContext {
            document_uri: uri,
            point: &point,
            vars: &vars,
            imports: &imports,
            class: &class,
            class_map: self.class_map.clone(),
            document_map: &self.document_map,
        };

        match definition::class(&document.ast, &context, &self.document_map) {
            Ok(definition) => return Some(definition),
            Err(e) => {
                eprintln!("Error while class definition: {e:?}");
            }
        }
        let call_chain = get_call_chain(&document.ast, &point);
        match definition::call_chain_definition(&call_chain, &context) {
            Ok(definition) => return Some(definition),
            Err(e) => {
                eprintln!("Error while call_chain definition: {e:?}");
            }
        }
        None
    }

    pub fn references(&self, params: ReferenceParams) -> Option<Vec<Location>> {
        let params = params.text_document_position;
        let uri = params.text_document.uri;
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }

        let document = self.get_document(&uri)?;

        let point = to_ast_point(params.position);
        let imports = imports::imports(&document.ast);
        let class = self.get_class(&document)?;
        let vars = match variables::get_vars(
            &document.ast,
            &VariableContext {
                point: Some(point),
                imports: &imports,
                class: &class,
                class_map: self.class_map.clone(),
            },
        ) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Could not get vars: {e:?}");
                None
            }
        }?;
        match class_action(&document.ast, &point, &vars, &imports, &self.class_map) {
            Ok((class, _range)) => {
                if let Some(value) = references::class_path(
                    &class.class_path,
                    &self.reference_map,
                    &self.class_map,
                    &self.document_map,
                ) {
                    return Some(value);
                }
            }
            Err(e) => eprintln!("Got reference class error: {e:?}"),
        }
        let call_chain = get_call_chain(&document.ast, &point);
        let class = self.get_class(&document)?;
        let context = ReferencesContext {
            point: &point,
            imports: &imports,
            class_map: self.class_map.clone(),
            class: &class,
            vars: &vars,
        };

        match references::call_chain_references(
            &call_chain,
            &context,
            &self.reference_map,
            &self.document_map,
        ) {
            Ok(refs) => Some(refs),
            Err(e) => {
                eprintln!("Got reference call_chain error: {e:?}");
                None
            }
        }
    }

    pub fn code_action(&self, params: CodeActionParams) -> Option<CodeActionResponse> {
        let path_str = params.text_document.uri.path().as_str().to_lowercase();

        // Is already lowercase
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        if !path_str.ends_with(".java") {
            if path_str.ends_with("pom.xml")
                || path_str.ends_with("build.gradle")
                || path_str.ends_with("build.gradle.kts")
            {
                return Some(vec![
                    CodeActionOrCommand::Command(Command {
                        title: "Reload Dependencies".to_string(),
                        command: COMMAND_RELOAD_DEPENDENCIES.to_owned(),
                        arguments: None,
                    }),
                    CodeActionOrCommand::Command(Command {
                        title: "Update Dependencies".to_string(),
                        command: COMMAND_UPDATE_DEPENDENCIES.to_owned(),
                        arguments: None,
                    }),
                ]);
            }
            return None;
        }
        let document = self.get_document(&params.text_document.uri)?;
        let current_file = params.text_document.uri;
        match code_action::generate_class(&document.ast, &current_file) {
            Ok(None) => (),
            Ok(Some(e)) => return Some(vec![e]),
            Err(e) => {
                eprintln!("Got error code_action generate class: {e:?}");
            }
        }
        let point = to_ast_point(params.range.start);

        let imports = imports::imports(&document.ast);

        let class = self.get_class(&document)?;

        if let Some(imps) = code_action::import_jtype(
            &document.ast,
            &point,
            &imports,
            &self.class_map,
            &current_file,
        ) {
            return Some(imps);
        }
        let vars = match variables::get_vars(
            &document.ast,
            &VariableContext {
                point: Some(point),
                imports: &imports,
                class: &class,
                class_map: self.class_map.clone(),
            },
        ) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Could not get vars: {e:?}");
                None
            }
        }?;

        let context = CodeActionContext {
            point: &point,
            imports: &imports,
            class_map: self.class_map.clone(),
            class: &class,
            vars: &vars,
            current_file: &current_file,
        };

        match code_action::replace_with_value_type(&document.ast, &context) {
            Ok(None) => (),
            Ok(Some(e)) => return Some(vec![e]),
            Err(e) => {
                eprintln!("Got error code_action replace with value: {e:?}");
            }
        }

        None
    }

    pub fn document_symbol(&self, params: DocumentSymbolParams) -> Option<DocumentSymbolResponse> {
        let uri = params.text_document.uri;
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        let document = self.get_document(&uri)?;

        let mut symbols = vec![];
        position::get_class_position(&document.ast, None, &mut symbols);
        position::get_method_position(&document.ast, None, None, &mut symbols);
        position::get_field_position(&document.ast, None, &mut symbols);
        let symbols = position::symbols_to_document_symbols(&symbols, &uri);
        Some(DocumentSymbolResponse::Flat(symbols))
    }

    pub fn signature_help(&self, params: SignatureHelpParams) -> Option<SignatureHelp> {
        if !params
            .text_document_position_params
            .text_document
            .uri
            .path()
            .as_str()
            .to_lowercase()
            .ends_with(".java")
        {
            return None;
        }
        let uri = params.text_document_position_params.text_document.uri;
        let document = self.get_document(&uri)?;

        let point = to_ast_point(params.text_document_position_params.position);
        let class = self.get_class(&document)?;

        match signature::signature_driver(&document, &point, &class, &self.class_map) {
            Ok(hover) => Some(hover),
            Err(e) => {
                eprintln!("Error while signature_help: {e:?}");
                None
            }
        }
    }

    #[must_use]
    pub fn execute_command(&mut self, params: ExecuteCommandParams) -> Option<Value> {
        let progress = params.work_done_progress_params.work_done_token;
        match params.command.as_str() {
            COMMAND_RELOAD_DEPENDENCIES => command::reload_dependencies(
                self.connection.clone(),
                progress,
                self.class_map.clone(),
                &self.projects.clone(),
            ),
            COMMAND_UPDATE_DEPENDENCIES => {
                command::update_dependencies(
                    self.connection.clone(),
                    progress,
                    self.class_map.clone(),
                    &self.projects.clone(),
                );
                None
            }
            COMMAND_CMD => {
                if let Err(e) = command::cmd(&self.connection, &params.arguments, progress) {
                    eprintln!("Got error in Command: {e:?}");
                }
                None
            }
            COMMAND_TOGGLE_AUTOCOMPILE => {
                self.config.auto_compile = !self.config.auto_compile;
                None
            }
            u => {
                eprintln!("Unhandled command: {u}");
                None
            }
        }
    }

    pub fn code_lens(&self, params: CodeLensParams) -> Vec<CodeLens> {
        let uri = params.text_document.uri;
        let file = uri.path().as_str().to_lowercase();
        let mut out = Vec::new();
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        if !file.ends_with(".java") {
            return out;
        }
        let Some(document) = self.get_document(&uri) else {
            return out;
        };
        let Some(project) = self.get_project(&uri) else {
            return out;
        };
        match code_lens::tests(&document.ast, &file, &project.kind, &self.config, &mut out) {
            Ok(()) | Err(CodeLensError::SkipFile) => (),
            Err(e) => {
                eprintln!("Got error running CodeLens: {e:?}");
            }
        }
        out
    }
    pub fn folding_range(&self, params: lsp_types::FoldingRangeParams) -> Vec<FoldingRange> {
        let uri = params.text_document.uri;
        let file = uri.path().as_str().to_lowercase();
        let mut out = Vec::new();
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        if !file.ends_with(".java") {
            return out;
        }
        let Some(document) = self.get_document(&uri) else {
            return out;
        };
        match folding_range::fold(&document.ast, &mut out) {
            Ok(()) => (),
            Err(e) => {
                eprintln!("Got error running FoldingRange: {e:?}");
            }
        }
        out
    }

    pub fn did_change_folders(&self, params: &lsp_types::DidChangeWorkspaceFoldersParams) {
        self.fill_projects(Some(params.event.added.clone()));
    }

    pub fn document_link(&self, params: DocumentLinkParams) -> Option<Vec<DocumentLink>> {
        let uri = params.text_document.uri;
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        let document = self.get_document(&uri)?;
        get_document_link(&uri, &document)
    }

    pub fn inlay_hint(&self, params: InlayHintParams) -> Option<Vec<InlayHint>> {
        let uri = params.text_document.uri;
        if !uri.path().as_str().to_lowercase().ends_with(".java") {
            return None;
        }
        let document = self.get_document(&uri)?;
        let class = self.get_class(&document)?;
        let imports = imports::imports(&document.ast);

        get_inlay_hint(&document, &class, &imports, self.class_map.clone())
    }

    fn get_class(&self, doc: &Document) -> Option<Class> {
        let Some(class_path) = get_class_path(&doc.ast) else {
            eprintln!("Could not get class_path");
            return None;
        };
        if let Ok(cm) = self.class_map.read()
            && let Some(cl) = cm.get(&class_path)
        {
            Some(cl.clone())
        } else if let Some(path) = doc.path.to_str() {
            let class = parser::update_project_java_file(NuVec::new(path.as_bytes()), &doc.ast);
            class.first().map(ToOwned::to_owned)
        } else {
            eprintln!("Could not find class {class_path}");
            None
        }
    }

    fn get_document(&self, uri: &Uri) -> Option<Document> {
        if let Ok(dm) = self.document_map.read()
            && let Some(doc) = dm.get(&get_document_map_key(uri))
        {
            Some(doc.clone())
        } else {
            eprintln!("Document is not opened.");
            None
        }
    }

    pub fn fill_config(&mut self, initialization_options: Option<Value>) {
        let Some(Value::Object(init)) = initialization_options else {
            return;
        };
        if let Some(Value::Bool(editor_runs_commands)) = init.get("editor_runs_commands") {
            self.config.editor_runs_commands = *editor_runs_commands;
        }
        if let Some(Value::Bool(plaintext_hover)) = init.get("plaintext_hover") {
            self.config.plaintext_hover = *plaintext_hover;
        }
        if let Some(Value::Bool(auto_compile)) = init.get("auto_compile") {
            self.config.auto_compile = *auto_compile;
        }
        if let Some(Value::String(formatter)) = init.get("formatter") {
            match formatter.to_lowercase().as_str() {
                "none" | "" => {
                    self.config.formatter = FormatterConfig::None;
                }
                "internal" => {
                    self.config.formatter = FormatterConfig::Internal;
                }
                _ => {
                    eprintln!("Only formatters none and internal are supported");
                }
            }
        }
    }

    pub fn fill_projects(&self, workspace_folders: Option<Vec<WorkspaceFolder>>) {
        let Some(path) = std::env::var_os("PATH") else {
            return;
        };
        let mut added = Vec::new();
        if let Ok(mut projects) = self.projects.write()
            && let Some(wf) = workspace_folders
        {
            for w in wf {
                let dir = get_document_map_key(&w.uri);

                if projects.iter().any(|i| dir == i.dir) {
                    continue;
                }
                if let Ok(kind) =
                    common::project_kind::get_project_kind(&PathBuf::from(&dir.to_str()), &path)
                {
                    let p = project_kind_to_project(dir.to_str(), kind);
                    added.push(p.clone());
                    projects.push(p);
                }
            }
        }
        let con = self.connection.clone();
        let class_map = self.class_map.clone();
        let reference_map = self.reference_map.clone();
        let projects = self.projects.clone();
        let t = tokio::runtime::Handle::current();
        let task = "Load Added proejects";
        let progress = Arc::new(Some(ProgressToken::String(String::from(task))));
        progress_start_option_token(&con, &progress, task);
        t.spawn(async move {
            let mut handles = JoinSet::new();
            if let Ok(projs) = projects.read() {
                let project_artifacts = get_project_artifacts(&projs);
                for p in added {
                    load_project_deps_main(
                        &progress,
                        &mut handles,
                        &project_artifacts,
                        &p,
                        &con,
                        &class_map,
                    );

                    {
                        let con = con.clone();
                        let project_dir = PathBuf::from(p.dir.clone());
                        let class_map = class_map.clone();
                        let reference_map = reference_map.clone();
                        let p = p.clone();
                        handles.spawn(async move {
                            load_project_files(p, con, project_dir, class_map, reference_map).await;
                        });
                    }
                }
            }
            let _ = handles.join_all().await;
            progress_end_option_token(&con, &progress, task);
        });
    }

    fn get_project(&self, uri: &Uri) -> Option<Project> {
        let path = get_document_map_key(uri);
        let Ok(projects) = self.projects.read() else {
            return None;
        };
        for p in projects.iter() {
            if path.starts_with(p.dir.as_bytes()) {
                return Some(p.clone());
            }
        }
        None
    }
}

fn load_project_deps_main(
    progress: &Arc<Option<lsp_types::NumberOrString>>,
    handles: &mut JoinSet<()>,
    project_artifacts: &Arc<Vec<String>>,
    p: &Project,
    con: &Arc<Connection>,
    class_map: &Arc<RwLock<HashMap<NuVec, Class>>>,
) {
    let use_cache = true;
    let online = false;
    match p.kind.clone() {
        ProjectKind::Maven { .. } => {
            reload_maven_project(
                con,
                progress.clone(),
                class_map,
                handles,
                project_artifacts,
                p,
                online,
                use_cache,
            );
        }
        ProjectKind::Gradle {
            executable,
            path_build_gradle: _,
        } => reload_gradle_project(
            con,
            class_map,
            PathBuf::from(p.dir.clone()).as_path(),
            executable,
            handles,
            online,
            use_cache,
        ),
        ProjectKind::Unknown => (),
    }
}

async fn load_project_files(
    p: Project,
    con: Arc<Connection>,
    project_dir: PathBuf,
    class_map: Arc<RwLock<HashMap<NuVec, Class>>>,
    reference_map: Arc<Mutex<HashMap<NuVec, Vec<ReferenceUnit>>>>,
) {
    let task = format!("Project {}", p.artifact_id);
    let project_dir = project_dir.as_path();
    let progress = Arc::new(Option::Some(ProgressToken::String(task.clone())));
    progress_start_option_token(&con, &progress, &task);
    progress_update_percentage_option_token(
        &con.clone(),
        &progress,
        &task,
        "project paths".to_string(),
        1,
    );
    let project_classes = match p.kind {
        ProjectKind::Maven { .. } => maven::project::load_project_folders(project_dir).await,
        ProjectKind::Gradle { .. } => gradle::project::load_project_folders(project_dir).await,
        ProjectKind::Unknown => {
            let mut dirs = VecDeque::with_capacity(255);
            dirs.push_back(project_dir.to_path_buf());
            loader::load_java_files(dirs).await
        }
    };
    let for_refs = project_classes.clone();
    if let Ok(mut cm) = class_map.write() {
        cm.reserve(project_classes.len());
        for class in project_classes {
            cm.insert(class.class_path.clone(), class);
        }
    } else {
        eprintln!("class_map mutex poisoned");
    }
    progress_update_percentage_option_token(
        &con.clone(),
        &progress,
        &task,
        "Reference map".to_string(),
        50,
    );
    match references::init_reference_map(&for_refs, &class_map, &reference_map) {
        Ok(()) => (),
        Err(e) => eprintln!("Got reference error: {e:?}"),
    }
    progress_end_option_token(&con.clone(), &progress, &task);
}

fn snippet_completion(name: &str, content: &str) -> CompletionItem {
    CompletionItem {
        label: String::from(name),
        kind: Some(CompletionItemKind::SNIPPET),
        insert_text: Some(String::from(content)),
        insert_text_format: Some(InsertTextFormat::SNIPPET),
        ..Default::default()
    }
}

fn compile_error_to_diagnostic(e: &CompileErrorMessage) -> Diagnostic {
    let r = u32::try_from(e.row).unwrap_or_default();
    let c = u32::try_from(e.col).unwrap_or_default();
    let p = Position::new(r.saturating_sub(1), c);
    Diagnostic::new(
        Range::new(p, p),
        Some(DiagnosticSeverity::ERROR),
        None,
        Some(match e.source {
            compile::Source::Javac => "javac".to_string(),
            compile::Source::JavaLsp => SERVER_NAME.to_string(),
        }),
        e.message.clone(),
        None,
        None,
    )
}
