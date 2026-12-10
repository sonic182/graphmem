use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

use rayon::{ThreadPoolBuilder, prelude::*};

use super::{ApplicationError, Result};
use crate::{
    domain::{
        CodeSymbol, Coverage, Freshness, SymbolChange, SymbolChangeKind, diff_symbols, nest_symbols,
    },
    infrastructure::{
        code_index::{CodeIndex, FileRows, FileStamp, IndexedFile},
        config::code_config,
        outline::{CodeLanguage, Outline, outline},
        repository::{
            ChangedFile, changed_files, file_at, git_repository, list_files, merge_base,
            resolve_commit,
        },
    },
};

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const UNREADABLE: &str = "unreadable: ";
const WRITE_BATCH: usize = 256;

pub const DEFAULT_FIND_LIMIT: usize = 20;
pub const MAX_FIND_LIMIT: usize = 100;
/// Page size meaning "everything", for callers that print whole outlines and diffs.
pub const UNLIMITED: usize = usize::MAX;

pub struct CodeService {
    index: CodeIndex,
    max_files: usize,
    index_threads: Option<usize>,
}

fn serialize_lossy<S: serde::Serializer>(
    path: &Path,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_str(&path.to_string_lossy())
}

#[derive(Debug, Default, serde::Serialize)]
pub struct IndexReport {
    #[serde(serialize_with = "serialize_lossy")]
    pub root: PathBuf,
    pub indexed: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
    /// More than `[code] max_files` source files were found; the rest were
    /// ignored.
    pub truncated: bool,
}

#[derive(serde::Serialize)]
pub struct FoundSymbols {
    pub hits: Vec<SymbolHit>,
    pub total: usize,
    pub truncated: bool,
}

#[derive(serde::Serialize)]
pub struct FileOutline {
    pub path: String,
    pub language: String,
    pub coverage: Coverage,
    pub symbols: Vec<CodeSymbol>,
}

/// One page of a file's outline or imports. `depth` is the nesting level of each
/// symbol, since the parent indexes of a page are relative to the whole file.
#[derive(serde::Serialize)]
pub struct OutlinePage<'a> {
    pub path: &'a str,
    pub language: &'a str,
    pub coverage: &'a Coverage,
    pub symbols: Vec<OutlineEntry<'a>>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(serde::Serialize)]
pub struct OutlineEntry<'a> {
    pub depth: usize,
    #[serde(flatten)]
    pub symbol: &'a CodeSymbol,
}

impl FileOutline {
    /// The declared imports, in source order.
    pub fn imports(&self) -> impl Iterator<Item = &CodeSymbol> {
        self.symbols.iter().filter(|symbol| symbol.kind == "import")
    }

    /// How many enclosing symbols the symbol at `index` has.
    pub fn depth(&self, index: usize) -> usize {
        std::iter::successors(self.symbols[index].parent, |&parent| {
            self.symbols[parent].parent
        })
        .count()
    }

    /// The symbols nested at most `max` levels deep, with their outline
    /// index; every symbol when `max` is `None`.
    pub fn within_depth(&self, max: Option<usize>) -> impl Iterator<Item = (usize, &CodeSymbol)> {
        self.symbols
            .iter()
            .enumerate()
            .filter(move |(index, _)| max.is_none_or(|max| self.depth(*index) <= max))
    }

    pub fn page(&self, depth: Option<usize>, offset: usize, limit: usize) -> OutlinePage<'_> {
        let total = self.within_depth(depth).count();
        let symbols = self
            .within_depth(depth)
            .skip(offset)
            .take(limit)
            .map(|(index, symbol)| OutlineEntry {
                depth: self.depth(index),
                symbol,
            })
            .collect();
        self.page_of(symbols, offset, limit, total)
    }

    pub fn imports_page(&self, offset: usize, limit: usize) -> OutlinePage<'_> {
        let total = self.imports().count();
        let symbols = self
            .imports()
            .skip(offset)
            .take(limit)
            .map(|symbol| OutlineEntry { depth: 0, symbol })
            .collect();
        self.page_of(symbols, offset, limit, total)
    }

    fn page_of<'a>(
        &'a self,
        symbols: Vec<OutlineEntry<'a>>,
        offset: usize,
        limit: usize,
        total: usize,
    ) -> OutlinePage<'a> {
        let next_offset = offset.saturating_add(limit);
        OutlinePage {
            path: &self.path,
            language: &self.language,
            coverage: &self.coverage,
            symbols,
            total,
            next_offset: (next_offset < total).then_some(next_offset),
        }
    }

    pub fn to_text(&self, depth: Option<usize>, offset: usize, limit: usize) -> String {
        let total = self.within_depth(depth).count();
        let lines = self
            .within_depth(depth)
            .skip(offset)
            .take(limit)
            .map(|(index, symbol)| {
                let mut line = format!(
                    "{}-{}\t{}{} {}",
                    symbol.start.line,
                    symbol.end.line,
                    "  ".repeat(self.depth(index)),
                    symbol.kind,
                    symbol.name
                );
                if let Some(signature) = shown_signature(symbol) {
                    line.push('\t');
                    line.push_str(signature);
                }
                line
            });
        self.page_text(lines, offset, limit, total)
    }

    pub fn imports_text(&self, offset: usize, limit: usize) -> String {
        let total = self.imports().count();
        let lines =
            self.imports().skip(offset).take(limit).map(|symbol| {
                format!("{}-{}\t{}", symbol.start.line, symbol.end.line, symbol.name)
            });
        self.page_text(lines, offset, limit, total)
    }

    fn page_text(
        &self,
        lines: impl Iterator<Item = String>,
        offset: usize,
        limit: usize,
        total: usize,
    ) -> String {
        let mut text = format!(
            "{}\t{}\t{}\n",
            display_path(&self.path),
            self.language,
            self.coverage.as_text()
        );
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        let next_offset = offset.saturating_add(limit);
        if next_offset < total {
            text.push_str(&format!("next_offset {next_offset} of {total}\n"));
        }
        text
    }
}

impl FoundSymbols {
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for hit in &self.hits {
            let symbol = &hit.symbol;
            text.push_str(&format!(
                "{}:{}-{}\t{} {}",
                display_path(&hit.path),
                symbol.start.line,
                symbol.end.line,
                symbol.kind,
                symbol.name
            ));
            if let Some(parent) = &hit.parent {
                text.push_str("\tin ");
                text.push_str(parent);
            }
            if hit.freshness != Freshness::Fresh {
                text.push('\t');
                text.push_str(hit.freshness.as_str());
            }
            if let Some(signature) = shown_signature(symbol) {
                text.push('\t');
                text.push_str(signature);
            }
            text.push('\n');
        }
        if self.total > self.hits.len() {
            text.push_str(&format!(
                "{} of {} matches; raise limit for more\n",
                self.hits.len(),
                self.total
            ));
        }
        if self.truncated {
            text.push_str(
                "truncated: more source files than [code] max_files; a definition may be missing\n",
            );
        }
        text
    }
}

fn shown_signature(symbol: &CodeSymbol) -> Option<&str> {
    let words = |text: &str| {
        text.chars()
            .filter(|character| character.is_alphanumeric())
            .collect::<String>()
    };
    (symbol.kind != "import"
        && symbol.signature.contains(['(', ':', '<', '=', ','])
        && words(&symbol.signature) != words(&symbol.name))
    .then_some(symbol.signature.as_str())
}

fn display_path(path: &str) -> String {
    if path.contains(char::is_control) {
        format!("{path:?}")
    } else {
        path.to_owned()
    }
}

#[derive(serde::Serialize)]
pub struct CodeDiff {
    pub base: String,
    pub head: String,
    pub files: Vec<FileDiff>,
    pub skipped: Vec<(String, String)>,
    pub total: usize,
}

impl CodeDiff {
    pub fn to_text(&self) -> String {
        let short = |commit: &str| commit[..commit.len().min(12)].to_owned();
        let mut lines = vec![format!(
            "merge base {} head {}",
            short(&self.base),
            short(&self.head)
        )];
        for file in &self.files {
            let mut header = format!("{}\t{}", display_path(&file.path), file.status.as_str());
            if let Some(old_path) = &file.old_path {
                header.push_str(" from ");
                header.push_str(&display_path(old_path));
            }
            if !matches!(file.coverage, Coverage::Complete) {
                header.push('\t');
                header.push_str(&file.coverage.as_text());
            }
            lines.push(header);
            for change in &file.symbols {
                let symbol = &change.symbol;
                let marker = match change.change {
                    SymbolChangeKind::Added => '+',
                    SymbolChangeKind::Removed => '-',
                    SymbolChangeKind::Modified => '~',
                };
                let mut line = format!(
                    "  {marker} {}-{}\t{} {}",
                    symbol.start.line, symbol.end.line, symbol.kind, symbol.name
                );
                if change.change != SymbolChangeKind::Removed
                    && let Some(signature) = shown_signature(symbol)
                {
                    line.push('\t');
                    line.push_str(signature);
                }
                lines.push(line);
            }
        }
        let mut reasons: Vec<(&str, Vec<String>)> = Vec::new();
        for (skipped, reason) in &self.skipped {
            match reasons.iter_mut().find(|(known, _)| known == reason) {
                Some((_, paths)) => paths.push(display_path(skipped)),
                None => reasons.push((reason, vec![display_path(skipped)])),
            }
        }
        for (reason, paths) in reasons {
            lines.push(format!("skipped ({reason}): {}", paths.join(", ")));
        }
        let shown = self.files.len() + self.skipped.len();
        if shown < self.total {
            lines.push(format!(
                "{shown} of {} changed files; raise limit or narrow base and head for more",
                self.total
            ));
        }
        lines.push(String::new());
        lines.join("\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Renamed,
}

impl FileStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Deleted => "deleted",
            Self::Modified => "modified",
            Self::Renamed => "renamed",
        }
    }
}

#[derive(serde::Serialize)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub coverage: Coverage,
    pub symbols: Vec<SymbolChange>,
}

#[derive(serde::Serialize)]
pub struct SymbolHit {
    pub path: String,
    pub language: String,
    pub freshness: Freshness,
    pub parent: Option<String>,
    pub symbol: CodeSymbol,
}

enum Stat {
    Unchanged,
    Changed(FileStamp),
    Skipped,
}

struct Scan<'a> {
    known: HashMap<String, IndexedFile>,
    kept: HashSet<&'a str>,
    pending: Vec<(&'a str, FileStamp)>,
}

impl Scan<'_> {
    fn is_current(&self) -> bool {
        self.pending.is_empty()
            && self
                .known
                .keys()
                .all(|path| self.kept.contains(path.as_str()))
    }
}

enum Parsed {
    Rows(FileRows),
    Failed(String),
}

impl CodeService {
    /// Opens the index, or returns `None` when `[code] enabled = false` or
    /// `GRAPHMEM_CODE=off`.
    pub fn open_default() -> Result<Option<Self>> {
        let path = CodeIndex::default_path()?;
        let data_dir = path.parent().unwrap_or(Path::new("."));
        let config = code_config(data_dir)?;
        if !config.enabled {
            return Ok(None);
        }
        Ok(Some(Self {
            index: CodeIndex::open(&path)?,
            max_files: config.max_files,
            index_threads: config.index_threads,
        }))
    }

    /// Indexes the Git checkout containing `directory`. Each linked worktree
    /// is its own checkout, since worktrees can hold different code.
    pub fn index(
        &mut self,
        directory: &Path,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<IndexReport> {
        let root = checkout_root(directory)?;
        let checkout = self.index.ensure_checkout(&root_key(&root)?)?;
        let mut paths = list_files(&root)
            .ok_or_else(|| code_error(format!("git ls-files failed in {}", root.display())))?;
        paths.retain(|path| CodeLanguage::for_path(path).is_some() && !is_minified(path));
        let mut report = IndexReport {
            root: root.clone(),
            truncated: paths.len() > self.max_files,
            ..IndexReport::default()
        };
        paths.truncate(self.max_files);

        let mut scan = self.scan(&root, checkout, &paths, &mut report)?;
        let _lock = if scan.is_current() {
            None
        } else {
            let lock = self.index.lock()?;
            report = IndexReport {
                root: root.clone(),
                truncated: report.truncated,
                ..IndexReport::default()
            };
            scan = self.scan(&root, checkout, &paths, &mut report)?;
            Some(lock)
        };
        let Scan {
            known,
            mut kept,
            pending,
        } = scan;
        if !pending.is_empty() {
            let pool = ThreadPoolBuilder::new()
                .num_threads(self.thread_count())
                .build()
                .map_err(|error| code_error(format!("indexing threads: {error}")))?;
            for (batch, chunk) in pending.chunks(WRITE_BATCH).enumerate() {
                progress(batch * WRITE_BATCH, pending.len());
                let parsed = pool.install(|| {
                    chunk
                        .par_iter()
                        .map(|(path, stamp)| parse_file(&root, path, *stamp))
                        .collect::<Vec<_>>()
                });
                let mut rows = Vec::with_capacity(chunk.len());
                for ((path, stamp), parsed) in chunk.iter().zip(parsed) {
                    match parsed {
                        Parsed::Rows(file) => {
                            if matches!(file.coverage, Coverage::Skipped(_)) {
                                report.skipped += 1;
                            } else {
                                report.indexed += 1;
                            }
                            rows.push(file);
                            kept.insert(path);
                        }
                        Parsed::Failed(error) => {
                            report.failed.push(format!("{path}: {error}"));
                            rows.push(failed_rows(path, *stamp, &error));
                            kept.insert(path);
                        }
                    }
                }
                self.index.replace_files(checkout, &rows)?;
            }
        }
        progress(pending.len(), pending.len());
        let removed = known
            .keys()
            .map(String::as_str)
            .filter(|path| !kept.contains(path))
            .collect::<Vec<_>>();
        if !removed.is_empty() {
            self.index.remove_files(checkout, &removed)?;
        }
        report.removed = removed.len();
        Ok(report)
    }

    /// Compares the checkout's files with the index without writing, counting
    /// what is already current in `report`.
    fn scan<'a>(
        &self,
        root: &Path,
        checkout: i64,
        paths: &'a [PathBuf],
        report: &mut IndexReport,
    ) -> Result<Scan<'a>> {
        let known = self
            .index
            .files(checkout)?
            .into_iter()
            .map(|file| (file.path.clone(), file))
            .collect::<HashMap<_, _>>();
        let mut kept = HashSet::new();
        let mut pending = Vec::new();
        for path in paths {
            let Some(path) = path.to_str() else {
                report.skipped += 1;
                continue;
            };
            match stat(root, path, known.get(path)) {
                Stat::Unchanged => {
                    if known
                        .get(path)
                        .is_some_and(|file| matches!(file.coverage, Coverage::Skipped(_)))
                    {
                        report.skipped += 1;
                    } else {
                        report.unchanged += 1;
                    }
                    kept.insert(path);
                }
                Stat::Changed(stamp) => pending.push((path, stamp)),
                Stat::Skipped => report.skipped += 1,
            }
        }
        Ok(Scan {
            known,
            kept,
            pending,
        })
    }

    /// Outlines one file of the checkout containing `directory`, re-indexing
    /// it first when it changed, so the result always matches the file.
    pub fn outline(&mut self, directory: &Path, path: &str) -> Result<FileOutline> {
        let root = checkout_root(directory)?;
        let path = checkout_path(&root, path)?;
        if CodeLanguage::for_path(Path::new(&path)).is_none() {
            return Err(code_error(format!("{path}: unsupported file type")));
        }
        let checkout = self.index.ensure_checkout(&root_key(&root)?)?;
        let mut known = self.index.file(checkout, &path)?;
        let mut state = stat(&root, &path, known.as_ref());
        let writes = match state {
            Stat::Unchanged => false,
            Stat::Changed(_) => true,
            Stat::Skipped => known.is_some(),
        };
        let _lock = if !writes {
            None
        } else {
            let lock = self.index.lock()?;
            known = self.index.file(checkout, &path)?;
            state = stat(&root, &path, known.as_ref());
            Some(lock)
        };
        match state {
            Stat::Unchanged => {}
            Stat::Changed(stamp) => match parse_file(&root, &path, stamp) {
                Parsed::Rows(file) => self.index.replace_files(checkout, &[file])?,
                Parsed::Failed(error) => {
                    self.index
                        .replace_files(checkout, &[failed_rows(&path, stamp, &error)])?;
                    return Err(code_error(format!("{path}: {error}")));
                }
            },
            Stat::Skipped => {
                if known.is_some() {
                    self.index.remove_files(checkout, &[&path])?;
                }
                return Err(code_error(format!(
                    "{path}: not indexed (larger than {MAX_FILE_BYTES} bytes, not a regular \
                     file, or outside the checkout)"
                )));
            }
        }
        let file = self
            .index
            .file(checkout, &path)?
            .ok_or(ApplicationError::NotFound("indexed file"))?;
        if let Coverage::Skipped(reason) = &file.coverage {
            return Err(code_error(format!("{path}: not indexed ({reason})")));
        }
        Ok(FileOutline {
            symbols: self.index.symbols(file.id)?,
            path: file.path,
            language: file.language,
            coverage: file.coverage,
        })
    }

    /// Symbols whose name matches `query`, exact names first, after refreshing
    /// the checkout's index so no file is missed. Several matches are returned
    /// as they are; none is picked as "the" definition.
    pub fn find_symbol(
        &mut self,
        directory: &Path,
        query: &str,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<FoundSymbols> {
        let query = query.trim();
        if query.is_empty() {
            return Err(code_error("query must not be empty"));
        }
        let report = self.index(directory, |_, _| {})?;
        let root = report.root;
        let checkout = self.index.ensure_checkout(&root_key(&root)?)?;
        let (matches, total) =
            self.index
                .find(checkout, query, kind, limit.clamp(1, MAX_FIND_LIMIT))?;
        let hits = matches
            .into_iter()
            .map(|found| SymbolHit {
                freshness: match fs::symlink_metadata(root.join(&found.path)) {
                    Ok(metadata) if FileStamp::of(&metadata) == found.stamp => Freshness::Fresh,
                    Ok(_) => Freshness::Stale,
                    Err(_) => Freshness::Missing,
                },
                path: found.path,
                language: found.language,
                parent: found.parent,
                symbol: found.symbol,
            })
            .collect();
        Ok(FoundSymbols {
            hits,
            total,
            truncated: report.truncated,
        })
    }

    fn thread_count(&self) -> usize {
        self.index_threads.unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        })
    }
}

fn stat(root: &Path, path: &str, known: Option<&IndexedFile>) -> Stat {
    let Ok(metadata) = fs::symlink_metadata(root.join(path)) else {
        return Stat::Skipped;
    };
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Stat::Skipped;
    }
    let stamp = FileStamp::of(&metadata);
    if let Some(file) = known.filter(|file| file.stamp == stamp) {
        let retry = matches!(&file.coverage, Coverage::Skipped(reason) if reason.starts_with(UNREADABLE))
            && fs::File::open(root.join(path)).is_ok();
        if !retry {
            return Stat::Unchanged;
        }
    }
    match root.join(path).canonicalize() {
        Ok(real) if real.starts_with(root) => Stat::Changed(stamp),
        _ => Stat::Skipped,
    }
}

/// A placeholder row so a file that cannot be read is not retried until it
/// changes, which keeps the index current and lock-free for readers.
fn failed_rows(path: &str, stamp: FileStamp, error: &str) -> FileRows {
    FileRows {
        path: path.to_owned(),
        language: CodeLanguage::for_path(Path::new(path))
            .map_or("unknown", CodeLanguage::name)
            .to_owned(),
        stamp,
        coverage: Coverage::Skipped(format!("{UNREADABLE}{error}")),
        symbols: Vec::new(),
    }
}

fn parse_file(root: &Path, path: &str, stamp: FileStamp) -> Parsed {
    let absolute = root.join(path);
    let Some(language) = CodeLanguage::for_path(&absolute) else {
        return Parsed::Failed("unsupported file type".to_owned());
    };
    let bytes = match fs::read(&absolute) {
        Ok(bytes) => bytes,
        Err(error) => return Parsed::Failed(error.to_string()),
    };
    let rows = |coverage, symbols| {
        Parsed::Rows(FileRows {
            path: path.to_owned(),
            language: language.name().to_owned(),
            stamp,
            coverage,
            symbols,
        })
    };
    match outline_bytes(language, &bytes) {
        Ok((_, outline)) => rows(outline.coverage, outline.symbols),
        Err(reason) => rows(Coverage::Skipped(reason.to_owned()), Vec::new()),
    }
}

fn outline_bytes(
    language: CodeLanguage,
    bytes: &[u8],
) -> std::result::Result<(&str, Outline), &'static str> {
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err("binary");
    }
    let source = std::str::from_utf8(bytes).map_err(|_| "not valid UTF-8")?;
    Ok((source, outline(language, source)))
}

pub fn diff(directory: &Path, base: &str, head: &str, limit: usize) -> Result<CodeDiff> {
    let root = checkout_root(directory)?;
    let resolve = |revision: &str| {
        resolve_commit(&root, revision)
            .ok_or_else(|| code_error(format!("{revision}: unknown revision")))
    };
    let head_commit = resolve(head)?;
    let base = merge_base(&root, &resolve(base)?, &head_commit)
        .ok_or_else(|| code_error(format!("{base} and {head} have no common ancestor")))?;
    let head = head_commit;
    let changed = changed_files(&root, &base, &head)
        .ok_or_else(|| code_error(format!("git diff failed in {}", root.display())))?;
    let mut report = CodeDiff {
        base,
        head,
        files: Vec::new(),
        skipped: Vec::new(),
        total: changed.len(),
    };
    for file in changed.into_iter().take(limit) {
        match diff_file(&root, &report.base, &report.head, &file) {
            Ok(diff) => report.files.push(diff),
            Err(reason) => report.skipped.push((file.path, reason)),
        }
    }
    Ok(report)
}

fn diff_file(
    root: &Path,
    base: &str,
    head: &str,
    file: &ChangedFile,
) -> std::result::Result<FileDiff, String> {
    if !file.utf8 {
        return Err("path not valid UTF-8".to_owned());
    }
    let status = match file.status {
        'A' | 'C' => FileStatus::Added,
        'D' => FileStatus::Deleted,
        'M' => FileStatus::Modified,
        'R' => FileStatus::Renamed,
        'T' => return Err("file type changed".to_owned()),
        other => return Err(format!("git status {other}")),
    };
    let language = CodeLanguage::for_path(Path::new(&file.path))
        .filter(|_| !is_minified(Path::new(&file.path)))
        .ok_or("unsupported file type")?;
    let old_path = file.old_path.as_deref().unwrap_or(&file.path);
    let base_language = CodeLanguage::for_path(Path::new(old_path)).unwrap_or(language);
    let read = |commit: &str, path: &str| {
        let bytes = file_at(root, commit, path).ok_or("git cat-file failed")?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("larger than {MAX_FILE_BYTES} bytes"));
        }
        Ok(bytes)
    };
    let base_bytes = match status {
        FileStatus::Added => Vec::new(),
        _ => read(base, old_path)?,
    };
    let head_bytes = match status {
        FileStatus::Deleted => Vec::new(),
        _ => read(head, &file.path)?,
    };
    let (base_source, base_outline) = outline_bytes(base_language, &base_bytes)?;
    let (head_source, head_outline) = outline_bytes(language, &head_bytes)?;
    let coverage = [&base_outline.coverage, &head_outline.coverage]
        .into_iter()
        .find(|coverage| !matches!(coverage, Coverage::Complete))
        .cloned()
        .unwrap_or(Coverage::Complete);
    Ok(FileDiff {
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        status,
        coverage,
        symbols: diff_symbols(
            base_source,
            &definitions(base_outline.symbols),
            head_source,
            &definitions(head_outline.symbols),
        ),
    })
}

fn definitions(symbols: Vec<CodeSymbol>) -> Vec<CodeSymbol> {
    let usage =
        |symbol: &CodeSymbol| matches!(symbol.kind.as_str(), "component" | "slot" | "expression");
    let inside_definition = symbols
        .iter()
        .map(|symbol| {
            std::iter::successors(symbol.parent, |&parent| symbols[parent].parent)
                .any(|parent| !usage(&symbols[parent]))
        })
        .collect::<Vec<_>>();
    let mut kept = symbols
        .into_iter()
        .zip(inside_definition)
        .filter(|(symbol, inside)| !(usage(symbol) && *inside))
        .map(|(symbol, _)| symbol)
        .collect::<Vec<_>>();
    nest_symbols(&mut kept);
    kept
}

fn checkout_root(directory: &Path) -> Result<PathBuf> {
    git_repository(directory)
        .and_then(|repository| repository.checkout_root)
        .ok_or_else(|| {
            code_error(format!(
                "{} is not inside a Git checkout",
                directory.display()
            ))
        })
}

fn root_key(root: &Path) -> Result<String> {
    root.to_str()
        .map(str::to_owned)
        .ok_or_else(|| code_error(format!("{} is not valid UTF-8", root.display())))
}

/// Resolves a checkout-relative (or absolute) path to its checkout-relative
/// form, refusing `..`, symlinks, and anything that resolves outside `root`.
fn checkout_path(root: &Path, path: &str) -> Result<String> {
    let requested = Path::new(path);
    if requested
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(code_error(format!("{path}: `..` is not allowed")));
    }
    let joined = root.join(requested);
    let metadata = fs::symlink_metadata(&joined)
        .map_err(|_| code_error(format!("{path}: no such file in {}", root.display())))?;
    if metadata.file_type().is_symlink() {
        return Err(code_error(format!("{path}: symlinks are not followed")));
    }
    let resolved = joined
        .canonicalize()
        .map_err(|error| code_error(error.to_string()))?;
    let relative = resolved
        .strip_prefix(root)
        .map_err(|_| code_error(format!("{path}: outside the checkout {}", root.display())))?;
    relative
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
        .ok_or_else(|| code_error(format!("{} is not valid UTF-8", relative.display())))
}

fn is_minified(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".min.js") || name.ends_with(".min.css"))
}

fn code_error(message: impl Into<String>) -> ApplicationError {
    ApplicationError::Code(message.into())
}
