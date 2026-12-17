use std::{collections::HashSet, path::Path, sync::OnceLock};

use ast_grep_core::{
    AstGrep, Doc, Language, Node,
    matcher::{Pattern, PatternBuilder, PatternError},
    tree_sitter::{LanguageExt, StrDoc, TSLanguage},
};
use ast_grep_language::SupportLang;
use ast_grep_outline::{
    DEFAULT_OUTLINE_RULES,
    combined_extractor::CombinedExtractors,
    extractor::parse_outline_rules,
    model::{OutlineEntry, SymbolType},
};
#[cfg(windows)]
use tree_sitter_scss_windows as tree_sitter_scss;

use crate::domain::{CodeSymbol, Coverage, SourcePoint, nest_symbols};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeLanguage {
    Agentica,
    Bash,
    C,
    Cpp,
    Css,
    Eex,
    Elixir,
    Go,
    Heex,
    Html,
    JavaScript,
    Php,
    Python,
    Racket,
    Ruby,
    Rust,
    Scss,
    Sql,
    Tsx,
    TypeScript,
    Zig,
}

const LANGUAGE_NAMES: [(CodeLanguage, &str); 21] = [
    (CodeLanguage::Agentica, "agentica"),
    (CodeLanguage::Bash, "bash"),
    (CodeLanguage::C, "c"),
    (CodeLanguage::Cpp, "cpp"),
    (CodeLanguage::Css, "css"),
    (CodeLanguage::Eex, "eex"),
    (CodeLanguage::Elixir, "elixir"),
    (CodeLanguage::Go, "go"),
    (CodeLanguage::Heex, "heex"),
    (CodeLanguage::Html, "html"),
    (CodeLanguage::JavaScript, "javascript"),
    (CodeLanguage::Php, "php"),
    (CodeLanguage::Python, "python"),
    (CodeLanguage::Racket, "racket"),
    (CodeLanguage::Ruby, "ruby"),
    (CodeLanguage::Rust, "rust"),
    (CodeLanguage::Scss, "scss"),
    (CodeLanguage::Sql, "sql"),
    (CodeLanguage::Tsx, "tsx"),
    (CodeLanguage::TypeScript, "typescript"),
    (CodeLanguage::Zig, "zig"),
];

impl CodeLanguage {
    /// Routes by the last extension, so `.html.heex` is HEEx and `.html.eex`
    /// is EEx rather than HTML. `.h` headers go to C++, whose grammar also
    /// accepts nearly all C.
    pub fn for_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if matches!(name, "Gemfile" | "Rakefile") {
            return Some(Self::Ruby);
        }
        let (_, extension) = name.rsplit_once('.')?;
        Some(match extension {
            "agc" => Self::Agentica,
            "sh" | "bash" => Self::Bash,
            "c" => Self::C,
            "h" | "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" | "ipp" | "tpp" => {
                Self::Cpp
            }
            "css" => Self::Css,
            "eex" | "leex" => Self::Eex,
            "ex" | "exs" => Self::Elixir,
            "go" => Self::Go,
            "heex" => Self::Heex,
            "html" | "htm" => Self::Html,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "php" => Self::Php,
            "py" | "pyi" => Self::Python,
            "rkt" | "rktl" => Self::Racket,
            "rb" | "rake" | "gemspec" => Self::Ruby,
            "rs" => Self::Rust,
            "scss" => Self::Scss,
            "sql" => Self::Sql,
            "tsx" => Self::Tsx,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "zig" | "zon" => Self::Zig,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        LANGUAGE_NAMES
            .iter()
            .find(|(language, _)| *language == self)
            .map(|(_, name)| *name)
            .expect("every language has a name")
    }

    pub fn from_name(name: &str) -> Option<Self> {
        LANGUAGE_NAMES
            .iter()
            .find(|(_, candidate)| *candidate == name)
            .map(|(language, _)| *language)
    }
}

pub struct Outline {
    pub symbols: Vec<CodeSymbol>,
    pub coverage: Coverage,
}

pub fn outline(language: CodeLanguage, source: &str) -> Outline {
    let mut symbols = Vec::new();
    let origin = Origin::default();
    let errors = match language {
        CodeLanguage::Agentica => agentica(source, &mut symbols),
        CodeLanguage::Bash => bash(source, &mut symbols),
        CodeLanguage::C => {
            c_declarations(SupportLang::C, source, &mut symbols);
            bundled(SupportLang::C, source, origin, &mut symbols)
        }
        CodeLanguage::Cpp => {
            cpp_namespaces(source, &mut symbols);
            c_declarations(SupportLang::Cpp, source, &mut symbols);
            bundled(SupportLang::Cpp, source, origin, &mut symbols)
        }
        CodeLanguage::Css => styles(
            SupportLang::Css.ast_grep(source).root(),
            origin,
            &mut symbols,
        ),
        CodeLanguage::Eex => {
            eex(source, &mut symbols);
            false
        }
        CodeLanguage::Elixir => elixir(source, &mut symbols),
        CodeLanguage::Go => bundled(SupportLang::Go, source, origin, &mut symbols),
        CodeLanguage::Heex => heex(source, origin, &mut symbols),
        CodeLanguage::Html => html(source, &mut symbols),
        CodeLanguage::JavaScript => {
            javascript(SupportLang::JavaScript, source, origin, &mut symbols)
        }
        CodeLanguage::Php => bundled(SupportLang::Php, source, origin, &mut symbols),
        CodeLanguage::Python => bundled(SupportLang::Python, source, origin, &mut symbols),
        CodeLanguage::Racket => racket(source, &mut symbols),
        CodeLanguage::Ruby => bundled(SupportLang::Ruby, source, origin, &mut symbols),
        CodeLanguage::Rust => bundled(SupportLang::Rust, source, origin, &mut symbols),
        CodeLanguage::Scss => styles(Scss.ast_grep(source).root(), origin, &mut symbols),
        CodeLanguage::Sql => sql(source, &mut symbols),
        CodeLanguage::Tsx => javascript(SupportLang::Tsx, source, origin, &mut symbols),
        CodeLanguage::TypeScript => {
            javascript(SupportLang::TypeScript, source, origin, &mut symbols)
        }
        CodeLanguage::Zig => zig(source, &mut symbols),
    };
    nest_symbols(&mut symbols);
    if language == CodeLanguage::Elixir {
        qualify_nested_modules(&mut symbols);
    }
    let coverage = if language == CodeLanguage::Eex {
        Coverage::Partial("EEx directives only".to_owned())
    } else if errors {
        Coverage::Partial("syntax errors".to_owned())
    } else {
        Coverage::Complete
    };
    Outline { symbols, coverage }
}

/// Zero-based position of an embedded document inside its file.
#[derive(Debug, Clone, Copy, Default)]
struct Origin {
    line: usize,
    column: usize,
}

impl Origin {
    fn point(self, line: usize, column: usize) -> SourcePoint {
        SourcePoint {
            line: self.line + line + 1,
            column: if line == 0 { self.column } else { 0 } + column + 1,
        }
    }

    fn inside<D: Doc>(self, node: &Node<'_, D>) -> Self {
        let start = node.start_pos();
        Self {
            line: self.line + start.line(),
            column: if start.line() == 0 { self.column } else { 0 } + start.column(node),
        }
    }

    fn after<D: Doc>(self, node: &Node<'_, D>) -> Self {
        let end = node.end_pos();
        Self {
            line: self.line + end.line(),
            column: if end.line() == 0 { self.column } else { 0 } + end.column(node),
        }
    }
}

const BUNDLED: [SupportLang; 10] = [
    SupportLang::C,
    SupportLang::Cpp,
    SupportLang::Go,
    SupportLang::JavaScript,
    SupportLang::Php,
    SupportLang::Python,
    SupportLang::Ruby,
    SupportLang::Rust,
    SupportLang::Tsx,
    SupportLang::TypeScript,
];

/// Bundled C and C++ rules that read a declared name straight from the
/// `declarator` field; `c_declarations` replaces them, since that field holds
/// `*name` or `&name` for pointers and references.
const REPLACED_RULES: [&str; 6] = [
    "c-function",
    "c-global-variable",
    "c-struct-field",
    "cpp-function",
    "cpp-member-method",
    "cpp-member-field",
];

/// Only rules for compiled-in grammars are compiled: ast-grep panics when it
/// builds a matcher for a grammar whose feature is off.
fn extractors(language: SupportLang) -> &'static CombinedExtractors<SupportLang> {
    static EXTRACTORS: OnceLock<Vec<(SupportLang, CombinedExtractors<SupportLang>)>> =
        OnceLock::new();
    EXTRACTORS
        .get_or_init(|| {
            let mut grouped = BUNDLED.map(|language| (language, Vec::new()));
            let mut replaced = 0;
            for rule in parse_outline_rules::<SupportLang>(DEFAULT_OUTLINE_RULES)
                .expect("bundled outline rules deserialize")
            {
                if REPLACED_RULES.contains(&rule.common().id.as_str()) {
                    replaced += 1;
                    continue;
                }
                if let Some((_, rules)) = grouped
                    .iter_mut()
                    .find(|(language, _)| *language == rule.common().language)
                {
                    rules.push(rule);
                }
            }
            // A renamed bundled rule would list its symbols twice; the C/C++
            // outline test catches that, so release builds do not panic.
            debug_assert_eq!(
                replaced,
                REPLACED_RULES.len(),
                "every replaced bundled rule exists"
            );
            grouped
                .into_iter()
                .map(|(language, rules)| {
                    let extractors = CombinedExtractors::try_from(rules, &Default::default())
                        .expect("bundled outline rules compile");
                    (language, extractors)
                })
                .collect()
        })
        .iter()
        .find(|(candidate, _)| *candidate == language)
        .map(|(_, extractors)| extractors)
        .expect("bundled language has extractors")
}

fn bundled(
    language: SupportLang,
    source: &str,
    origin: Origin,
    symbols: &mut Vec<CodeSymbol>,
) -> bool {
    let grep = language.ast_grep(source);
    let root = grep.root();
    let mut found = Vec::new();
    bundled_items(
        extractors(language),
        &grep,
        root.clone(),
        origin,
        &mut found,
    );
    // A nested item is found both as its parent's member and as an item.
    let mut seen = HashSet::new();
    symbols.extend(
        found
            .into_iter()
            .filter(|symbol| seen.insert((symbol.name.clone(), symbol.end))),
    );
    file_imports(language, &root, origin, symbols);
    has_errors(&root)
}

/// The first real child of `parent`: comments are named nodes too, and PHP
/// wraps `require('x')` in a parenthesized expression.
fn target<'r, D: Doc>(parent: &Node<'r, D>) -> Option<Node<'r, D>> {
    let node = parent
        .children()
        .find(|child| child.is_named() && !child.kind().contains("comment"))?;
    if node.kind() == "parenthesized_expression" {
        target(&node)
    } else {
        Some(node)
    }
}

fn first_argument<'r, D: Doc>(call: &Node<'r, D>) -> Option<Node<'r, D>> {
    target(&call.field("arguments")?)
}

/// Imports of other files that the bundled rules miss: Ruby `require_relative`
/// and `load`, PHP `require`/`include` (with their `_once` forms), Rust
/// `extern crate`, and JavaScript/TypeScript `require()`, `import()`,
/// `import x = require()`, and `export ... from`. The bundled rules outline
/// the last one as a module, so that symbol is turned into an import instead.
fn file_imports<D: Doc>(
    language: SupportLang,
    root: &Node<'_, D>,
    origin: Origin,
    symbols: &mut Vec<CodeSymbol>,
) {
    if !matches!(
        language,
        SupportLang::Ruby
            | SupportLang::Php
            | SupportLang::Rust
            | SupportLang::JavaScript
            | SupportLang::TypeScript
            | SupportLang::Tsx
    ) {
        return;
    }
    for node in root.dfs() {
        let argument = match (language, node.kind().as_ref()) {
            (SupportLang::Ruby, "call")
                if node.field("receiver").is_none()
                    && node.field("method").is_some_and(|method| {
                        matches!(method.text().as_ref(), "require_relative" | "load")
                    }) =>
            {
                first_argument(&node)
            }
            (
                SupportLang::Php,
                "require_expression"
                | "require_once_expression"
                | "include_expression"
                | "include_once_expression",
            ) => target(&node),
            (SupportLang::Rust, "extern_crate_declaration") => node.field("name"),
            (
                SupportLang::JavaScript | SupportLang::TypeScript | SupportLang::Tsx,
                "call_expression",
            ) if node.field("function").is_some_and(|function| {
                matches!(function.text().as_ref(), "require" | "import")
            }) =>
            {
                first_argument(&node)
            }
            (
                SupportLang::JavaScript | SupportLang::TypeScript | SupportLang::Tsx,
                "export_statement",
            ) => node.field("source"),
            (SupportLang::TypeScript | SupportLang::Tsx, "import_statement") => node
                .children()
                .find(|child| child.kind() == "import_require_clause")
                .and_then(|clause| clause.field("source")),
            _ => None,
        };
        let Some(argument) = argument else {
            continue;
        };
        let symbol = node_symbol(&node, argument.text().into_owned(), "import", origin);
        match symbols.iter_mut().find(|existing| {
            existing.kind == "module"
                && existing.start == symbol.start
                && existing.end == symbol.end
        }) {
            Some(existing) => existing.kind = symbol.kind,
            None => symbols.push(symbol),
        }
    }
}

/// ast-grep outlines stop at item -> member, so `module A; class B; def c`
/// would lose `c`; outlining each item's children again recovers nesting.
fn bundled_items<'r>(
    extractors: &CombinedExtractors<SupportLang>,
    grep: &'r AstGrep<StrDoc<SupportLang>>,
    node: Node<'r, StrDoc<SupportLang>>,
    origin: Origin,
    symbols: &mut Vec<CodeSymbol>,
) {
    for item in extractors.extract(node.clone()) {
        let kind = if item.is_import {
            "import".to_owned()
        } else if item.entry.ast_kind == "impl_item" {
            "impl".to_owned()
        } else {
            symbol_kind(item.entry.symbol_type)
        };
        symbols.push(entry_symbol(&item.entry, kind, origin));
        for member in &item.members {
            let kind = symbol_kind(member.entry.symbol_type);
            symbols.push(entry_symbol(&member.entry, kind, origin));
        }
        let range = &item.entry.range.byte_offset;
        let Some(item_node) = node
            .get_inner_node()
            .descendant_for_byte_range(range.start, range.end)
        else {
            continue;
        };
        for child in grep.adopt(item_node).children() {
            bundled_items(extractors, grep, child, origin, symbols);
        }
    }
}

fn symbol_kind(symbol_type: SymbolType) -> String {
    serde_json::to_value(symbol_type)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn entry_symbol(entry: &OutlineEntry<'_>, kind: String, origin: Origin) -> CodeSymbol {
    let range = &entry.range;
    CodeSymbol {
        name: symbol_name(&entry.name),
        kind,
        parent: None,
        start: origin.point(range.start.line, range.start.column),
        end: origin.point(range.end.line, range.end.column),
        signature: signature(&entry.signature),
    }
}

fn node_symbol<D: Doc>(node: &Node<'_, D>, name: String, kind: &str, origin: Origin) -> CodeSymbol {
    let start = node.start_pos();
    let end = node.end_pos();
    CodeSymbol {
        name: symbol_name(&name),
        kind: kind.to_owned(),
        parent: None,
        start: origin.point(start.line(), start.column(node)),
        end: origin.point(end.line(), end.column(node)),
        signature: signature(&node.text()),
    }
}

/// A multi-line name such as `use a::{b, c}` becomes one line.
fn symbol_name(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

fn signature(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    line.chars().take(160).collect()
}

fn has_errors<L: LanguageExt>(root: &Node<'_, StrDoc<L>>) -> bool {
    root.get_inner_node().has_error()
}

macro_rules! grammar {
    ($name:ident, $language:expr) => {
        #[derive(Clone, Copy)]
        struct $name;

        impl Language for $name {
            fn kind_to_id(&self, kind: &str) -> u16 {
                self.get_ts_language().id_for_node_kind(kind, true)
            }

            fn field_to_id(&self, field: &str) -> Option<u16> {
                self.get_ts_language()
                    .field_id_for_name(field)
                    .map(|field| field.get())
            }

            fn build_pattern(&self, builder: &PatternBuilder) -> Result<Pattern, PatternError> {
                builder.build(|source| StrDoc::try_new(source, *self))
            }
        }

        impl LanguageExt for $name {
            fn get_ts_language(&self) -> TSLanguage {
                $language.into()
            }
        }
    };
}

grammar!(Agentica, tree_sitter_agentica::LANGUAGE);
grammar!(Heex, tree_sitter_heex::LANGUAGE);
grammar!(Racket, tree_sitter_racket::LANGUAGE);
grammar!(Scss, tree_sitter_scss::language());
grammar!(Sql, tree_sitter_sequel::LANGUAGE);
grammar!(Zig, tree_sitter_zig::LANGUAGE);

fn elixir(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = SupportLang::Elixir.ast_grep(source);
    let root = grep.root();
    let mut errors = has_errors(&root);
    let mut last_definition: Option<usize> = None;
    for node in root.dfs() {
        if let Some(content) = heex_sigil(&node) {
            errors |= heex(&content.text(), Origin::default().inside(&content), symbols);
            continue;
        }
        let Some((name, kind)) = elixir_definition(&node) else {
            continue;
        };
        let symbol = node_symbol(&node, name, kind, Origin::default());
        // Consecutive clauses of one function become one symbol.
        if let Some(previous) = last_definition.map(|index| &mut symbols[index])
            && matches!(kind, "function" | "macro" | "guard")
            && previous.kind == symbol.kind
            && previous.name == symbol.name
        {
            previous.end = symbol.end;
            continue;
        }
        last_definition = Some(symbols.len());
        symbols.push(symbol);
    }
    errors
}

fn elixir_definition<D: Doc>(node: &Node<'_, D>) -> Option<(String, &'static str)> {
    if node.kind() != "call" {
        return None;
    }
    let target = node.field("target")?;
    if target.kind() != "identifier" {
        return None;
    }
    let kind = match target.text().as_ref() {
        "defmodule" | "defprotocol" => "module",
        "defimpl" => "impl",
        "def" | "defp" | "defdelegate" => "function",
        "defmacro" | "defmacrop" => "macro",
        "defguard" | "defguardp" => "guard",
        "alias" | "import" | "require" | "use" => "import",
        _ => return None,
    };
    let arguments = node.children().find(|child| child.kind() == "arguments")?;
    let first = arguments.children().find(|child| child.is_named())?;
    let name = match kind {
        "module" | "impl" | "import" => first.text().into_owned(),
        _ => elixir_function_name(&first)?,
    };
    Some((name, kind))
}

fn qualify_nested_modules(symbols: &mut [CodeSymbol]) {
    for index in 0..symbols.len() {
        let Some(parent) = symbols[index].parent else {
            continue;
        };
        if symbols[index].kind == "module" && symbols[parent].kind == "module" {
            symbols[index].name = format!("{}.{}", symbols[parent].name, symbols[index].name);
        }
    }
}

/// `name/arity` for `name(args)`, `name(args) when guard`, or bare `name`.
fn elixir_function_name<D: Doc>(head: &Node<'_, D>) -> Option<String> {
    let head = if head.kind() == "binary_operator"
        && head
            .field("operator")
            .is_some_and(|operator| operator.text() == "when")
    {
        head.field("left")?
    } else {
        head.clone()
    };
    let (name, arity) = match head.kind().as_ref() {
        "call" => (
            head.field("target")?.text().into_owned(),
            head.children()
                .find(|child| child.kind() == "arguments")
                .map_or(0, |arguments| {
                    arguments
                        .children()
                        .filter(|child| child.is_named())
                        .count()
                }),
        ),
        "identifier" => (head.text().into_owned(), 0),
        _ => return None,
    };
    Some(format!("{name}/{arity}"))
}

fn heex_sigil<'r, D: Doc>(node: &Node<'r, D>) -> Option<Node<'r, D>> {
    if node.kind() != "sigil" {
        return None;
    }
    node.children()
        .find(|child| child.kind() == "sigil_name")
        .filter(|name| name.text() == "H")?;
    node.children()
        .find(|child| child.kind() == "quoted_content")
}

fn heex(source: &str, origin: Origin, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = Heex.ast_grep(source);
    let root = grep.root();
    for node in root.dfs() {
        let kind = match node.kind().as_ref() {
            "component" | "self_closing_component" => "component",
            "slot" | "self_closing_slot" => "slot",
            _ => continue,
        };
        // A self-closing tag can be wrapped in a same-range `component` node.
        if node.children().any(|child| {
            matches!(
                child.kind().as_ref(),
                "self_closing_component" | "self_closing_slot"
            )
        }) {
            continue;
        }
        let Some(name) = node
            .dfs()
            .find(|child| matches!(child.kind().as_ref(), "component_name" | "slot_name"))
        else {
            continue;
        };
        let name = if kind == "slot" {
            format!(":{}", name.text())
        } else {
            name.text().into_owned()
        };
        symbols.push(node_symbol(&node, name, kind, origin));
    }
    let mut errors = has_errors(&root);
    for tag in root.dfs().filter(|node| node.kind() == "tag") {
        let (Some(start), Some(end)) = (
            tag.children().find(|child| child.kind() == "start_tag"),
            tag.children().find(|child| child.kind() == "end_tag"),
        ) else {
            continue;
        };
        let Some(name) = start.children().find(|child| child.kind() == "tag_name") else {
            continue;
        };
        let content = &source[start.range().end..end.range().start];
        let origin = origin.after(&start);
        errors |= match name.text().as_ref() {
            "script" => javascript(SupportLang::JavaScript, content, origin, symbols),
            "style" => styles(SupportLang::Css.ast_grep(content).root(), origin, symbols),
            _ => false,
        };
    }
    errors
}

/// SCSS extends the CSS grammar, so one walk covers both.
fn styles<L: LanguageExt>(
    root: Node<'_, StrDoc<L>>,
    origin: Origin,
    symbols: &mut Vec<CodeSymbol>,
) -> bool {
    for node in root.dfs() {
        let child = |kind: &str| node.children().find(|child| child.kind() == kind);
        let node_kind = node.kind();
        let symbol = match node_kind.as_ref() {
            "rule_set" => child("selectors").map(|name| (name.text().into_owned(), "selector")),
            "keyframes_statement" => {
                child("keyframes_name").map(|name| (name.text().into_owned(), "keyframes"))
            }
            kind @ ("media_statement" | "supports_statement") => child("block").map(|block| {
                let text = node.text();
                let name = text[..block.range().start - node.range().start]
                    .trim()
                    .to_owned();
                (name, kind.trim_end_matches("_statement"))
            }),
            kind @ ("mixin_statement" | "function_statement") => node.field("name").map(|name| {
                (
                    name.text().into_owned(),
                    kind.trim_end_matches("_statement"),
                )
            }),
            "declaration" => node
                .children()
                .next()
                .filter(|name| {
                    name.kind() == "property_name"
                        && (name.text().starts_with("--") || name.text().starts_with('$'))
                })
                .map(|name| (name.text().into_owned(), "variable")),
            "import_statement" | "use_statement" | "forward_statement" => {
                let name = child("string_value").map_or_else(
                    || node.text().trim_end_matches(';').to_owned(),
                    |path| path.text().trim_matches(['"', '\'']).to_owned(),
                );
                Some((name, "import"))
            }
            _ => None,
        };
        if let Some((name, kind)) = symbol {
            symbols.push(node_symbol(&node, name, kind, origin));
        }
    }
    has_errors(&root)
}

fn sql(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = Sql.ast_grep(source);
    let root = grep.root();
    for node in root.dfs() {
        let node_kind = node.kind();
        let Some(kind) = node_kind.strip_prefix("create_") else {
            continue;
        };
        let Some(name) = node
            .children()
            .find(|child| matches!(child.kind().as_ref(), "object_reference" | "identifier"))
        else {
            continue;
        };
        symbols.push(node_symbol(
            &node,
            name.text().into_owned(),
            kind,
            Origin::default(),
        ));
    }
    root.dfs().any(|node| {
        node.kind() == "keyword_create"
            && !node
                .parent()
                .is_some_and(|parent| parent.kind().starts_with("create_"))
    })
}

fn agentica(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = Agentica.ast_grep(source);
    let root = grep.root();
    for node in root.dfs() {
        let symbol = match node.kind().as_ref() {
            "function_definition" => agentica_name(&node, "name", "function"),
            "struct_definition" => agentica_name(&node, "name", "struct"),
            "enum_definition" => agentica_name(&node, "name", "enum"),
            "constant_definition" => agentica_name(&node, "name", "constant"),
            "type_alias_definition" => agentica_name(&node, "name", "type"),
            "enum_variant" => agentica_name(&node, "name", "enumMember"),
            "field_declaration" => agentica_name(&node, "name", "field"),
            "module_block" => agentica_name(&node, "name", "module"),
            // The members of an `extern "lib"` block: C functions, and the
            // function-pointer and pointer types they use, plus the functions
            // and `resource` types of an `extern module` block. A C struct in
            // an `extern "lib"` block is a plain `struct_definition`.
            "extern_function_definition" => agentica_name(&node, "name", "function"),
            "callback_definition" | "resource_definition" | "module_resource_definition" => {
                agentica_name(&node, "name", "type")
            }
            // The block is named by its library, so its members nest under it
            // as functions nest under a C++ `namespace`. An `extern module`
            // block holds native-module functions and resources the same way.
            "extern_block" | "extern_module_block" => node
                .field("library")
                .map(|library| (library.text().trim_matches('"').to_owned(), "namespace")),
            // A `host module Name ... end` block holds host-provided functions
            // and `resource` types, indexed like `extern module`.
            "host_module_block" => agentica_name(&node, "name", "namespace"),
            // `export List.map` re-exports a name of an imported file; it
            // declares no import, so it is not an `import` symbol. The module
            // stays in the name: `find` then ranks the definition of `map`
            // first and `export A.map` differs from `export B.map`.
            "reexport" => node
                .field("module")
                .zip(node.field("name"))
                .map(|(module, name)| (format!("{}.{}", module.text(), name.text()), "reexport")),
            "import" => node
                .field("path")
                .map(|path| (path.text().trim_matches('"').to_owned(), "import")),
            _ => None,
        };
        if let Some((name, kind)) = symbol {
            let mut symbol = node_symbol(&node, name, kind, Origin::default());
            if matches!(
                node.kind().as_ref(),
                "function_definition" | "struct_definition"
            ) {
                symbol.signature = agentica_definition_signature(&node);
            }
            symbols.push(symbol);
        }
    }
    has_errors(&root)
}

/// Attributes precede `def` and `struct` inside the AST node so the symbol
/// range covers them, while the outline signature starts at the keyword.
fn agentica_definition_signature<D: Doc>(node: &Node<'_, D>) -> String {
    let keyword = if node.kind() == "struct_definition" {
        "struct"
    } else {
        "def"
    };
    let text = node.text();
    let start = node
        .children()
        .find(|child| child.kind() == keyword)
        .map_or(0, |child| child.range().start - node.range().start);
    let end = node
        .field("value")
        .filter(|_| node.kind() == "function_definition")
        .map(|value| value.range().start - node.range().start);
    let slice = match end {
        Some(end) => text[start..end].trim_end().trim_end_matches('=').trim_end(),
        None => &text[start..],
    };
    signature(slice)
}

fn agentica_name<D: Doc>(
    node: &Node<'_, D>,
    field: &str,
    kind: &'static str,
) -> Option<(String, &'static str)> {
    node.field(field)
        .map(|name| (name.text().into_owned(), kind))
}

/// Zig containers are values (`const Point = struct { ... }`), so a
/// declaration is a symbol only when its value is a container or an import;
/// other constants and variables are left out.
fn zig(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = Zig.ast_grep(source);
    let root = grep.root();
    for node in root.dfs() {
        let symbol = match node.kind().as_ref() {
            "function_declaration" => node
                .field("name")
                .map(|name| (name.text().into_owned(), "function")),
            "container_field" => node
                .field("name")
                .map(|name| (name.text().into_owned(), "field")),
            "test_declaration" => node
                .children()
                .find(|child| matches!(child.kind().as_ref(), "string" | "identifier"))
                .map(|name| (name.text().trim_matches('"').to_owned(), "test")),
            "variable_declaration" => zig_declaration(&node),
            _ => None,
        };
        if let Some((name, kind)) = symbol {
            symbols.push(node_symbol(&node, name, kind, Origin::default()));
        }
    }
    has_errors(&root)
}

fn zig_declaration<D: Doc>(node: &Node<'_, D>) -> Option<(String, &'static str)> {
    let name = node.children().find(|child| child.kind() == "identifier")?;
    let kind = node
        .children()
        .find_map(|child| match child.kind().as_ref() {
            "struct_declaration" => Some("struct"),
            "enum_declaration" => Some("enum"),
            "union_declaration" => Some("union"),
            "opaque_declaration" => Some("opaque"),
            "error_set_declaration" => Some("error_set"),
            "builtin_function" if child.text().starts_with("@import") => Some("import"),
            _ => None,
        })?;
    Some((name.text().into_owned(), kind))
}

/// Racket has no definition nodes, only lists, so a form is recognised by its
/// head symbol. Only module-level forms count: `module`/`begin` bodies are
/// searched, function bodies are not.
fn racket(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = Racket.ast_grep(source);
    let root = grep.root();
    racket_forms(&root, symbols);
    has_errors(&root)
}

fn racket_items<'r, D: Doc>(form: &Node<'r, D>) -> Vec<Node<'r, D>> {
    form.children()
        .filter(|child| child.is_named() && !child.kind().contains("comment"))
        .collect()
}

fn racket_forms<D: Doc>(parent: &Node<'_, D>, symbols: &mut Vec<CodeSymbol>) {
    for form in parent.children().filter(|child| child.kind() == "list") {
        let items = racket_items(&form);
        let Some(head) = items.first().filter(|head| head.kind() == "symbol") else {
            continue;
        };
        let head = head.text();
        match head.as_ref() {
            "begin" => racket_forms(&form, symbols),
            "require" => {
                for spec in &items[1..] {
                    for (module, name) in racket_module_paths(spec) {
                        symbols.push(node_symbol(&module, name, "import", Origin::default()));
                    }
                }
            }
            "module" | "module*" | "module+" => {
                if let Some(name) = items.get(1) {
                    symbols.push(node_symbol(
                        &form,
                        name.text().into_owned(),
                        "module",
                        Origin::default(),
                    ));
                    racket_forms(&form, symbols);
                }
            }
            "struct" | "define-struct" => {
                if let Some(name) = items.get(1).filter(|name| name.kind() == "symbol") {
                    symbols.push(node_symbol(
                        &form,
                        name.text().into_owned(),
                        "struct",
                        Origin::default(),
                    ));
                }
            }
            "define" | "define-syntax" | "define-syntax-rule" => {
                let macro_form = head != "define";
                if let Some((name, kind)) = items
                    .get(1)
                    .and_then(|target| racket_definition(target, items.get(2), macro_form))
                {
                    symbols.push(node_symbol(&form, name, kind, Origin::default()));
                }
            }
            _ => {}
        }
    }
}

/// `(define name ...)`, `(define (name arg ...) ...)`, or the curried
/// `(define ((name a) b) ...)`; a plain `name` is a function only when bound to
/// a lambda.
fn racket_definition<D: Doc>(
    target: &Node<'_, D>,
    value: Option<&Node<'_, D>>,
    macro_form: bool,
) -> Option<(String, &'static str)> {
    match target.kind().as_ref() {
        "symbol" => {
            let kind = if macro_form {
                "macro"
            } else if value.is_some_and(|value| racket_is_lambda(value)) {
                "function"
            } else {
                "constant"
            };
            Some((target.text().into_owned(), kind))
        }
        "list" => {
            let head = racket_items(target).into_iter().next()?;
            let (name, _) = racket_definition(&head, None, macro_form)?;
            Some((name, if macro_form { "macro" } else { "function" }))
        }
        _ => None,
    }
}

fn racket_is_lambda<D: Doc>(node: &Node<'_, D>) -> bool {
    node.kind() == "list"
        && racket_items(node)
            .first()
            .is_some_and(|head| matches!(head.text().as_ref(), "lambda" | "λ" | "case-lambda"))
}

/// Preserve each module's source node through wrappers and phase shifts.
fn racket_module_paths<'r, D: Doc>(spec: &Node<'r, D>) -> Vec<(Node<'r, D>, String)> {
    match spec.kind().as_ref() {
        "symbol" => vec![(spec.clone(), spec.text().into_owned())],
        "string" => vec![(spec.clone(), spec.text().trim_matches('"').to_owned())],
        "list" => {
            let items = racket_items(spec);
            let Some(head) = items.first() else {
                return Vec::new();
            };
            let index = match head.text().as_ref() {
                "for-syntax" | "for-template" | "for-label" | "for-meta" => {
                    let skip = if head.text() == "for-meta" { 2 } else { 1 };
                    return items
                        .iter()
                        .skip(skip)
                        .flat_map(racket_module_paths)
                        .collect();
                }
                "prefix-in" => 2,
                "file" | "lib" | "planet" | "only-in" | "except-in" | "rename-in" => 1,
                _ => return vec![(spec.clone(), spec.text().into_owned())],
            };
            items
                .get(index)
                .map(racket_module_paths)
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn javascript(
    language: SupportLang,
    source: &str,
    origin: Origin,
    symbols: &mut Vec<CodeSymbol>,
) -> bool {
    let errors = bundled(language, source, origin, symbols);
    if !source.contains("export default") {
        return errors;
    }
    let grep = language.ast_grep(source);
    for export in grep.root().children() {
        let Some(object) = export
            .field("value")
            .filter(|_| export.kind() == "export_statement")
            .filter(|value| value.kind() == "object")
        else {
            continue;
        };
        symbols.push(node_symbol(&export, "default".to_owned(), "object", origin));
        for member in object.children() {
            let name = match member.kind().as_ref() {
                "method_definition" => member.field("name"),
                "pair" => member
                    .field("value")
                    .filter(|value| {
                        matches!(
                            value.kind().as_ref(),
                            "function_expression" | "function" | "arrow_function"
                        )
                    })
                    .and(member.field("key")),
                _ => None,
            };
            if let Some(name) = name {
                symbols.push(node_symbol(
                    &member,
                    name.text().into_owned(),
                    "method",
                    origin,
                ));
            }
        }
    }
    errors
}

/// The bundled C++ rules skip namespaces, which leaves namespaced functions
/// without a parent.
fn cpp_namespaces(source: &str, symbols: &mut Vec<CodeSymbol>) {
    let grep = SupportLang::Cpp.ast_grep(source);
    for node in grep.root().dfs() {
        if node.kind() != "namespace_definition" {
            continue;
        }
        let name = node
            .field("name")
            .map_or_else(|| "(anonymous)".to_owned(), |name| name.text().into_owned());
        symbols.push(node_symbol(&node, name, "namespace", Origin::default()));
    }
}

/// Functions, C globals, and members, named through their declarators. A
/// function is listed wherever it is defined; a C global only outside function
/// bodies; a member only in the body of a named container, as the bundled
/// rules did (C structs and unions, C++ classes and structs), so it nests
/// under that container; a member under `#if` in the body counts too. A member
/// that declares a function is a `method`. Prototypes are not listed. A
/// declaration with several declarators is named by its first.
fn c_declarations(language: SupportLang, source: &str, symbols: &mut Vec<CodeSymbol>) {
    let grep = language.ast_grep(source);
    for node in grep.root().dfs() {
        let kind = node.kind();
        if !matches!(
            kind.as_ref(),
            "function_definition" | "declaration" | "field_declaration"
        ) {
            continue;
        }
        let Some((name, function)) = node.field("declarator").and_then(c_declared) else {
            continue;
        };
        let kind = match kind.as_ref() {
            "function_definition" if function => "function",
            "declaration"
                if language == SupportLang::C
                    && !function
                    && !node
                        .ancestors()
                        .any(|ancestor| ancestor.kind() == "compound_statement") =>
            {
                "variable"
            }
            "field_declaration" if in_named_container(language, &node) => {
                if function {
                    "method"
                } else {
                    "field"
                }
            }
            _ => continue,
        };
        symbols.push(node_symbol(
            &node,
            name.text().into_owned(),
            kind,
            Origin::default(),
        ));
    }
}

/// Unwraps the declarators around a declared name: `*`, `&`, `&&`,
/// parentheses, array suffixes and initializers, and parameter lists.
/// Returns the name and whether it declares a function, which holds when the
/// declarator closest to the name is a parameter list: `int (*f)(void)` is a
/// pointer variable, while `int *f(void)` and `void (*f(int))(int)` are
/// functions returning pointers.
fn c_declared<'r, D: Doc>(mut node: Node<'r, D>) -> Option<(Node<'r, D>, bool)> {
    let mut function = false;
    loop {
        let inner = match node.kind().as_ref() {
            "function_declarator" => {
                function = true;
                node.field("declarator")
            }
            // Parentheses group a declarator without changing what it declares;
            // an MSVC `__stdcall` before it is a named child too.
            "parenthesized_declarator" => last_named(&node),
            "reference_declarator" => {
                function = false;
                last_named(&node)
            }
            // `x [[maybe_unused]]`: the attributes follow the declarator.
            "attributed_declarator" => {
                function = false;
                target(&node)
            }
            "pointer_declarator" | "array_declarator" | "init_declarator" => {
                function = false;
                node.field("declarator")
            }
            _ => return Some((node, function)),
        };
        node = inner?;
    }
}

fn in_named_container<D: Doc>(language: SupportLang, member: &Node<'_, D>) -> bool {
    let Some(body) = member
        .ancestors()
        .find(|ancestor| !ancestor.kind().starts_with("preproc_"))
        .filter(|ancestor| ancestor.kind() == "field_declaration_list")
    else {
        return false;
    };
    body.parent().is_some_and(|container| {
        let containers: &[&str] = if language == SupportLang::C {
            &["struct_specifier", "union_specifier"]
        } else {
            &["class_specifier", "struct_specifier"]
        };
        containers.contains(&container.kind().as_ref()) && container.field("name").is_some()
    })
}

/// The last named child: the declarator inside `&x` or `(__stdcall *x)`,
/// where a prefix is a named child too; `target` takes the first one.
fn last_named<'r, D: Doc>(parent: &Node<'r, D>) -> Option<Node<'r, D>> {
    parent
        .children()
        .filter(|child| child.is_named() && !child.kind().contains("comment"))
        .last()
}

fn bash(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = SupportLang::Bash.ast_grep(source);
    let root = grep.root();
    for node in root.dfs() {
        let (name, kind) = match node.kind().as_ref() {
            "function_definition" => (node.field("name"), "function"),
            // `source file` and `. file` run another script in this shell.
            "command"
                if node
                    .field("name")
                    .is_some_and(|name| matches!(name.text().as_ref(), "source" | ".")) =>
            {
                (node.field("argument"), "import")
            }
            _ => continue,
        };
        if let Some(name) = name {
            symbols.push(node_symbol(
                &node,
                name.text().into_owned(),
                kind,
                Origin::default(),
            ));
        }
    }
    has_errors(&root)
}

/// Outlines the JavaScript inside `<script>` and the CSS inside `<style>`
/// elements; markup itself yields no symbols.
fn html(source: &str, symbols: &mut Vec<CodeSymbol>) -> bool {
    let grep = SupportLang::Html.ast_grep(source);
    let root = grep.root();
    let mut errors = has_errors(&root);
    for element in root.dfs() {
        let kind = element.kind();
        if !matches!(kind.as_ref(), "script_element" | "style_element") {
            continue;
        }
        let Some(content) = element.children().find(|child| child.kind() == "raw_text") else {
            continue;
        };
        let origin = Origin::default().inside(&content);
        let text = content.text();
        errors |= if kind == "script_element" {
            javascript(SupportLang::JavaScript, &text, origin, symbols)
        } else {
            styles(SupportLang::Css.ast_grep(&text).root(), origin, symbols)
        };
    }
    errors
}

/// tree-sitter-eex is not usable from Rust, and its grammar is only `<% %>`
/// directives around text, so a scan finds the same directives.
fn eex(source: &str, symbols: &mut Vec<CodeSymbol>) {
    let lines = source
        .match_indices('\n')
        .map(|(offset, _)| offset + 1)
        .collect::<Vec<_>>();
    let point = |offset: usize| {
        let line = lines.partition_point(|&start| start <= offset);
        let line_start = if line == 0 { 0 } else { lines[line - 1] };
        SourcePoint {
            line: line + 1,
            column: source[line_start..offset].chars().count() + 1,
        }
    };
    let mut cursor = 0;
    while let Some(found) = source[cursor..].find("<%") {
        let start = cursor + found;
        let Some(length) = source[start..].find("%>") else {
            break;
        };
        let end = start + length + 2;
        cursor = end;
        let tag = &source[start..end];
        if tag.starts_with("<%#") || tag.starts_with("<%%") || tag.starts_with("<%!--") {
            continue;
        }
        let code = tag
            .trim_start_matches("<%")
            .trim_start_matches('=')
            .trim_end_matches("%>")
            .trim();
        if code.is_empty() || code == "end" {
            continue;
        }
        symbols.push(CodeSymbol {
            name: signature(code),
            kind: "expression".to_owned(),
            parent: None,
            start: point(start),
            end: point(end),
            signature: signature(tag),
        });
    }
}
