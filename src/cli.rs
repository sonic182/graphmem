use std::{
    error::Error,
    io::{BufRead, BufReader, Read, Write},
    time::{Duration, Instant},
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use graphmem::{
    EntityReference, GraphDirection, SearchResult, StorageError,
    application::{
        ApplicationError, DEFAULT_GRAPH_DEPTH, DEFAULT_GRAPH_LIMIT, DEFAULT_LIST_LIMIT,
        DEFAULT_MEMORY_TYPE, DEFAULT_RECALL_LIMIT, GraphDetails, GraphRequest, HealthOptions,
        HealthReport, ListRequest, ListedMemory, MemoryDetails, MemoryPatch, MemoryService,
        RecallRequest, RelateRequest, RelationDetails, RememberRequest, ScopeListing,
        SemanticError,
    },
    domain::AccessSource,
    infrastructure::{
        config::{ConfigError, ConfigOverrides, RetrievalOverrides},
        server::ServerError,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

mod server;

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum Format {
    #[default]
    Text,
    Json,
}

#[derive(Parser)]
#[command(name = "gmem")]
struct Cli {
    /// Output format on stdout. Warnings and logs always go to stderr.
    #[arg(long, global = true, value_enum, default_value_t)]
    format: Format,
    /// Texts per embedding model call. Used when
    /// GRAPHMEM_EMBEDDING_BATCH_SIZE is unset; overrides `[embedding] batch_size`
    /// (default: 1 on CPU, 16 on CUDA).
    #[arg(
        long,
        global = true,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    embedding_batch_size: Option<usize>,
    /// Memories kept as PageRank seeds. Used when GRAPHMEM_RETRIEVAL_SEED_TOP_K
    /// is unset; overrides `[retrieval] seed_top_k`.
    #[arg(
        long,
        global = true,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    retrieval_seed_top_k: Option<usize>,
    /// Softmax temperature over the top-k seeds. Used when
    /// GRAPHMEM_RETRIEVAL_SEED_TEMPERATURE is unset; overrides
    /// `[retrieval] seed_temperature`.
    #[arg(long, global = true)]
    retrieval_seed_temperature: Option<f64>,
    /// Share of seed mass kept on memories vs. the graph. Used when
    /// GRAPHMEM_RETRIEVAL_MEMORY_SEED_WEIGHT is unset; overrides
    /// `[retrieval] memory_seed_weight`.
    #[arg(long, global = true)]
    retrieval_memory_seed_weight: Option<f64>,
    /// Boost for entities named in the query. Used when
    /// GRAPHMEM_RETRIEVAL_ENTITY_ANCHOR_WEIGHT is unset; overrides
    /// `[retrieval] entity_anchor_weight`.
    #[arg(long, global = true)]
    retrieval_entity_anchor_weight: Option<f64>,
    /// Personalized PageRank damping. Used when GRAPHMEM_RETRIEVAL_DAMPING is
    /// unset; overrides `[retrieval] damping`.
    #[arg(long, global = true)]
    retrieval_damping: Option<f64>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Remember(RememberArgs),
    /// Revise a memory in place; fields left out keep their stored value.
    Update(UpdateArgs),
    /// Store a directed relation between two entities in the graph.
    Relate(RelateArgs),
    List(ListArgs),
    Show(ShowArgs),
    Search(SearchArgs),
    /// Count tokens with the active embedding model's tokenizer (local model files only).
    Tokens(TokensArgs),
    Graph(GraphArgs),
    Forget(ForgetArgs),
    Flush(FlushArgs),
    /// Store totals: memories, scopes, entities, and edges.
    Stats,
    /// List the stored scopes, the current one, and which are writable.
    Scopes,
    Reembed,
    Doctor,
    /// Report how much of the memory store is used and how much has gone stale.
    Health(HealthArgs),
    Migrate,
    Version,
    Tui,
    /// Optional resident process that computes embeddings; text output only.
    Server {
        #[command(subcommand)]
        command: server::ServerCommand,
    },
    /// Outline and find symbols in a Git checkout.
    #[cfg(feature = "code")]
    Code(CodeArgs),
}

#[cfg(feature = "code")]
#[derive(Args)]
struct CodeArgs {
    /// Checkout, or any directory inside it, to read (default: the current directory).
    #[arg(long, global = true)]
    root: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: CodeCommand,
}

#[cfg(feature = "code")]
#[derive(Subcommand)]
enum CodeCommand {
    /// Index the Git checkout containing PATH (default: --root, then the current directory).
    Index { path: Option<std::path::PathBuf> },
    /// List the symbols in FILE, re-indexing it first if it changed.
    Outline {
        file: String,
        #[arg(long)]
        depth: Option<usize>,
        /// Symbols to skip, for paging.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Symbols to list (default: all).
        #[arg(long, value_parser = positive())]
        limit: Option<usize>,
    },
    /// List the imports declared in FILE, re-indexing it first if it changed.
    Imports {
        file: String,
        /// Imports to skip, for paging.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Imports to list (default: all).
        #[arg(long, value_parser = positive())]
        limit: Option<usize>,
    },
    /// List the symbols changed between the merge base of BASE and HEAD, and HEAD.
    Diff {
        base: String,
        #[arg(default_value = "HEAD")]
        head: String,
        /// Changed files to report (default: all).
        #[arg(long, value_parser = positive())]
        limit: Option<usize>,
    },
    /// Find indexed symbols by name, exact matches first.
    Find {
        query: String,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = graphmem::application::code::DEFAULT_FIND_LIMIT, value_parser = positive())]
        limit: usize,
    },
}

#[cfg(feature = "code")]
fn positive() -> clap::builder::RangedU64ValueParser<usize> {
    clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
}

fn parse_entity(value: &str) -> Result<EntityReference, String> {
    value
        .split_once(':')
        .map(|(kind, name)| (kind.trim(), name.trim()))
        .filter(|(kind, name)| !kind.is_empty() && !name.is_empty())
        .map(|(kind, name)| EntityReference {
            kind: kind.to_owned(),
            name: name.to_owned(),
        })
        .ok_or_else(|| "expected kind:name".to_owned())
}

#[derive(Args)]
struct RememberArgs {
    /// Memory text; omit with --json - or --jsonl.
    #[arg(required_unless_present_any = ["json", "jsonl"])]
    content: Option<String>,
    #[arg(long = "type", default_value = DEFAULT_MEMORY_TYPE)]
    memory_type: String,
    #[arg(long, default_value_t = 0.0)]
    importance: f64,
    #[arg(long = "scope")]
    scopes: Vec<String>,
    /// Entity attached to the memory as kind:name; repeatable.
    #[arg(long = "entity", value_parser = parse_entity)]
    entities: Vec<EntityReference>,
    /// Read the whole memory (content, memory_type, importance, scopes, entities,
    /// relations) as JSON from stdin; the only accepted value is `-`.
    #[arg(
        long,
        value_name = "-",
        conflicts_with_all = ["content", "memory_type", "importance", "scopes", "entities"]
    )]
    json: Option<String>,
    /// Store many memories from FILE, or from stdin with `-`: one JSON object
    /// per line in the shape --json - takes, blank lines skipped. Memories are
    /// embedded in batches and stored in transactions of 256; one that fails is
    /// reported with its line number and the rest are kept. Exit 1 if any failed.
    #[arg(
        long,
        value_name = "FILE|-",
        conflicts_with_all = ["content", "memory_type", "importance", "scopes", "entities", "json"]
    )]
    jsonl: Option<String>,
}

#[derive(Args)]
struct UpdateArgs {
    id: i64,
    #[arg(long)]
    content: Option<String>,
    #[arg(long = "type")]
    memory_type: Option<String>,
    #[arg(long)]
    importance: Option<f64>,
    /// Scopes to find the memory in; a memory shared with a foreign scope is read-only.
    #[arg(long = "scope")]
    scopes: Vec<String>,
    /// Read the fields from JSON on stdin in the shape `show --format json`
    /// prints (`{"memory": {"content", "memory_type", "importance"}}`); the
    /// only accepted value is `-`. Flags override it.
    #[arg(long, value_name = "-")]
    json: Option<String>,
}

#[derive(Args)]
struct RelateArgs {
    /// Source entity as kind:name.
    #[arg(value_parser = parse_entity)]
    source: EntityReference,
    relation: String,
    /// Target entity as kind:name.
    #[arg(value_parser = parse_entity)]
    target: EntityReference,
    #[arg(long)]
    metadata: Option<String>,
}

#[derive(Args)]
struct ListArgs {
    #[arg(long = "scope")]
    scopes: Vec<String>,
    /// Only memories of this type, ignoring case.
    #[arg(long = "type")]
    memory_type: Option<String>,
    #[arg(long, default_value_t = DEFAULT_LIST_LIMIT)]
    limit: usize,
    /// Memories to skip, for paging.
    #[arg(long, default_value_t = 0)]
    offset: usize,
}

#[derive(Args)]
struct TokensArgs {
    /// Text to count; read from stdin when omitted.
    #[arg(conflicts_with_all = ["id", "over_limit"])]
    text: Option<String>,
    /// Count a stored memory's content.
    #[arg(long, conflicts_with = "over_limit")]
    id: Option<i64>,
    /// List the memories whose content exceeds the model's token limit.
    #[arg(long)]
    over_limit: bool,
    /// Scopes for --id and --over-limit; global is always included.
    #[arg(long = "scope")]
    scopes: Vec<String>,
}

#[derive(Args)]
struct ShowArgs {
    id: i64,
    #[arg(long = "scope")]
    scopes: Vec<String>,
}

#[derive(Args)]
struct SearchArgs {
    query: String,
    #[arg(long = "scope")]
    scopes: Vec<String>,
    /// Only memories of this type, ignoring case.
    #[arg(long = "type")]
    memory_type: Option<String>,
    /// Rank with SQLite FTS5 instead of embeddings.
    #[arg(long)]
    lexical: bool,
    #[arg(long, default_value_t = DEFAULT_RECALL_LIMIT)]
    limit: usize,
}

#[derive(Args)]
struct GraphArgs {
    kind: String,
    name: String,
    #[arg(long, default_value_t = GraphDirection::Both.to_string())]
    direction: String,
    #[arg(long, default_value_t = DEFAULT_GRAPH_DEPTH)]
    max_depth: usize,
    #[arg(long, default_value_t = DEFAULT_GRAPH_LIMIT)]
    limit: usize,
}

#[derive(Args)]
struct ForgetArgs {
    id: i64,
    /// Scopes to find the memory in; every scope it has must be writable.
    #[arg(long = "scope")]
    scopes: Vec<String>,
}

#[derive(Args)]
struct FlushArgs {
    #[arg(long)]
    yes: bool,
}

#[derive(Args)]
struct HealthArgs {
    /// Days without access before a memory counts as idle.
    #[arg(long, default_value_t = 30)]
    idle_days: u32,
}

const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;

macro_rules! say {
    ($($arg:tt)*) => { writeln!(std::io::stdout().lock(), $($arg)*) };
}

#[cfg(feature = "code")]
macro_rules! emit {
    ($($arg:tt)*) => { write!(std::io::stdout().lock(), $($arg)*) };
}

type CliResult = Result<(), Box<dyn Error>>;

/// 0 is success, 2 a request that cannot be served as given, 3 a missing memory
/// or entity, and 1 anything else. clap rejects bad arguments with 2 itself.
pub fn exit_code(error: &(dyn Error + 'static)) -> i32 {
    match error.downcast_ref::<ApplicationError>() {
        Some(ApplicationError::NotFound(_)) => 3,
        Some(
            ApplicationError::InvalidRequest(_)
            | ApplicationError::InvalidScope
            | ApplicationError::ReadOnlyScope { .. }
            | ApplicationError::Config(ConfigError::Invalid(_)),
        ) => 2,
        Some(
            ApplicationError::Storage(StorageError::Invalid { field, message })
            | ApplicationError::Semantic(SemanticError::Storage(StorageError::Invalid {
                field,
                message,
            })),
        ) if is_rejected_input(field, message) => 2,
        _ => match error.downcast_ref::<ServerError>() {
            Some(ServerError::NotRunning) => 3,
            _ => 1,
        },
    }
}

/// Storage validation of caller input, as opposed to a broken invariant such
/// as "memory was not created".
fn is_rejected_input(field: &str, message: &str) -> bool {
    field != "embedding" && matches!(message, "must not be empty" | "must be finite")
}

/// A closed pipe (`gmem list | head`) is not a failure.
pub fn is_broken_pipe(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
}

fn invalid(message: impl Into<String>) -> Box<dyn Error> {
    ApplicationError::InvalidRequest(message.into()).into()
}

fn access_source() -> Result<AccessSource, Box<dyn Error>> {
    match std::env::var("GRAPHMEM_SOURCE").as_deref() {
        Err(_) | Ok("" | "cli") => Ok(AccessSource::Cli),
        Ok("agent") => Ok(AccessSource::Agent),
        Ok(other) => Err(invalid(format!(
            "GRAPHMEM_SOURCE must be cli or agent, not {other}"
        ))),
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(source: &str) -> Result<T, Box<dyn Error>> {
    if source != "-" {
        return Err(invalid("--json only reads from stdin; pass `--json -`"));
    }
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut input)?;
    parse_payload(&input)
}

fn parse_payload<T: for<'de> Deserialize<'de>>(input: &[u8]) -> Result<T, Box<dyn Error>> {
    if input.len() as u64 > MAX_JSON_BYTES {
        return Err(oversized_line());
    }
    serde_json::from_slice(input).map_err(|error| invalid(format!("invalid JSON payload: {error}")))
}

fn oversized_line() -> Box<dyn Error> {
    invalid(format!(
        "JSON payload is larger than {MAX_JSON_BYTES} bytes"
    ))
}

fn skip_rest_of_line(reader: &mut dyn BufRead) -> std::io::Result<()> {
    loop {
        let (consumed, found) = {
            let buffer = reader.fill_buf()?;
            match buffer.iter().position(|&byte| byte == b'\n') {
                Some(end) => (end + 1, true),
                None => (buffer.len(), buffer.is_empty()),
            }
        };
        reader.consume(consumed);
        if found {
            return Ok(());
        }
    }
}

type JsonlLine = (usize, Result<RememberRequest, String>);

/// Reads one memory per non-blank line, keeping each line's 1-based number. A
/// line that does not parse is kept as its error so the others still load.
fn read_jsonl(source: &str) -> Result<Vec<JsonlLine>, Box<dyn Error>> {
    let mut reader: Box<dyn BufRead> = if source == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let file = std::fs::File::open(source)
            .map_err(|error| invalid(format!("cannot read {source}: {error}")))?;
        Box::new(BufReader::new(file))
    };
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut number = 0;
    loop {
        line.clear();
        reader
            .by_ref()
            .take(MAX_JSON_BYTES + 2)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(lines);
        }
        number += 1;
        let complete = line.ends_with(b"\n");
        let content = line.len() - usize::from(complete);
        if content as u64 > MAX_JSON_BYTES {
            if !complete {
                skip_rest_of_line(&mut reader)?;
            }
            lines.push((number, Err(oversized_line().to_string())));
            continue;
        }
        line.truncate(content);
        if line.trim_ascii().is_empty() {
            continue;
        }
        let parsed = parse_payload(&line).map_err(|error| error.to_string());
        lines.push((number, parsed));
    }
}

/// Stores the memories of a JSONL source and reports one outcome per line:
/// JSON lines on stdout with `--format json`, otherwise a count and the
/// failures on stderr. Fails if any line did not store.
fn remember_jsonl(service: &mut MemoryService, source: &str, format: Format) -> CliResult {
    let mut numbers = Vec::new();
    let mut requests = Vec::new();
    let mut outcomes = Vec::new();
    for (number, parsed) in read_jsonl(source)? {
        match parsed {
            Ok(request) => {
                numbers.push(number);
                requests.push(request);
            }
            Err(error) => outcomes.push((number, Err(error))),
        }
    }
    let bulk = match service.remember_many(&requests) {
        Ok(bulk) => bulk,
        Err(error) => {
            report_jsonl(&outcomes, format)?;
            return Err(error.into());
        }
    };
    print_warnings(&bulk.warnings);
    outcomes.extend(
        numbers
            .into_iter()
            .zip(bulk.outcomes)
            .map(|(number, outcome)| (number, outcome.map(|memory| memory.id))),
    );
    outcomes.sort_by_key(|(number, _)| *number);
    let failed = outcomes
        .iter()
        .filter(|(_, outcome)| outcome.is_err())
        .count();
    report_jsonl(&outcomes, format)?;
    if format == Format::Text {
        say!("stored {}, failed {failed}", outcomes.len() - failed)?;
    }
    match failed {
        0 => Ok(()),
        _ => Err(format!("{failed} of {} memories were not stored", outcomes.len()).into()),
    }
}

fn report_jsonl(outcomes: &[(usize, Result<i64, String>)], format: Format) -> CliResult {
    for (number, outcome) in outcomes {
        match (format, outcome) {
            (Format::Json, Ok(id)) => say!("{}", json!({"line": number, "id": id}))?,
            (Format::Json, Err(error)) => say!("{}", json!({"line": number, "error": error}))?,
            (Format::Text, Err(error)) => eprintln!("line {number}: {error}"),
            (Format::Text, Ok(_)) => {}
        }
    }
    Ok(())
}

fn output<T: Serialize>(
    format: Format,
    value: &T,
    text: impl FnOnce(&T) -> std::io::Result<()>,
) -> CliResult {
    match format {
        Format::Json => say!("{}", serde_json::to_string(value)?)?,
        Format::Text => text(value)?,
    }
    Ok(())
}

#[derive(Deserialize)]
struct UpdateDocument {
    memory: UpdateMemory,
}

#[derive(Deserialize)]
struct UpdateMemory {
    id: Option<i64>,
    #[serde(flatten)]
    patch: MemoryPatch,
}

pub fn run() -> CliResult {
    let cli = Cli::parse();
    let format = cli.format;
    let overrides = ConfigOverrides {
        embedding_batch_size: cli.embedding_batch_size,
        retrieval: RetrievalOverrides {
            seed_top_k: cli.retrieval_seed_top_k,
            seed_temperature: cli.retrieval_seed_temperature,
            memory_seed_weight: cli.retrieval_memory_seed_weight,
            entity_anchor_weight: cli.retrieval_entity_anchor_weight,
            damping: cli.retrieval_damping,
        },
    };
    let open_as = |source: AccessSource| -> Result<MemoryService, Box<dyn Error>> {
        Ok(MemoryService::open_default(overrides)?.with_access_source(source))
    };
    let open = || open_as(AccessSource::Cli);
    match cli.command {
        Command::Remember(args) => {
            if let Some(source) = args.jsonl {
                return remember_jsonl(&mut open()?, &source, format);
            }
            let request = match args.json {
                Some(source) => read_json(&source)?,
                None => RememberRequest {
                    content: args.content.unwrap_or_default(),
                    memory_type: args.memory_type,
                    importance: args.importance,
                    scopes: args.scopes,
                    entities: args.entities,
                    relations: Vec::new(),
                },
            };
            let write = open()?.remember(request)?;
            print_warnings(&write.warnings);
            output(format, &write, |write| {
                say!("remembered: {}", write.memory.id)?;
                Ok(())
            })?;
        }
        Command::Update(args) => {
            let mut patch = match args.json {
                Some(source) => {
                    let memory = read_json::<UpdateDocument>(&source)?.memory;
                    if memory.id.is_some_and(|id| id != args.id) {
                        return Err(invalid(format!(
                            "payload is for memory {}, not {}",
                            memory.id.unwrap_or_default(),
                            args.id
                        )));
                    }
                    memory.patch
                }
                None => MemoryPatch::default(),
            };
            patch.content = args.content.or(patch.content);
            patch.memory_type = args.memory_type.or(patch.memory_type);
            patch.importance = args.importance.or(patch.importance);
            if patch.is_empty() {
                return Err(invalid("nothing to update; pass a field or --json -"));
            }
            let write = open()?.update(
                args.id,
                patch.content,
                patch.memory_type,
                patch.importance,
                Some(&args.scopes),
            )?;
            print_warnings(&write.warnings);
            output(format, &write, |write| {
                say!("updated: {}", write.memory.id)?;
                Ok(())
            })?;
        }
        Command::Relate(args) => {
            let relation = open()?.relate(RelateRequest {
                source: args.source,
                relation: args.relation,
                target: args.target,
                metadata: args.metadata,
            })?;
            output(format, &relation, print_relation)?;
        }
        Command::List(args) => {
            let request = ListRequest {
                scopes: args.scopes,
                memory_type: args.memory_type,
                limit: args.limit,
                offset: args.offset,
            };
            let page = open()?.list_with_details(&request)?;
            output(format, &page, |page| print_memories(&page.memories))?;
        }
        Command::Show(args) => {
            let details = open_as(access_source()?)?.inspect(args.id, Some(&args.scopes))?;
            output(format, &details, print_memory_details)?;
        }
        Command::Tokens(args) => {
            let service = open()?;
            let counter = service.token_counter()?;
            let limit = counter.limit();
            let shown = limit.map_or_else(|| "-".to_owned(), |limit| limit.to_string());
            if args.over_limit {
                let over = service
                    .memories_over_token_limit(&args.scopes)?
                    .into_iter()
                    .map(|(id, tokens)| json!({"id": id, "tokens": tokens, "limit": limit}))
                    .collect::<Vec<_>>();
                output(format, &over, |over| {
                    for row in over {
                        say!("{}\t{}\t{shown}", row["id"], row["tokens"])?;
                    }
                    Ok(())
                })?;
            } else if let Some(id) = args.id {
                let details = service.show(id, Some(&args.scopes))?;
                let tokens = counter.count(&details.memory.content)?;
                let row = json!({"id": id, "tokens": tokens, "limit": limit});
                output(format, &row, |_| say!("{id}\t{tokens}\t{shown}"))?;
            } else {
                let text = match args.text {
                    Some(text) => text,
                    None => std::io::read_to_string(std::io::stdin())?,
                };
                let tokens = counter.count(&text)?;
                let row = json!({"tokens": tokens, "limit": limit});
                output(format, &row, |_| say!("{tokens}\t{shown}"))?;
            }
        }
        Command::Search(args) => {
            let request = RecallRequest {
                scopes: args.scopes,
                memory_type: args.memory_type,
                limit: args.limit,
                use_embeddings: !args.lexical,
                ..RecallRequest::new(args.query)
            };
            let recalled = open_as(access_source()?)?.recall(&request)?;
            print_warnings(&recalled.warnings);
            output(format, &recalled, |recalled| {
                print_search_results(&recalled.results)
            })?;
        }
        Command::Graph(args) => {
            let direction = args.direction.parse::<GraphDirection>().map_err(invalid)?;
            let request = GraphRequest {
                direction,
                max_depth: args.max_depth,
                limit: args.limit,
                ..GraphRequest::new(EntityReference {
                    kind: args.kind,
                    name: args.name,
                })
            };
            let details = open()?.graph(request)?;
            output(format, &details, print_graph_details)?;
        }
        Command::Forget(args) => {
            open()?.forget(args.id, Some(&args.scopes))?;
            output(format, &json!({"forgot": args.id}), |_| {
                say!("forgot: {}", args.id)?;
                Ok(())
            })?;
        }
        Command::Flush(args) => {
            if !args.yes {
                return Err(invalid("refusing to flush; rerun with --yes"));
            }
            open()?.flush()?;
            output(format, &json!({"flushed": true}), |_| {
                say!("flushed all memories and graph data")?;
                Ok(())
            })?;
        }
        Command::Stats => {
            let stats = open()?.stats()?;
            output(format, &stats, |stats| {
                say!("memories: {}", stats.memories)?;
                say!("scopes: {}", stats.scopes)?;
                say!("entities: {}", stats.entities)?;
                say!("edges: {}", stats.edges)?;
                Ok(())
            })?;
        }
        Command::Scopes => {
            let listing = open()?.scope_listing()?;
            output(format, &listing, print_scopes)?;
        }
        Command::Reembed => {
            let mut service = open()?;
            if service.embedding_config().enabled {
                eprintln!("loading embedding model (first use may download it)...");
            }
            let mut last_update = Instant::now();
            let stats = service.reembed_all(|kind, done, total| {
                if done == 0 || done == total || last_update.elapsed() >= Duration::from_secs(2) {
                    eprintln!("{kind}: {done}/{total} processed");
                    last_update = Instant::now();
                }
            })?;
            output(format, &stats, |stats| {
                say!(
                    "reembedded {} memories, {} entities, {} edges under the current embedding model",
                    stats.memories,
                    stats.entities,
                    stats.edges
                )?;
                Ok(())
            })?;
            if !stats.failures.is_empty() {
                eprintln!("{} item(s) failed to reembed:", stats.failures.len());
                for failure in &stats.failures {
                    eprintln!("  {failure}");
                }
                return Err(format!("{} item(s) failed to reembed", stats.failures.len()).into());
            }
        }
        Command::Doctor => {
            let service = open()?;
            let database = service.database_path().display().to_string();
            output(
                format,
                &json!({"database": database, "status": "healthy"}),
                |_| {
                    say!("database: {database}")?;
                    say!("status: healthy")
                },
            )?;
        }
        Command::Health(args) => {
            let report = open()?.health(HealthOptions {
                idle_days: args.idle_days,
            })?;
            output(format, &report, print_health)?;
        }
        Command::Migrate => {
            let version = open()?.schema_version()?;
            output(format, &json!({"schema_version": version}), |_| {
                say!("schema version: {version}")?;
                Ok(())
            })?;
        }
        Command::Version => output(
            format,
            &json!({"version": env!("CARGO_PKG_VERSION")}),
            |_| say!("gmem {}", env!("CARGO_PKG_VERSION")),
        )?,
        Command::Tui => crate::tui::run(overrides)?,
        Command::Server { command } => server::run(command, overrides)?,
        #[cfg(feature = "code")]
        Command::Code(args) => run_code(format, args)?,
    }
    Ok(())
}

#[cfg(feature = "code")]
fn run_code(format: Format, args: CodeArgs) -> CliResult {
    use graphmem::application::code;

    let Some(mut service) = code::CodeService::open_default()? else {
        return Err("code tools are disabled ([code] enabled = false or GRAPHMEM_CODE=off)".into());
    };
    let directory = match args.root {
        Some(root) => root,
        None => std::env::current_dir()?,
    };
    let page_limit = |limit: Option<usize>| limit.unwrap_or(code::UNLIMITED);
    match args.command {
        CodeCommand::Index { path } => {
            let mut last_update = Instant::now();
            let report = service.index(&path.unwrap_or(directory), |done, total| {
                if done == total || last_update.elapsed() >= Duration::from_secs(2) {
                    eprintln!("indexed {done}/{total} files");
                    last_update = Instant::now();
                }
            })?;
            if report.truncated {
                eprintln!("warning: too many source files; the rest were not indexed");
            }
            for failure in &report.failed {
                eprintln!("failed: {failure}");
            }
            output(format, &report, |report| {
                say!(
                    "{}: {} indexed, {} unchanged, {} removed, {} skipped",
                    report.root.display(),
                    report.indexed,
                    report.unchanged,
                    report.removed,
                    report.skipped
                )?;
                Ok(())
            })?;
        }
        CodeCommand::Outline {
            file,
            depth,
            offset,
            limit,
        } => {
            let outline = service.outline(&directory, &file)?;
            let limit = page_limit(limit);
            match format {
                Format::Json => output(format, &outline.page(depth, offset, limit), |_| Ok(()))?,
                Format::Text => emit!("{}", outline.to_text(depth, offset, limit))?,
            }
        }
        CodeCommand::Imports {
            file,
            offset,
            limit,
        } => {
            let outline = service.outline(&directory, &file)?;
            let limit = page_limit(limit);
            match format {
                Format::Json => output(format, &outline.imports_page(offset, limit), |_| Ok(()))?,
                Format::Text => emit!("{}", outline.imports_text(offset, limit))?,
            }
        }
        CodeCommand::Diff { base, head, limit } => {
            let diff = code::diff(&directory, &base, &head, page_limit(limit))?;
            output(format, &diff, |diff| emit!("{}", diff.to_text()))?;
        }
        CodeCommand::Find { query, kind, limit } => {
            let found = service.find_symbol(&directory, &query, kind.as_deref(), limit)?;
            output(format, &found, |found| emit!("{}", found.to_text()))?;
        }
    }
    Ok(())
}

fn print_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("{warning}");
    }
}

fn print_memories(memories: &[ListedMemory]) -> std::io::Result<()> {
    for listed in memories {
        let memory = &listed.memory;
        say!("{}\t{}\t{}", memory.id, memory.memory_type, memory.content)?;
    }
    Ok(())
}

fn print_relation(relation: &RelationDetails) -> std::io::Result<()> {
    say!(
        "related: {}:{} -{}-> {}:{}",
        relation.source.kind,
        relation.source.name,
        relation.edge.relation,
        relation.target.kind,
        relation.target.name
    )?;
    Ok(())
}

fn print_search_results(results: &[SearchResult]) -> std::io::Result<()> {
    for result in results {
        say!(
            "{}\t{}\t{}\t{}",
            result.score,
            result.memory.id,
            result.memory.memory_type,
            result.memory.content
        )?;
    }
    Ok(())
}

fn print_memory_details(details: &MemoryDetails) -> std::io::Result<()> {
    let scopes = details
        .scopes
        .iter()
        .map(|scope| scope.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    say!("id: {}", details.memory.id)?;
    say!("type: {}", details.memory.memory_type)?;
    say!("importance: {}", details.memory.importance)?;
    say!("created_at: {}", details.memory.created_at)?;
    say!("updated_at: {}", details.memory.updated_at)?;
    say!("scopes: {scopes}")?;
    let entities = details
        .entities
        .iter()
        .map(|entity| format!("{}:{}", entity.kind, entity.name))
        .collect::<Vec<_>>()
        .join(", ");
    say!("entities: {entities}")?;
    for relation in &details.relations {
        say!(
            "relation: {}:{} -{}-> {}:{}",
            relation.source.kind,
            relation.source.name,
            relation.edge.relation,
            relation.target.kind,
            relation.target.name
        )?;
    }
    say!("content:\n{}", details.memory.content)?;
    Ok(())
}

fn print_graph_details(details: &GraphDetails) -> std::io::Result<()> {
    say!(
        "{}\t{}\t{}",
        details.entity.kind,
        details.entity.name,
        details.entity.canonical_name
    )?;
    for path in &details.paths {
        for (depth, hop) in path.hops.iter().enumerate() {
            let direction = match hop.direction {
                GraphDirection::Incoming => "incoming",
                GraphDirection::Outgoing => "outgoing",
                GraphDirection::Both => unreachable!(),
            };
            say!(
                "{}\t{}\t{}\t{}\t{}",
                depth + 1,
                direction,
                hop.edge.relation,
                hop.entity.kind,
                hop.entity.name
            )?;
        }
        say!()?;
    }
    Ok(())
}

fn percent(part: usize, total: usize) -> String {
    if total == 0 {
        return "0%".to_owned();
    }
    format!("{:.0}%", part as f64 * 100.0 / total as f64)
}

fn print_health(report: &HealthReport) -> std::io::Result<()> {
    let total = report.memories;
    say!("memories: {total}")?;
    say!(
        "never accessed: {} ({})",
        report.never_accessed,
        percent(report.never_accessed, total)
    )?;
    say!(
        "idle for {}+ days: {} ({})",
        report.idle_days,
        report.idle,
        percent(report.idle, total)
    )?;

    say!("\n{:<16}{:>7}{:>8}{:>6}", "type", "total", "never", "idle")?;
    for row in &report.by_type {
        say!(
            "{:<16}{:>7}{:>8}{:>6}",
            row.memory_type,
            row.total,
            row.never_accessed,
            row.idle
        )?;
    }

    say!()?;
    match report.recall_log_days {
        None => say!("recall log: empty (events are recorded from schema version 2 on)")?,
        Some(days) => {
            say!("recall log: since {days} day(s) ago")?;
            say!("{:<8}{:<9}{:>8}{:>7}", "source", "kind", "events", "empty")?;
            for row in &report.recalls.rows {
                say!(
                    "{:<8}{:<9}{:>8}{:>7}",
                    row.source,
                    row.kind,
                    row.events,
                    row.empty
                )?;
            }
            say!(
                "memories returned at least once: {} of {total}",
                report.recalls.memories_returned
            )?;
        }
    }

    say!(
        "\nstale paths: {} memories reference paths missing from their checkout ({} not checkable)",
        report.stale.len(),
        report.unchecked
    )?;
    for memory in &report.stale {
        say!(
            "  #{} {}\t{}",
            memory.id,
            memory.memory_type,
            memory.missing.join(", ")
        )?;
    }
    Ok(())
}

fn print_scopes(listing: &ScopeListing) -> std::io::Result<()> {
    for scope in &listing.scopes {
        say!(
            "{}\t{}\t{}",
            scope.name,
            if scope.is_current { "current" } else { "-" },
            if scope.writable {
                "writable"
            } else {
                "read-only"
            }
        )?;
    }
    Ok(())
}
