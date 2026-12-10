use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use graphmem::{Database, EntityReference, Relation};
use serde_json::json;

fn data_dir() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is valid")
        .as_nanos();
    std::env::temp_dir().join(format!("graphmem-cli-test-{}-{nonce}", std::process::id()))
}

fn relation(
    source_kind: &str,
    source: &str,
    relation: &str,
    target_kind: &str,
    target: &str,
) -> Relation {
    Relation {
        source: EntityReference {
            kind: source_kind.to_owned(),
            name: source.to_owned(),
        },
        relation: relation.to_owned(),
        target: EntityReference {
            kind: target_kind.to_owned(),
            name: target.to_owned(),
        },
        metadata: None,
    }
}

fn run(data_dir: &Path, args: &[&str]) -> Output {
    run_in(data_dir, &std::env::current_dir().unwrap(), args)
}

fn run_in(data_dir: &Path, directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gmem"))
        .args(args)
        .current_dir(directory)
        .env("GRAPHMEM_HOME", data_dir)
        .env("GRAPHMEM_EMBEDDINGS", "off")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_PREFIX")
        .output()
        .expect("gmem runs")
}

fn run_with_stdin(data_dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gmem"))
        .args(args)
        .env("GRAPHMEM_HOME", data_dir)
        .env("GRAPHMEM_EMBEDDINGS", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("gmem runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().expect("gmem finishes")
}

fn json_of(output: Output) -> serde_json::Value {
    serde_json::from_str(&stdout(output)).expect("stdout is one JSON document")
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout is UTF-8")
}

#[test]
fn cli_reads_explicit_projects_but_only_writes_current_or_global() {
    let root = data_dir();
    let home = root.join("home");
    let first = root.join("first");
    let second = root.join("second");
    let outside = root.join("outside");
    for directory in [&first, &second, &outside] {
        fs::create_dir_all(directory).unwrap();
    }
    for repository in [&first, &second] {
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(repository)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_PREFIX")
                .status()
                .unwrap()
                .success()
        );
    }
    let first_scope = format!("repo:{}", first.display());
    let second_scope = format!("repo:{}", second.display());
    let foreign_id = stdout(run_in(&home, &first, &["remember", "scopeprobe foreign"]));
    let foreign_id = foreign_id.trim().strip_prefix("remembered: ").unwrap();
    let global_id = stdout(run_in(
        &home,
        &first,
        &["remember", "scopeprobe global", "--scope", "global"],
    ));
    let global_id = global_id.trim().strip_prefix("remembered: ").unwrap();
    let local_id = stdout(run_in(&home, &second, &["remember", "scopeprobe local"]));
    let local_id = local_id.trim().strip_prefix("remembered: ").unwrap();

    for args in [vec!["list"], vec!["search", "scopeprobe"]] {
        let output = stdout(run_in(&home, &second, &args));
        assert!(output.contains("scopeprobe local"));
        assert!(output.contains("scopeprobe global"));
        assert!(!output.contains("scopeprobe foreign"));
        let mut selected = args.clone();
        selected.extend(["--scope", &first_scope]);
        let output = stdout(run_in(&home, &second, &selected));
        assert!(output.contains("scopeprobe foreign"));
        assert!(output.contains("scopeprobe global"));
        assert!(!output.contains("scopeprobe local"));
        selected.extend(["--scope", &second_scope]);
        let output = stdout(run_in(&home, &second, &selected));
        assert!(output.contains("scopeprobe foreign"));
        assert!(output.contains("scopeprobe global"));
        assert!(output.contains("scopeprobe local"));
    }
    assert!(
        !run_in(&home, &second, &["show", foreign_id])
            .status
            .success()
    );
    assert!(
        stdout(run_in(
            &home,
            &second,
            &["show", foreign_id, "--scope", &first_scope]
        ))
        .contains("scopeprobe foreign")
    );
    assert!(stdout(run_in(&home, &second, &["show", global_id])).contains("scopeprobe global"));

    let database = Database::open(&home.join("memory.sqlite")).unwrap();
    let before = database.list_all_memories().unwrap().len();
    let rejected = run_in(
        &home,
        &second,
        &[
            "remember",
            "must not persist",
            "--scope",
            "global",
            "--scope",
            &first_scope,
        ],
    );
    assert!(!rejected.status.success());
    let error = String::from_utf8_lossy(&rejected.stderr);
    assert!(error.contains("cannot write to scope"));
    assert!(error.contains(&format!(
        "repo:{}",
        second.join(".git").canonicalize().unwrap().display()
    )));
    assert!(error.contains("global"));
    assert_eq!(database.list_all_memories().unwrap().len(), before);
    for args in [vec!["forget", foreign_id], vec!["flush", "--yes"]] {
        let rejected = run_in(&home, &second, &args);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("cannot write to scope"));
        assert_eq!(database.list_all_memories().unwrap().len(), before);
    }
    for args in [
        vec!["list"],
        vec!["search", "scopeprobe"],
        vec!["show", global_id],
    ] {
        let mut invalid = args;
        invalid.extend(["--scope", "repo:relative"]);
        let rejected = run_in(&home, &second, &invalid);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("scope must be"));
    }
    let outside_results = stdout(run_in(&home, &outside, &["search", "scopeprobe"]));
    assert!(outside_results.contains("scopeprobe global"));
    assert!(!outside_results.contains("scopeprobe foreign"));
    assert!(!outside_results.contains("scopeprobe local"));
    let outside_memory = stdout(run_in(&home, &outside, &["remember", "outside default"]));
    let outside_id = outside_memory
        .trim()
        .strip_prefix("remembered: ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        database.list_memory_scopes(outside_id).unwrap()[0].name,
        "global"
    );
    let after_read = stdout(run_in(
        &home,
        &second,
        &["remember", "local after foreign read"],
    ));
    let after_read_id = after_read
        .trim()
        .strip_prefix("remembered: ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        database.list_memory_scopes(after_read_id).unwrap()[0].name,
        format!(
            "repo:{}",
            second.join(".git").canonicalize().unwrap().display()
        )
    );
    assert!(
        run_in(&home, &second, &["forget", local_id])
            .status
            .success()
    );
    assert!(
        run_in(&home, &outside, &["forget", global_id])
            .status
            .success()
    );
    drop(database);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn version_reports_package_version() {
    let data_dir = data_dir();
    assert_eq!(
        stdout(run(&data_dir, &["version"])),
        format!("gmem {}\n", env!("CARGO_PKG_VERSION"))
    );
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn memory_lifecycle_works_across_cli_processes() {
    let data_dir = data_dir();
    let remembered = stdout(run(
        &data_dir,
        &[
            "remember",
            "Use cargo nextest for integration tests",
            "--type",
            "convention",
            "--importance",
            "0.8",
            "--scope",
            "global",
        ],
    ));
    let id = remembered
        .trim()
        .strip_prefix("remembered: ")
        .expect("remember output contains an ID")
        .to_owned();
    let memory_id = id.parse::<i64>().expect("remembered ID is numeric");
    let database = Database::open(&data_dir.join("memory.sqlite")).expect("database opens");
    let created = database.get_memory(memory_id).unwrap().unwrap();
    assert_eq!(created.access_count, 0);
    assert_eq!(created.last_accessed_at, None);

    let shown = stdout(run(&data_dir, &["show", &id]));
    assert!(shown.contains("type: convention"));
    assert!(shown.contains("global"));
    assert!(shown.contains("Use cargo nextest"));
    let shown_memory = database.get_memory(memory_id).unwrap().unwrap();
    assert_eq!(shown_memory.access_count, 1);
    assert!(shown_memory.last_accessed_at.is_some());

    let listed = stdout(run(&data_dir, &["list", "--scope", "global"]));
    assert!(listed.contains(&id));
    assert_eq!(
        database
            .get_memory(memory_id)
            .unwrap()
            .unwrap()
            .access_count,
        1
    );

    let searched = stdout(run(&data_dir, &["search", "nextest"]));
    assert!(searched.contains(&id));
    let searched_memory = database.get_memory(memory_id).unwrap().unwrap();
    assert_eq!(searched_memory.access_count, 2);
    assert!(searched_memory.last_accessed_at >= shown_memory.last_accessed_at);
    assert_eq!(searched_memory.updated_at, created.updated_at);
    assert!(
        searched
            .split('\n')
            .next()
            .and_then(|line| line.split('\t').next())
            .and_then(|score| score.parse::<f64>().ok())
            .is_some()
    );

    let scopes = stdout(run(&data_dir, &["scopes"]));
    assert!(scopes.contains("global"));

    let doctor = stdout(run(&data_dir, &["doctor"]));
    assert!(doctor.contains("status: healthy"));

    let batched = run(&data_dir, &["--embedding-batch-size", "4", "list"]);
    assert!(batched.status.success());
    let zero_batch = run(&data_dir, &["list", "--embedding-batch-size", "0"]);
    assert!(!zero_batch.status.success());

    let reembed_disabled = run(&data_dir, &["reembed"]);
    assert!(!reembed_disabled.status.success());
    assert!(String::from_utf8_lossy(&reembed_disabled.stderr).contains("embeddings are disabled"));
    assert!(!String::from_utf8_lossy(&reembed_disabled.stderr).contains("loading embedding model"));
    assert!(reembed_disabled.stdout.is_empty());

    let forgotten = stdout(run(&data_dir, &["forget", &id]));
    assert_eq!(forgotten, format!("forgot: {id}\n"));

    let missing = run(&data_dir, &["show", &id]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("memory not found"));

    let invalid = run(&data_dir, &["show", "invalid"]);
    assert!(!invalid.status.success());

    let flush_without_confirmation = run(&data_dir, &["flush"]);
    assert!(!flush_without_confirmation.status.success());
    assert!(
        String::from_utf8_lossy(&flush_without_confirmation.stderr).contains("rerun with --yes")
    );
    stdout(run(
        &data_dir,
        &["remember", "temporary memory before flush"],
    ));
    let flushed = stdout(run(&data_dir, &["flush", "--yes"]));
    assert_eq!(flushed, "flushed all memories and graph data\n");
    assert!(stdout(run(&data_dir, &["list"])).is_empty());

    drop(database);
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn retrieval_overrides_apply_to_the_cli() {
    let data_dir = data_dir();

    // Global flags are accepted before and after the subcommand.
    assert!(
        run(&data_dir, &["--retrieval-damping", "0.7", "list"])
            .status
            .success()
    );
    assert!(
        run(&data_dir, &["list", "--retrieval-damping", "0.7"])
            .status
            .success()
    );

    // Out-of-range values and a zero seed count are rejected.
    let invalid_damping = run(&data_dir, &["list", "--retrieval-damping", "1.5"]);
    assert!(!invalid_damping.status.success());
    assert!(String::from_utf8_lossy(&invalid_damping.stderr).contains("damping"));
    assert!(
        !run(&data_dir, &["list", "--retrieval-seed-top-k", "0"])
            .status
            .success()
    );

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn graph_command_inspects_seeded_entities() {
    let data_dir = data_dir();
    let mut database = Database::open(&data_dir.join("memory.sqlite")).expect("database opens");
    database
        .remember_with_graph(
            "api graph note",
            "observation",
            0.0,
            &["global".to_owned()],
            &[],
            &[
                relation("component", "api", "depends_on", "database", "sqlite"),
                relation("database", "sqlite", "uses", "language", "rust"),
            ],
        )
        .unwrap();
    drop(database);

    let graphed = stdout(run(
        &data_dir,
        &[
            "graph",
            "component",
            "api",
            "--direction",
            "outgoing",
            "--max-depth",
            "2",
        ],
    ));
    assert!(graphed.contains("depends_on\tdatabase\tsqlite"));
    assert!(graphed.contains("uses\tlanguage\trust"));

    let invalid_depth = run(
        &data_dir,
        &["graph", "component", "api", "--max-depth", "4"],
    );
    assert!(!invalid_depth.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_depth.stderr)
            .contains("max_depth must be between 1 and 3")
    );

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn show_prints_entities_and_relations_and_list_pages() {
    let data_dir = data_dir();
    let mut database = Database::open(&data_dir.join("memory.sqlite")).expect("database opens");
    let global = ["global".to_owned()];
    let first = database
        .remember_with_graph(
            "first note",
            "observation",
            0.0,
            &global,
            &[EntityReference {
                kind: "module".to_owned(),
                name: "auth".to_owned(),
            }],
            &[relation(
                "service",
                "billing-api",
                "depends_on",
                "database",
                "sqlite",
            )],
        )
        .unwrap();
    database
        .remember_with_graph("second note", "observation", 0.0, &global, &[], &[])
        .unwrap();
    drop(database);
    let id = first.id;

    let shown = stdout(run(&data_dir, &["show", &id.to_string()]));
    assert!(shown.contains("entities: module:auth, service:billing-api, database:sqlite"));
    assert!(shown.contains("relation: service:billing-api -depends_on-> database:sqlite"));

    let page = stdout(run(&data_dir, &["list", "--limit", "1", "--offset", "1"]));
    assert!(page.contains("first note") && !page.contains("second note"));

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

/// A model cache holding only a word-level tokenizer that adds [CLS] and
/// [SEP] and a token limit of 5, so counts are exact without a download.
fn tiny_model_cache(root: &Path) -> PathBuf {
    let special = |id: u32, content: &str| {
        json!({"id":id,"content":content,"single_word":false,"lstrip":false,
               "rstrip":false,"normalized":false,"special":true})
    };
    let template = json!([
        {"SpecialToken":{"id":"[CLS]","type_id":0}},
        {"Sequence":{"id":"A","type_id":0}},
        {"SpecialToken":{"id":"[SEP]","type_id":0}}
    ]);
    let tokenizer = json!({
        "version":"1.0", "truncation":null, "padding":null,
        "added_tokens":[special(0,"[UNK]"), special(1,"[CLS]"), special(2,"[SEP]")],
        "normalizer":null, "pre_tokenizer":{"type":"Whitespace"},
        "post_processor":{
            "type":"TemplateProcessing", "single":template, "pair":template,
            "special_tokens":{
                "[CLS]":{"id":"[CLS]","ids":[1],"tokens":["[CLS]"]},
                "[SEP]":{"id":"[SEP]","ids":[2],"tokens":["[SEP]"]}
            }
        },
        "decoder":null,
        "model":{"type":"WordLevel","unk_token":"[UNK]",
                 "vocab":{"[UNK]":0,"[CLS]":1,"[SEP]":2,"alpha":3,"beta":4}}
    });
    let model = root.join("models--test--tiny");
    let snapshot = model.join("snapshots/abc123");
    fs::create_dir_all(&snapshot).unwrap();
    fs::create_dir_all(model.join("refs")).unwrap();
    fs::write(model.join("refs/main"), "abc123").unwrap();
    fs::write(
        snapshot.join("config.json"),
        r#"{"max_position_embeddings":5}"#,
    )
    .unwrap();
    fs::write(snapshot.join("tokenizer.json"), tokenizer.to_string()).unwrap();
    root.to_owned()
}

fn run_tokens(data_dir: &Path, cache: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gmem"))
        .arg("tokens")
        .args(args)
        .env("GRAPHMEM_HOME", data_dir)
        .env("GRAPHMEM_EMBEDDINGS", "on")
        .env("GRAPHMEM_EMBEDDING_MODEL", "test/tiny")
        .env("GRAPHMEM_EMBEDDING_CACHE_DIR", cache)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("gmem runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().expect("gmem finishes")
}

#[test]
fn tokens_counts_with_the_cached_tokenizer_including_special_tokens() {
    let data_dir = data_dir();
    let cache = tiny_model_cache(&data_dir.join("models"));
    let mut database = Database::open(&data_dir.join("memory.sqlite")).expect("database opens");
    let id = database
        .remember_with_graph(
            "alpha beta",
            "observation",
            0.0,
            &["global".to_owned()],
            &[],
            &[],
        )
        .unwrap()
        .id;
    drop(database);

    // Two words plus [CLS] and [SEP], against the model's limit of 5.
    assert_eq!(
        stdout(run_tokens(&data_dir, &cache, &["alpha beta"], "")),
        "4\t5\n"
    );
    assert_eq!(
        stdout(run_tokens(&data_dir, &cache, &[], "alpha beta alpha\n")),
        "5\t5\n"
    );
    assert_eq!(
        stdout(run_tokens(
            &data_dir,
            &cache,
            &["--id", &id.to_string()],
            ""
        )),
        format!("{id}\t4\t5\n")
    );

    let empty_cache = data_dir.join("empty");
    fs::create_dir_all(&empty_cache).unwrap();
    let uncached = run_tokens(&data_dir, &empty_cache, &["alpha"], "");
    assert!(!uncached.status.success());
    assert!(String::from_utf8_lossy(&uncached.stderr).contains("not cached"));

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn tokens_over_limit_lists_only_memories_the_embedder_truncates() {
    let data_dir = data_dir();
    let cache = tiny_model_cache(&data_dir.join("models"));
    let mut database = Database::open(&data_dir.join("memory.sqlite")).expect("database opens");
    let mut ids = Vec::new();
    // 5, 6 and 7 tokens with the two special tokens; only the last two exceed 5.
    for content in [
        "alpha beta alpha",
        "alpha beta alpha beta",
        "alpha beta alpha beta beta",
    ] {
        ids.push(
            database
                .remember_with_graph(
                    content,
                    "observation",
                    0.0,
                    &["global".to_owned()],
                    &[],
                    &[],
                )
                .unwrap()
                .id,
        );
    }
    drop(database);

    let over = stdout(run_tokens(&data_dir, &cache, &["--over-limit"], ""));
    assert_eq!(over, format!("{}\t7\t5\n{}\t6\t5\n", ids[2], ids[1]));

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn tui_requires_an_interactive_terminal() {
    let data_dir = data_dir();
    let output = run(&data_dir, &["tui"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
    assert!(!data_dir.join("memory.sqlite").exists());
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

fn git(directory: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(directory)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_PREFIX")
            .status()
            .unwrap()
            .success(),
        "git {args:?} failed"
    );
}

fn git_init(directory: &Path) {
    git(directory, &["init", "--quiet"]);
}

fn has_row(report: &str, row: &[&str]) -> bool {
    report
        .lines()
        .any(|line| line.split_whitespace().collect::<Vec<_>>() == row)
}

#[test]
fn health_reads_back_the_recall_log_and_flags_missing_paths() {
    let root = data_dir();
    let home = root.join("home");
    let repository = root.join("repo");
    fs::create_dir_all(repository.join("src")).unwrap();
    fs::write(repository.join("src/real.rs"), "").unwrap();
    git_init(&repository);

    let remembered = stdout(run_in(
        &home,
        &repository,
        &[
            "remember",
            "probe **Where**: src/real.rs, src/gone.rs, scripts/missing.sh:12 **Learned**: x",
            "--type",
            "decision",
        ],
    ));
    let id = remembered.trim().strip_prefix("remembered: ").unwrap();
    stdout(run_in(
        &home,
        &repository,
        &["remember", "unrelated note", "--scope", "global"],
    ));

    stdout(run_in(&home, &repository, &["search", "probe"]));
    stdout(run_in(&home, &repository, &["search", "zzzqqq"]));
    stdout(run_in(&home, &repository, &["show", id]));

    let report = stdout(run_in(&home, &repository, &["health", "--idle-days", "0"]));
    assert!(report.contains("memories: 2\n"), "{report}");
    assert!(report.contains("never accessed: 1 (50%)"), "{report}");
    assert!(has_row(&report, &["decision", "1", "0", "1"]), "{report}");
    assert!(has_row(&report, &["cli", "search", "2", "1"]), "{report}");
    assert!(has_row(&report, &["cli", "inspect", "1", "0"]), "{report}");
    assert!(
        report.contains("memories returned at least once: 1 of 2"),
        "{report}"
    );
    assert!(
        report.contains(
            "stale paths: 1 memories reference paths missing from their checkout (1 not checkable)"
        ),
        "{report}"
    );
    assert!(
        report.contains("src/gone.rs, scripts/missing.sh"),
        "{report}"
    );
    assert!(!report.contains("src/real.rs"), "{report}");

    fs::remove_dir_all(root).expect("test data directory is removed");
}

fn remembered_id(output: Output) -> String {
    stdout(output)
        .trim()
        .strip_prefix("remembered: ")
        .unwrap()
        .to_owned()
}

fn scope_of(home: &Path, id: &str) -> String {
    let database = Database::open(&home.join("memory.sqlite")).unwrap();
    let scopes = database.list_memory_scopes(id.parse().unwrap()).unwrap();
    assert_eq!(scopes.len(), 1);
    scopes[0].name.clone()
}

#[test]
fn linked_worktrees_share_the_repository_scope() {
    let root = data_dir();
    let (home, main, linked, other) = (
        root.join("home"),
        root.join("main"),
        root.join("linked"),
        root.join("other"),
    );
    fs::create_dir_all(main.join("src")).unwrap();
    fs::create_dir_all(&other).unwrap();
    git_init(&main);
    git(
        &main,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "seed",
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    git_init(&other);

    let id = remembered_id(run_in(&home, &main, &["remember", "shared worktree note"]));
    assert_eq!(
        scope_of(&home, &id),
        format!(
            "repo:{}",
            main.join(".git").canonicalize().unwrap().display()
        )
    );
    for directory in [&linked, &main.join("src")] {
        assert!(stdout(run_in(&home, directory, &["list"])).contains("shared worktree note"));
        assert!(stdout(run_in(&home, directory, &["show", &id])).contains("shared worktree note"));
    }
    assert!(!run_in(&home, &other, &["show", &id]).status.success());

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bare_repositories_use_their_own_scope_instead_of_global() {
    let root = data_dir();
    let (home, bare) = (root.join("home"), root.join("project.git"));
    fs::create_dir_all(&root).unwrap();
    git(
        &root,
        &["init", "--bare", "--quiet", bare.to_str().unwrap()],
    );

    let id = remembered_id(run_in(&home, &bare, &["remember", "bare repository note"]));
    assert_eq!(
        scope_of(&home, &id),
        format!("repo:{}", bare.canonicalize().unwrap().display())
    );
    assert!(!stdout(run_in(&home, &root, &["list"])).contains("bare repository note"));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn remember_takes_entity_flags_and_a_json_payload_and_every_read_prints_json() {
    let data_dir = data_dir();
    let flagged = json_of(run(
        &data_dir,
        &[
            "remember",
            "Billing retries use backoff",
            "--type",
            "decision",
            "--scope",
            "global",
            "--entity",
            "service:billing-api",
            "--format",
            "json",
        ],
    ));
    assert_eq!(flagged["memory"]["memory_type"], "decision");
    assert_eq!(flagged["scopes"][0]["name"], "global");

    let payload = json!({
        "content": "Auth tokens expire after an hour",
        "type": "constraint",
        "importance": 0.6,
        "scopes": ["global"],
        "entities": [{"kind": "module", "name": "auth"}],
        "relations": [{
            "source": {"kind": "module", "name": "auth"},
            "relation": "reads",
            "target": {"kind": "database", "name": "sessions"}
        }]
    });
    let id = json_of(run_with_stdin(
        &data_dir,
        &["remember", "--json", "-", "--format", "json"],
        &payload.to_string(),
    ))["memory"]["id"]
        .as_i64()
        .unwrap()
        .to_string();

    let shown = json_of(run(&data_dir, &["show", &id, "--format", "json"]));
    assert_eq!(shown["memory"]["importance"], 0.6);
    assert_eq!(shown["entities"].as_array().unwrap().len(), 2);
    assert_eq!(shown["relations"][0]["edge"]["relation"], "reads");

    let related = json_of(run(
        &data_dir,
        &[
            "relate",
            "service:billing-api",
            "depends_on",
            "database:sessions",
            "--format",
            "json",
        ],
    ));
    assert_eq!(related["target"]["name"], "sessions");
    let graph = json_of(run(
        &data_dir,
        &["graph", "database", "sessions", "--format", "json"],
    ));
    assert_eq!(graph["paths"].as_array().unwrap().len(), 2);

    let listed = json_of(run(
        &data_dir,
        &[
            "list", "--type", "DECISION", "--limit", "1", "--format", "json",
        ],
    ));
    assert_eq!(listed["memories"].as_array().unwrap().len(), 1);
    assert_eq!(listed["memories"][0]["entities"][0]["name"], "billing-api");
    assert_eq!(listed["next_offset"], serde_json::Value::Null);
    let first_page = json_of(run(
        &data_dir,
        &["list", "--limit", "1", "--format", "json"],
    ));
    assert_eq!(first_page["next_offset"], 1);

    let found = json_of(run(
        &data_dir,
        &["search", "backoff", "--lexical", "--format", "json"],
    ));
    assert_eq!(found["results"][0]["memory"]["memory_type"], "decision");
    assert!(found["warnings"].as_array().unwrap().is_empty());
    let filtered = json_of(run(
        &data_dir,
        &[
            "search",
            "backoff",
            "--type",
            "constraint",
            "--format",
            "json",
        ],
    ));
    assert!(filtered["results"].as_array().unwrap().is_empty());

    let stats = json_of(run(&data_dir, &["stats", "--format", "json"]));
    assert_eq!(
        (stats["memories"].clone(), stats["edges"].clone()),
        (2.into(), 2.into())
    );
    let scopes = json_of(run(&data_dir, &["scopes", "--format", "json"]));
    assert!(
        scopes["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["name"] == "global" && scope["writable"] == true)
    );
    assert!(stdout(run(&data_dir, &["stats"])).contains("memories: 2"));

    let forgotten = json_of(run(
        &data_dir,
        &["forget", &id, "--scope", "global", "--format", "json"],
    ));
    assert_eq!(forgotten["forgot"].to_string(), id);

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn show_json_feeds_back_into_update_unchanged_and_flags_change_one_field() {
    let data_dir = data_dir();
    let id = remembered_id(run(
        &data_dir,
        &[
            "remember",
            "Keep migrations idempotent",
            "--type",
            "convention",
            "--importance",
            "0.4",
            "--scope",
            "global",
        ],
    ));
    let before = stdout(run(&data_dir, &["show", &id, "--format", "json"]));
    let updated = json_of(run_with_stdin(
        &data_dir,
        &["update", &id, "--json", "-", "--format", "json"],
        &before,
    ));
    let after = json_of(run(&data_dir, &["show", &id, "--format", "json"]));
    let before: serde_json::Value = serde_json::from_str(&before).unwrap();
    for field in ["content", "memory_type", "importance", "created_at"] {
        assert_eq!(before["memory"][field], after["memory"][field], "{field}");
    }
    assert_eq!(updated["memory"]["content"], before["memory"]["content"]);

    stdout(run(
        &data_dir,
        &["update", &id, "--type", "decision", "--scope", "global"],
    ));
    let changed = json_of(run(&data_dir, &["show", &id, "--format", "json"]));
    assert_eq!(changed["memory"]["memory_type"], "decision");
    assert_eq!(changed["memory"]["content"], before["memory"]["content"]);
    assert_eq!(changed["memory"]["importance"], 0.4);

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn errors_map_to_exit_codes() {
    let data_dir = data_dir();
    let id = remembered_id(run(
        &data_dir,
        &["remember", "exit code probe", "--scope", "global"],
    ));
    let code = |args: &[&str]| run(&data_dir, args).status.code();

    assert_eq!(code(&["show", &id]), Some(0));
    assert_eq!(code(&["show", "9999"]), Some(3));
    assert_eq!(code(&["forget", "9999"]), Some(3));
    assert_eq!(code(&["graph", "module", "missing"]), Some(3));
    assert_eq!(code(&["list", "--limit", "0"]), Some(2));
    assert_eq!(code(&["search", "probe", "--limit", "101"]), Some(2));
    assert_eq!(code(&["forget", &id, "--scope", "relative/path"]), Some(2));
    assert_eq!(
        code(&["graph", "module", "x", "--direction", "up"]),
        Some(2)
    );
    assert_eq!(code(&["update", &id]), Some(2));
    assert_eq!(code(&["remember", "--entity", "nokind"]), Some(2));
    assert_eq!(code(&["flush"]), Some(2));
    assert_eq!(code(&["remember", ""]), Some(2));
    assert_eq!(code(&["remember", "x", "--type", " "]), Some(2));
    assert_eq!(code(&["remember", "x", "--importance", "nan"]), Some(2));
    assert_eq!(code(&["update", &id, "--content", ""]), Some(2));
    assert_eq!(code(&["list", "--retrieval-damping", "2"]), Some(2));
    let invalid_utf8 = Command::new(env!("CARGO_BIN_EXE_gmem"))
        .args(["remember", "--json", "-"])
        .env("GRAPHMEM_HOME", &data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"{\"content\": \"\xff\"}")?;
            child.wait()
        })
        .unwrap();
    assert_eq!(invalid_utf8.code(), Some(2));
    assert_eq!(code(&["remember", "--json", "-", "--type", "x"]), Some(2));
    let wrong_id = run_with_stdin(
        &data_dir,
        &["update", &id, "--json", "-"],
        r#"{"memory": {"id": 424242, "content": "other"}}"#,
    );
    assert_eq!(wrong_id.status.code(), Some(2));
    let relation_without_name = run_with_stdin(
        &data_dir,
        &["remember", "--json", "-"],
        r#"{"content": "x", "relations": [{"source": {"kind": "a", "name": "b"}, "relation": "", "target": {"kind": "c", "name": "d"}}]}"#,
    );
    assert_eq!(relation_without_name.status.code(), Some(2));
    let oversized = format!("{{\"content\": \"{}", "a".repeat(4 * 1024 * 1024));
    let oversized = run_with_stdin(&data_dir, &["remember", "--json", "-"], &oversized);
    assert_eq!(oversized.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("larger than"));
    let malformed = run_with_stdin(&data_dir, &["remember", "--json", "-"], "{\"content\": 1}");
    assert_eq!(malformed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&malformed.stderr).contains("invalid JSON payload"));

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

/// A store at schema version 2 with a recall log: events 1 and 2, event 3
/// deleted (so the AUTOINCREMENT counter is ahead of the table), and one
/// result whose event does not exist.
fn legacy_store(data_dir: &Path) {
    fs::create_dir_all(data_dir).unwrap();
    let legacy = rusqlite::Connection::open(data_dir.join("memory.sqlite")).unwrap();
    legacy
        .query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .unwrap();
    legacy
        .execute_batch(include_str!("../migrations/0001_initial.sql"))
        .unwrap();
    legacy
        .execute_batch(include_str!("../migrations/0002_recall_log.sql"))
        .unwrap();
    legacy
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations VALUES (1, 0), (2, 0);
             INSERT INTO memories (content, memory_type, importance, created_at, updated_at)
                 VALUES ('source probe', 'observation', 0, 0, 0),
                        ('second probe', 'observation', 0, 0, 0);
             INSERT INTO recall_events (id, at, kind, source, query, scopes, requested_limit, returned)
                 VALUES (1, 1, 'search', 'mcp', 'probe', '[]', 10, 2),
                        (2, 2, 'inspect', 'cli', NULL, '[]', NULL, 1),
                        (3, 3, 'search', 'cli', 'gone', '[]', 10, 0);
             INSERT INTO recall_results (event_id, memory_id, position, score)
                 VALUES (1, 1, 0, 0.5), (1, 2, 1, 0.4), (2, 1, 0, NULL), (99, 1, 0, 0.1);
             DELETE FROM recall_events WHERE id = 3;",
        )
        .unwrap();
}

#[test]
fn migration_three_keeps_the_recall_log_and_lets_agents_log_beside_mcp_rows() {
    let data_dir = data_dir();
    legacy_store(&data_dir);

    let migrated = json_of(run(&data_dir, &["migrate", "--format", "json"]));
    assert_eq!(migrated["schema_version"], 3);
    let database = rusqlite::Connection::open(data_dir.join("memory.sqlite")).unwrap();
    database.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    let count = |sql: &str| -> i64 { database.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM recall_events"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM recall_results"), 3);
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
             AND name IN ('idx_recall_events_at', 'idx_recall_results_memory_id')"
        ),
        2
    );
    let violations = database
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .count();
    assert_eq!(violations, 0);

    let search = |source: &str| {
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(["search", "probe"])
            .env("GRAPHMEM_HOME", &data_dir)
            .env("GRAPHMEM_EMBEDDINGS", "off")
            .env("GRAPHMEM_SOURCE", source)
            .output()
            .expect("gmem runs")
    };
    assert!(search("agent").status.success());
    assert_eq!(search("robot").status.code(), Some(2));
    assert_eq!(
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .arg("stats")
            .env("GRAPHMEM_HOME", &data_dir)
            .env("GRAPHMEM_SOURCE", "robot")
            .status()
            .unwrap()
            .code(),
        Some(0),
        "only commands that log a recall read GRAPHMEM_SOURCE"
    );
    assert_eq!(
        count("SELECT MAX(id) FROM recall_events"),
        4,
        "the counter keeps the deleted event's id"
    );

    let health = json_of(run(&data_dir, &["health", "--format", "json"]));
    let rows = health["recalls"]["rows"].as_array().unwrap();
    for source in ["agent", "mcp", "cli"] {
        assert!(rows.iter().any(|row| row["source"] == source), "{source}");
    }

    database
        .execute("DELETE FROM recall_events WHERE id = 1", [])
        .unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM recall_results WHERE event_id = 1"),
        0
    );
    database
        .execute("DELETE FROM memories WHERE id = 2", [])
        .unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM recall_results WHERE memory_id = 2"),
        0
    );

    drop(database);
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn parallel_first_opens_of_an_old_store_all_migrate_once() {
    for round in 0..3 {
        let data_dir = data_dir();
        legacy_store(&data_dir);
        let children = (0..8)
            .map(|_| {
                Command::new(env!("CARGO_BIN_EXE_gmem"))
                    .arg("stats")
                    .env("GRAPHMEM_HOME", &data_dir)
                    .env("GRAPHMEM_EMBEDDINGS", "off")
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("gmem runs")
            })
            .collect::<Vec<_>>();
        for child in children {
            let output = child.wait_with_output().expect("gmem finishes");
            assert!(
                output.status.success(),
                "round {round}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        fs::remove_dir_all(data_dir).expect("test data directory is removed");
    }
}

#[test]
fn remember_jsonl_stores_valid_lines_reports_the_bad_ones_and_reads_back_as_written() {
    let data_dir = data_dir();
    let lines = [
        json!({"content": "Billing retries use backoff", "type": "decision", "scopes": ["global"],
               "entities": [{"kind": "service", "name": "billing-api"}]})
        .to_string(),
        String::new(),
        "{\"content\": ".to_owned(),
        json!({"content": "", "scopes": ["global"]}).to_string(),
        json!({"content": "Auth tokens expire after an hour", "scopes": ["global"]}).to_string(),
    ]
    .join("\n");
    let file = data_dir.with_extension("jsonl");
    fs::write(&file, &lines).unwrap();

    let reported = run(
        &data_dir,
        &[
            "remember",
            "--jsonl",
            file.to_str().unwrap(),
            "--format",
            "json",
        ],
    );
    assert_eq!(reported.status.code(), Some(1));
    let results = String::from_utf8(reported.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        results
            .iter()
            .map(|row| row["line"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 3, 4, 5]
    );
    assert!(
        results[1]["error"]
            .as_str()
            .unwrap()
            .contains("invalid JSON payload")
    );
    assert!(results[2]["error"].as_str().unwrap().contains("content"));

    let shown = json_of(run(
        &data_dir,
        &["show", &results[0]["id"].to_string(), "--format", "json"],
    ));
    assert_eq!(shown["memory"]["content"], "Billing retries use backoff");
    assert_eq!(shown["memory"]["memory_type"], "decision");
    assert_eq!(shown["scopes"][0]["name"], "global");
    assert_eq!(shown["entities"][0]["name"], "billing-api");
    assert_eq!(
        stdout(run(&data_dir, &["stats"])).lines().next(),
        Some("memories: 2")
    );

    let text = run_with_stdin(
        &data_dir,
        &["remember", "--jsonl", "-"],
        &json!({"content": "one more", "scopes": ["global"]}).to_string(),
    );
    assert_eq!(text.status.code(), Some(0));
    assert_eq!(stdout(text).trim(), "stored 1, failed 0");

    fs::remove_file(file).unwrap();
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn parallel_remembers_wait_for_each_other_instead_of_failing() {
    let data_dir = data_dir();
    assert!(run(&data_dir, &["stats"]).status.success());
    let writers = (0..8)
        .map(|writer| {
            let data_dir = data_dir.clone();
            std::thread::spawn(move || {
                (0..6)
                    .map(|item| {
                        let content = format!("writer {writer} item {item}");
                        let output = run(&data_dir, &["remember", &content, "--scope", "global"]);
                        (
                            output.status.success(),
                            String::from_utf8_lossy(&output.stderr).into_owned(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    for writer in writers {
        for (succeeded, stderr) in writer.join().unwrap() {
            assert!(succeeded, "{stderr}");
        }
    }
    assert_eq!(
        stdout(run(&data_dir, &["stats"])).lines().next(),
        Some("memories: 48")
    );
    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}

#[test]
fn remember_jsonl_keeps_line_numbers_across_batches_and_oversized_lines() {
    let data_dir = data_dir();
    let valid = |index: usize| json!({"content": format!("chunk {index}"), "scopes": ["global"]});
    let empty = json!({"content": "", "scopes": ["global"]}).to_string();
    let lines = (1..=300)
        .map(|number| match number {
            256 | 257 | 300 => empty.clone(),
            _ => valid(number).to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let reported = run_with_stdin(
        &data_dir,
        &["remember", "--jsonl", "-", "--format", "json"],
        &lines,
    );
    assert_eq!(reported.status.code(), Some(1));
    let failed = String::from_utf8(reported.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| row.get("error").is_some())
        .map(|row| row["line"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(failed, [256, 257, 300]);
    assert_eq!(
        stdout(run(&data_dir, &["stats"])).lines().next(),
        Some("memories: 297")
    );

    let limit = 4 * 1024 * 1024;
    let padded = |bytes: usize| {
        let prefix = "{\"content\": \"";
        let suffix = "\"}";
        format!(
            "{prefix}{}{suffix}",
            "a".repeat(bytes - prefix.len() - suffix.len())
        )
    };
    let file = [
        padded(limit),
        padded(limit + 1),
        valid(3).to_string(),
        String::new(),
    ]
    .join("\n");
    let reported = run_with_stdin(&data_dir, &["remember", "--jsonl", "-"], &file);
    assert_eq!(reported.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&reported.stderr);
    assert!(stderr.contains("line 2: ") && stderr.contains("larger than"));
    assert!(!stderr.contains("line 1: ") && !stderr.contains("line 3: "));
    assert!(
        String::from_utf8(reported.stdout)
            .unwrap()
            .contains("stored 2, failed 1")
    );

    fs::remove_dir_all(data_dir).expect("test data directory is removed");
}
