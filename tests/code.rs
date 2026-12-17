#![cfg(feature = "code")]

#[cfg(unix)]
use std::io::Write;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
}

impl Sandbox {
    /// A Git repository holding a copy of `tests/fixtures/code`.
    fn new(name: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "graphmem-code-{name}-{}-{nonce}",
            std::process::id()
        ));
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&home).expect("test home is created");
        fs::write(home.join("config.toml"), "[embedding]\nenabled = false\n")
            .expect("test embeddings are disabled");
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/code"),
            &repo,
        );
        git(&repo, &["init", "-q"]);
        Self { root, home, repo }
    }

    fn gmem(&self, directory: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(args)
            .env("GRAPHMEM_HOME", &self.home)
            .env_remove("GRAPHMEM_CODE")
            .current_dir(directory)
            .output()
            .expect("gmem runs")
    }

    /// Runs gmem in the repository and returns stdout, failing on error.
    fn run(&self, args: &[&str]) -> String {
        let output = self.gmem(&self.repo, args);
        assert!(
            output.status.success(),
            "gmem {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("stdout is UTF-8")
    }

    fn fail(&self, args: &[&str]) -> String {
        let output = self.gmem(&self.repo, args);
        assert!(
            !output.status.success(),
            "gmem {args:?} unexpectedly succeeded"
        );
        String::from_utf8(output.stderr).expect("stderr is UTF-8")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("fixture directory is created");
    for entry in fs::read_dir(from).expect("fixture directory is readable") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("fixture file is copied");
        }
    }
}

fn git(directory: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_PREFIX")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn outlines_every_supported_language_with_nesting_and_ranges() {
    let sandbox = Sandbox::new("languages");
    let indexed = sandbox.run(&["code", "index"]);
    assert!(indexed.contains("23 indexed"), "{indexed}");

    let expectations: &[(&str, &[&str])] = &[
        (
            "native/lib.rs",
            &[
                "\trust\tcomplete",
                "1-1\timport std::fmt",
                "3-7\tmodule billing",
                "4-6\t  function charge",
                "9-11\tstruct Invoice",
                "13-17\timpl Invoice",
                "14-16\t  method new",
                "20-22\t  method fmt",
                "25-31\tinterface Priced",
                "28-30\t  method discounted",
                "34-34\t  enumMember Draft",
            ],
        ),
        (
            "native/main.go",
            &[
                "\tgo\tcomplete",
                "5-7\tstruct Server",
                "6-6\t  field Addr",
                "9-11\tmethod Start",
                "14-14\t  method Serve",
                "17-19\tfunction main",
            ],
        ),
        (
            "native/util.c",
            &[
                "\tc\tcomplete",
                "3-6\tstruct point",
                "8-8\tenum color",
                "10-12\tfunction add",
            ],
        ),
        (
            "native/widget.h",
            &[
                "\tcpp\tcomplete",
                "5-12\tclass Widget",
                "7-7\t  constructor Widget",
                "8-8\t  method name",
            ],
        ),
        (
            "native/widget.cpp",
            &["3-9\tnamespace ui", "5-7\t  function render"],
        ),
        (
            "native/build.zig",
            &[
                "\tzig\tcomplete",
                "1-1\timport std",
                "3-10\tstruct Point",
                "4-4\t  field x",
                "7-9\t  function sum",
                "12-12\tenum Mode",
                "16-18\tfunction main",
                "20-23\ttest point sum",
            ],
        ),
        (
            "lisp/billing.rkt",
            &[
                "\tracket\tcomplete",
                "3-3\timport racket/list",
                "5-5\timport racket/string",
                "7-7\tstruct invoice",
                "9-9\tconstant limit",
                "11-13\tfunction charge",
                "15-15\tfunction adder",
                "17-17\tfunction double",
                "19-20\tmacro twice",
                "22-23\tmodule test",
                "23-23\t  function check",
            ],
        ),
        (
            "lib/demo_web/components/core_components.ex",
            &[
                "\telixir\tcomplete",
                "1-40\tmodule DemoWeb.CoreComponents",
                "2-2\t  import Phoenix.Component",
                "8-15\t  function flash/1",
                "11-11\t    component .icon",
                // Two clauses, one symbol spanning both.
                "17-23\t  function button/1",
                "21-21\t    component .icon",
                "25-25\t  function icon_class/1",
                "27-31\t  macro __using__/1",
                "33-39\t  module DemoWeb.CoreComponents.Helpers",
                "34-36\t    function hide/2",
                "38-38\t    function version/0",
            ],
        ),
        (
            "lib/demo_web/controllers/page_html/home.html.heex",
            &[
                "\theex\tcomplete",
                "1-8\tcomponent Layouts.app",
                "2-5\t  component .header",
                "4-4\t    slot :subtitle",
                "6-6\t  component .button",
                "10-12\tfunction track",
                "15-17\tselector .welcome",
            ],
        ),
        (
            "lib/demo_web/templates/page/index.html.eex",
            &[
                "\teex\tpartial: EEx directives only",
                "3-3\texpression for user <- @users do",
                "4-4\texpression link user.name",
            ],
        ),
        (
            "lib/queue.agc",
            &[
                "\tagentica\tcomplete",
                "1-1\timport std/list",
                "2-2\timport std/items",
                "4-4\tconstant LIMIT\tLIMIT = 10\n",
                "6-6\ttype Items",
                "8-10\tstruct QueueState",
                "9-9\t  field items",
                "12-15\tenum Shape",
                "13-13\t  enumMember Circle",
                "14-14\t  enumMember Empty",
                "17-19\tfunction push",
                "21-23\tfunction size",
                "25-35\tfunction describe",
                "37-40\tstruct Page",
                "38-38\t  field rows",
                "39-39\t  field size",
                "42-45\tfunction pattern",
                "48-54\tmodule Templates",
                "49-53\t  function page",
                // A one-line body is not part of the signature; a default stays.
                "58-58\tfunction limit_of\tdef limit_of(limit: Int = LIMIT) -> Int\n",
                "60-60\tfunction row_count\tdef row_count(rows: List[Storage.Tables.Row]) -> Int\n",
                "62-65\tfunction first_name",
                "67-72\tfunction titles",
                // The one-line def after a leading-pipe chain keeps its cut signature.
                "74-74\tfunction last_of\tdef last_of(rows: List[String]) -> Optional[String]\n",
                "76-79\tstruct User\n",
                "78-78\t  field name",
                "81-89\tfunction fields\tdef fields[T](value: T) -> Int\n",
                "91-92\tfunction row_id\tdef row_id[T](value: T) -> Int\n",
                "94-98\tnamespace Clock",
                "95-95\t  type Instant",
                "96-96\t  function now",
                "97-97\t  function elapsed",
            ],
        ),
        (
            "lib/native.agc",
            &[
                "\tagentica\tcomplete",
                "1-1\timport std/list",
                "3-3\treexport List.map",
                "5-13\tnamespace libm",
                "6-6\t  function cos",
                "7-7\t  function pow",
                "8-8\t  type Compare",
                "9-9\t  type Handle",
                "10-12\t  struct Timeval",
                "11-11\t    field seconds",
                "15-17\tfunction first",
                "19-23\tnamespace sqlite",
                "20-20\t  type Db",
                "21-21\t  function open",
                "22-22\t  function save!",
            ],
        ),
        (
            "app/service.py",
            &[
                "1-1\timport os",
                "4-6\tclass BillingService",
                "5-6\t  method charge",
                "9-10\tfunction load_config",
            ],
        ),
        (
            "web/cart.jsx",
            &[
                "3-5\tfunction Cart",
                "7-11\tclass CartStore",
                "8-10\t  method add",
                "13-18\tobject default",
                "14-16\t  method mounted",
                "17-17\t  method updated",
            ],
        ),
        (
            "web/api.ts",
            &["1-3\tinterface Order", "5-7\tfunction fetchOrder"],
        ),
        (
            "web/badge.tsx",
            &["3-3\tconstant Badge", "5-7\tfunction Badges"],
        ),
        (
            "app/models/invoice.rb",
            &[
                "1-7\tmodule Billing",
                "2-6\t  class Invoice",
                "3-5\t    method total",
            ],
        ),
        (
            "src/Report.php",
            &[
                "5-11\tclass Report",
                "7-10\t  method render",
                "13-16\tfunction build_report",
            ],
        ),
        (
            "db/schema.sql",
            &[
                "\tsql\tcomplete",
                "1-4\ttable accounts",
                "6-6\tindex accounts_email_idx",
                "8-8\tview active_accounts",
                "10-12\tfunction account_count",
            ],
        ),
        (
            "scripts/deploy.sh",
            &["4-6\tfunction build", "8-10\tfunction deploy"],
        ),
        (
            "public/index.html",
            &["6-8\tfunction refreshStatus", "11-13\tselector .status"],
        ),
        (
            "web/theme.css",
            &[
                "\tcss\tcomplete",
                "1-1\timport reset.css",
                "3-5\tselector :root",
                "4-4\t  variable --brand",
                "7-10\tselector .btn, .btn-primary",
                "12-16\tmedia @media (min-width: 640px)",
                "13-15\t  selector .card",
                "18-22\tkeyframes spin",
            ],
        ),
        (
            "web/_buttons.scss",
            &[
                "\tscss\tcomplete",
                "1-1\timport sass:math",
                "3-3\tvariable $gap",
                "5-7\tselector %control",
                "9-11\tmixin pill",
                "13-15\tfunction half",
                "17-23\tselector .button",
                "20-22\t  selector &:hover",
                "27-31\tmedia @media #{$query}",
                "28-30\t  selector .wide",
            ],
        ),
    ];
    for (path, lines) in expectations {
        let outline = sandbox.run(&["code", "outline", path]);
        for line in *lines {
            assert!(
                outline.contains(line),
                "{path}: missing {line:?} in\n{outline}"
            );
        }
    }
    let racket = sandbox.run(&["code", "outline", "lisp/billing.rkt"]);
    assert!(
        !racket.contains("constant tax"),
        "function-local definitions are not symbols:\n{racket}"
    );
    let heex = sandbox.run(&[
        "code",
        "outline",
        "lib/demo_web/controllers/page_html/home.html.heex",
    ]);
    assert!(
        !heex.lines().any(|line| line
            .split('\t')
            .nth(1)
            .is_some_and(|symbol| symbol.ends_with(" p"))),
        "plain tags are not symbols:\n{heex}"
    );
    // Unlike an import, a re-export is found without `--kind`.
    for query in ["map", "List.map"] {
        let reexport = sandbox.run(&["code", "find", query]);
        assert!(
            reexport
                .lines()
                .any(|line| line.starts_with("lib/native.agc:3-3\treexport List.map")),
            "{query}: {reexport}"
        );
    }
}

#[test]
fn outline_depth_limits_nesting() {
    let sandbox = Sandbox::new("outline-depth");
    let path = "lib/demo_web/components/core_components.ex";
    let top = sandbox.run(&["code", "outline", path, "--depth", "0"]);
    assert_eq!(
        top.lines().skip(1).collect::<Vec<_>>(),
        [
            "1-40\tmodule DemoWeb.CoreComponents",
            "42-42\timport Logger"
        ],
        "{top}"
    );
    let children = sandbox.run(&["code", "outline", path, "--depth", "1"]);
    for line in [
        "8-15\t  function flash/1",
        "33-39\t  module DemoWeb.CoreComponents.Helpers",
    ] {
        assert!(children.contains(line), "missing {line:?} in\n{children}");
    }
    for line in ["component .icon", "function hide/2"] {
        assert!(
            !children.contains(line),
            "unexpected {line:?} in\n{children}"
        );
    }
}

#[test]
fn indexing_leaves_other_versions_and_legacy_caches_untouched() {
    let sandbox = Sandbox::new("index-versions");
    let other_paths = ["code.sqlite", "code-v0.sqlite"];
    let other_indexes = other_paths.map(|name| {
        let connection =
            rusqlite::Connection::open(sandbox.home.join(name)).expect("older index is created");
        connection
            .execute_batch(
                "PRAGMA user_version = 999;
                 CREATE TABLE checkouts (marker TEXT);
                 INSERT INTO checkouts VALUES ('older index');",
            )
            .expect("older index is populated");
        connection
    });
    sandbox.run(&["code", "index"]);
    for connection in &other_indexes {
        let marker: String = connection
            .query_row("SELECT marker FROM checkouts", [], |row| row.get(0))
            .expect("older index is still readable");
        assert_eq!(marker, "older index");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("older index version is readable");
        assert_eq!(version, 999);
    }
    let active_path = fs::read_dir(&sandbox.home)
        .expect("home is readable")
        .map(|entry| entry.expect("home entry").path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("code-v") && name.ends_with(".sqlite") && name != "code-v0.sqlite"
        })
        .expect("a separate versioned index is created");
    let active = rusqlite::Connection::open(&active_path).expect("active index is readable");
    let version: i64 = active
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("active index version is readable");
    assert_eq!(
        active_path.file_name().unwrap().to_string_lossy(),
        format!("code-v{version}.sqlite")
    );
    let reindexed = sandbox.run(&["code", "index"]);
    assert!(reindexed.contains("0 indexed"), "{reindexed}");
}

#[test]
fn racket_imports_include_every_phase_shifted_spec() {
    let sandbox = Sandbox::new("racket-phase-imports");
    fs::write(
        sandbox.repo.join("lisp/billing.rkt"),
        "#lang racket/base\n\
         (require (for-meta 1\n\
                    racket/base\n\
                    racket/list)\n\
                  (for-syntax\n\
                    racket/string\n\
                    (only-in racket/match match))\n\
                  (for-template\n\
                    racket/set\n\
                    racket/vector)\n\
                  (for-label\n\
                    racket/math\n\
                    racket/format)\n\
                  (for-meta #f\n\
                    (prefix-in p:\n\
                      racket/function)\n\
                    (only-in\n\
                      racket/port port->string)))\n",
    )
    .expect("Racket phase-import fixture is written");
    let imports = sandbox.run(&["code", "imports", "lisp/billing.rkt"]);
    assert!(imports.contains("\tracket\tcomplete\n"), "{imports}");
    let expected = [
        ("3-3", "racket/base"),
        ("4-4", "racket/list"),
        ("6-6", "racket/string"),
        ("7-7", "racket/match"),
        ("9-9", "racket/set"),
        ("10-10", "racket/vector"),
        ("12-12", "racket/math"),
        ("13-13", "racket/format"),
        ("16-16", "racket/function"),
        ("18-18", "racket/port"),
    ];
    let actual = imports
        .lines()
        .skip(1)
        .map(|line| line.split_once('\t').expect("import has a range"))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected, "{imports}");
    let top = sandbox.run(&["code", "outline", "lisp/billing.rkt", "--depth", "0"]);
    let expected_outline = expected
        .iter()
        .map(|(range, name)| format!("{range}\timport {name}"))
        .collect::<Vec<_>>();
    assert_eq!(
        top.lines().skip(1).collect::<Vec<_>>(),
        expected_outline,
        "phase imports must remain siblings:\n{top}"
    );
    let found = sandbox.run(&["code", "find", "racket/list", "--kind", "import"]);
    assert!(found.contains(":4-4\timport racket/list"), "{found}");
    assert!(!found.contains("\tin "), "{found}");
}

#[test]
fn imports_lists_declared_imports_across_supported_languages() {
    let sandbox = Sandbox::new("imports");
    let expectations = [
        ("native/lib.rs", "std::fmt"),
        ("native/main.go", "fmt"),
        ("native/util.c", "stdio.h"),
        ("native/widget.h", "string"),
        ("native/widget.cpp", "widget.h"),
        ("native/build.zig", "std"),
        ("lib/queue.agc", "std/list"),
        ("lib/queue.agc", "std/items"),
        ("lib/native.agc", "std/list"),
        ("lisp/billing.rkt", "util.rkt"),
        ("app/service.py", "os"),
        ("app/service.py", "pathlib"),
        ("web/cart.jsx", "react"),
        ("web/api.ts", "./client"),
        (
            "lib/demo_web/components/core_components.ex",
            "Phoenix.Component",
        ),
        (
            "lib/demo_web/components/core_components.ex",
            "Phoenix.LiveView.JS",
        ),
        (
            "lib/demo_web/components/core_components.ex",
            "DemoWeb.CoreComponents",
        ),
        ("lib/demo_web/components/core_components.ex", "Logger"),
        ("app/models/invoice.rb", "helper"),
        ("app/models/invoice.rb", "tasks.rb"),
        ("src/Report.php", "vendor/autoload.php"),
        ("src/Report.php", "bootstrap.php"),
        ("src/Report.php", "helpers.php"),
        ("src/Report.php", "legacy.php"),
        ("scripts/deploy.sh", "./lib.sh"),
        ("scripts/deploy.sh", "./other.sh"),
        ("web/cart.jsx", "node:fs"),
        ("web/cart.jsx", "./lazy"),
        ("web/cart.jsx", "./totals"),
        ("web/cart.jsx", "./star"),
        ("web/api.ts", "fs-extra"),
        ("web/api.ts", "./rows"),
        ("native/lib.rs", "serde"),
        ("web/theme.css", "reset.css"),
        ("web/_buttons.scss", "sass:math"),
        ("web/_buttons.scss", "sass:color"),
    ];

    for (file, import) in expectations {
        let output = sandbox.run(&["code", "imports", file]);
        assert!(
            output.lines().skip(1).any(|line| {
                line.split_once('\t').is_some_and(|(range, name)| {
                    range.split_once('-').is_some_and(|(start, end)| {
                        start.parse::<usize>().is_ok() && end.parse::<usize>().is_ok()
                    }) && name.contains(import)
                })
            }),
            "{file}: expected `start-end<TAB>name` line with {import:?} in\n{output}"
        );
    }

    let empty = sandbox.run(&["code", "imports", "db/schema.sql"]);
    assert_eq!(empty.lines().count(), 1, "{empty}");

    let partial = sandbox.run(&[
        "code",
        "imports",
        "lib/demo_web/templates/page/index.html.eex",
    ]);
    assert!(
        partial.contains("partial: EEx directives only"),
        "{partial}"
    );
    assert_eq!(partial.lines().count(), 1, "{partial}");
}

#[test]
fn imports_list_each_target_once_without_comments_or_parentheses() {
    let sandbox = Sandbox::new("import-targets");
    let cases = [
        (
            "targets.js",
            "const a = require(/* c */ \"x\");\nrequire(\n  // why\n  \"y\");\n\
             foo.require(\"no\");\nrequire.resolve(\"res\");\n",
            "targets.js\tjavascript\tcomplete\n1-1\t\"x\"\n2-4\t\"y\"\n",
        ),
        (
            "targets.rb",
            "require_relative(# c\n  \"x\")\nobj.load \"no\"\n",
            "targets.rb\truby\tcomplete\n1-2\t\"x\"\n",
        ),
        (
            "targets.php",
            "<?php\nrequire /* c */ \"x.php\";\nrequire('b.php');\nrequire(/* c */ \"p.php\");\n",
            "targets.php\tphp\tcomplete\n2-2\t\"x.php\"\n3-3\t'b.php'\n4-4\t\"p.php\"\n",
        ),
        (
            "targets.rs",
            "extern crate serde;\nuse std::fmt;\n",
            "targets.rs\trust\tcomplete\n1-1\tserde\n2-2\tstd::fmt\n",
        ),
        (
            "targets.ts",
            "import fs = require(\"fs\");\nexport type { T } from \"./t\";\nimport b from \"./b\";\n",
            "targets.ts\ttypescript\tcomplete\n1-1\t\"fs\"\n2-2\t\"./t\"\n3-3\t\"./b\"\n",
        ),
        (
            "targets.sh",
            "#!/bin/bash\nsource \"$DIR/x.sh\"\n. ./y.sh\n",
            "targets.sh\tbash\tcomplete\n2-2\t\"$DIR/x.sh\"\n3-3\t./y.sh\n",
        ),
        (
            "reexport.js",
            "const é = 1; export * from \"./café\";\nexport { ü } from \"./über\";\n",
            "reexport.js\tjavascript\tcomplete\n1-1\t\"./café\"\n2-2\t\"./über\"\n",
        ),
    ];

    for (file, source, expected) in cases {
        fs::write(sandbox.repo.join(file), source).expect("source is written");
        assert_eq!(sandbox.run(&["code", "imports", file]), expected, "{file}");
    }
}

#[test]
fn nested_definitions_without_bundled_members_are_outlined_and_found() {
    let sandbox = Sandbox::new("nested-definitions");
    let cases = [
        (
            "app/factory.py",
            "def factory():\n    def helper():\n        pass\n    return helper\n",
            "2-3\t  function helper",
            "helper",
            "app/factory.py:2-3\tfunction helper\tin factory\tdef helper():\n",
        ),
        (
            "native/constants.rs",
            "mod settings {\n    const RETRIES: u8 = 3;\n}\n",
            "2-2\t  constant RETRIES",
            "RETRIES",
            "native/constants.rs:2-2\tconstant RETRIES\tin settings\tconst RETRIES: u8\n",
        ),
    ];
    for (path, source, symbol, query, expected) in cases {
        fs::write(sandbox.repo.join(path), source).expect("nested source is written");
        let outline = sandbox.run(&["code", "outline", path]);
        assert!(outline.contains("\tcomplete\n"), "{outline}");
        assert!(
            outline.contains(symbol),
            "{path}: missing {symbol} in {outline}"
        );
        assert_eq!(sandbox.run(&["code", "find", query]), expected);
    }
}

#[test]
fn find_matches_import_paths_by_last_segment() {
    let sandbox = Sandbox::new("import-paths");
    fs::write(
        sandbox.repo.join("app/imports.agc"),
        "import Queue from \"std/queue\"\n",
    )
    .expect("source is written");
    fs::write(
        sandbox.repo.join("app/server.go"),
        "package app\n\nimport \"net/http\"\n",
    )
    .expect("source is written");
    fs::write(
        sandbox.repo.join("app/arity.ex"),
        "defmodule Arity do\n  def run(a, b), do: a + b\nend\n",
    )
    .expect("source is written");
    let found = sandbox.run(&["code", "find", "--kind", "import", "queue"]);
    assert!(
        found
            .lines()
            .any(|line| line == "app/imports.agc:1-1\timport std/queue"),
        "{found}"
    );
    let found = sandbox.run(&["code", "find", "--kind", "import", "http"]);
    assert!(
        found
            .lines()
            .any(|line| line == "app/server.go:3-3\timport net/http"),
        "{found}"
    );
    // The `/query` rule covers imports only, so an Elixir arity is no match.
    for args in [
        &["code", "find", "2"][..],
        &["code", "find", "--kind", "function", "2"],
    ] {
        let found = sandbox.run(args);
        assert!(!found.contains("run/2"), "{found}");
    }
}

#[test]
fn c_and_cpp_definitions_are_named_through_pointer_and_reference_declarators() {
    let sandbox = Sandbox::new("c-declarators");
    fs::write(
        sandbox.repo.join("native/alloc.c"),
        "\
int *returns_int_ptr(void) { return 0; }
static char **returns_ptr_ptr(int n) { (void)n; return 0; }
void (*returns_fn_ptr(int n))(int) { (void)n; return 0; }
int *global_ptr;
int (*handler)(int);
int *prototype_ptr(void);
int attributed [[maybe_unused]];
char buf[16] = {0};
void (__stdcall *callback)(int);
struct node { struct node *next; int (*visit)(int); };
typedef struct { int anonymous_x; } Point;
int plain(void) { return 0; }
",
    )
    .expect("source is written");
    fs::write(
        sandbox.repo.join("native/box.cpp"),
        "\
namespace app {
int &get_ref(int &x) { return x; }
class Box {
public:
  Box &self() { return *this; }
  int *data();
  int *items_;
#ifdef DEBUG
  int *gated_;
#endif
};
int *Box::data() { return items_; }
}
",
    )
    .expect("source is written");
    let c = sandbox.run(&["code", "outline", "native/alloc.c"]);
    for line in [
        "1-1\tfunction returns_int_ptr",
        "2-2\tfunction returns_ptr_ptr",
        "3-3\tfunction returns_fn_ptr",
        "4-4\tvariable global_ptr",
        "5-5\tvariable handler",
        "7-7\tvariable attributed",
        "8-8\tvariable buf",
        "9-9\tvariable callback",
        "10-10\t  field next",
        "10-10\t  field visit",
    ] {
        assert!(c.contains(line), "missing {line:?} in\n{c}");
    }
    assert!(!c.contains("prototype_ptr"), "{c}");
    // A member is listed only under a named container it can nest in.
    assert!(!c.contains("anonymous_x"), "{c}");
    for line in c.lines().skip(1) {
        let symbol = line.split('\t').nth(1).unwrap_or_default();
        assert!(!symbol.contains('*'), "declarator left in {line:?}");
    }
    // The replaced bundled rules no longer list functions a second time.
    assert_eq!(c.matches("\tfunction plain").count(), 1, "{c}");
    let cpp = sandbox.run(&["code", "outline", "native/box.cpp"]);
    for line in [
        "2-2\t  function get_ref",
        "3-11\t  class Box",
        "5-5\t    function self",
        "6-6\t    method data",
        "7-7\t    field items_",
        "9-9\t    field gated_",
        "12-12\t  function Box::data",
    ] {
        assert!(cpp.contains(line), "missing {line:?} in\n{cpp}");
    }
    let found = sandbox.run(&["code", "find", "returns_int_ptr"]);
    assert!(
        found.starts_with("native/alloc.c:1-1\tfunction returns_int_ptr"),
        "{found}"
    );
}

#[test]
fn syntax_errors_and_missing_nodes_mark_the_outline_partial() {
    let sandbox = Sandbox::new("syntax-errors");
    let cases = [
        ("app/broken.ts", "function f( {\n"),
        ("native/missing.rs", "fn main() { let x = 1 }\n"),
    ];
    for (path, source) in cases {
        fs::write(sandbox.repo.join(path), source).expect("broken source is written");
        let outline = sandbox.run(&["code", "outline", path]);
        assert!(
            outline.contains("\tpartial: syntax errors\n"),
            "{path}: {outline}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_filenames_do_not_abort_checkout_discovery() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let sandbox = Sandbox::new("non-utf8-filenames");
    fs::write(sandbox.repo.join(OsStr::from_bytes(b"bad\xff.txt")), "text")
        .expect("tracked non-UTF-8 filename is written");
    git(&sandbox.repo, &["add", "."]);
    fs::write(
        sandbox.repo.join(OsStr::from_bytes(b"bad\xfe.py")),
        "def skipped():\n    pass\n",
    )
    .expect("untracked non-UTF-8 filename is written");
    let indexed = sandbox.run(&["code", "index"]);
    assert!(indexed.contains("23 indexed"), "{indexed}");
    assert_eq!(
        sandbox.run(&["code", "find", "load_config"]),
        "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
    );
}

#[test]
fn find_refreshes_the_index_and_matches_definitions_by_last_segment() {
    let sandbox = Sandbox::new("refresh");
    fs::write(sandbox.repo.join(".gitignore"), "ignored.py\n").expect("gitignore is written");
    fs::write(sandbox.repo.join("ignored.py"), "def hidden():\n    pass\n")
        .expect("ignored file is written");
    fs::write(
        sandbox.repo.join("app/latin1.py"),
        b"def caf\xe9():\n    pass\n",
    )
    .expect("Latin-1 file is written");
    assert_eq!(sandbox.run(&["code", "find", "hidden"]), "");
    assert_eq!(
        sandbox.run(&["code", "find", "load_config"]),
        "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
    );
    assert!(
        sandbox
            .fail(&["code", "outline", "app/latin1.py"])
            .contains("not valid UTF-8")
    );

    let service = sandbox.repo.join("app/service.py");
    let mut source = fs::read_to_string(&service).expect("service is readable");
    source.insert_str(0, "\n\n");
    fs::write(&service, source).expect("service is edited");
    assert_eq!(
        sandbox.run(&["code", "find", "load_config"]),
        "app/service.py:11-12\tfunction load_config\tdef load_config(path):\n"
    );

    fs::remove_file(sandbox.repo.join("scripts/deploy.sh")).expect("script is deleted");
    assert_eq!(sandbox.run(&["code", "find", "deploy"]), "");
    let reindexed = sandbox.run(&["code", "index"]);
    assert!(
        reindexed.contains("0 indexed, 22 unchanged, 0 removed, 1 skipped"),
        "{reindexed}"
    );

    assert_eq!(
        sandbox.run(&["code", "find", "Helpers"]),
        "lib/demo_web/components/core_components.ex:33-39\tmodule \
         DemoWeb.CoreComponents.Helpers\tin DemoWeb.CoreComponents\n"
    );
    let icons = sandbox.run(&["code", "find", "icon"]);
    assert!(
        icons
            .starts_with("lib/demo_web/components/core_components.ex:25-25\tfunction icon_class/1"),
        "{icons}"
    );
    assert!(!icons.contains("\tcomponent "), "{icons}");
    assert_eq!(
        sandbox
            .run(&["code", "find", ".icon", "--kind", "component"])
            .lines()
            .count(),
        2
    );
}

#[cfg(unix)]
#[test]
fn refuses_paths_that_leave_the_checkout() {
    let sandbox = Sandbox::new("paths");
    let outside = sandbox.root.join("outside.py");
    fs::write(&outside, "def secret():\n    pass\n").expect("outside file is written");
    std::os::unix::fs::symlink(&outside, sandbox.repo.join("link.py")).expect("symlink");

    assert!(
        sandbox
            .fail(&["code", "outline", "../outside.py"])
            .contains("`..`")
    );
    assert!(
        sandbox
            .fail(&["code", "outline", outside.to_str().unwrap()])
            .contains("outside the checkout")
    );
    assert!(
        sandbox
            .fail(&["code", "outline", "link.py"])
            .contains("symlinks")
    );

    let vendor = sandbox.repo.join("vendor");
    fs::create_dir_all(&vendor).expect("vendor directory is created");
    fs::write(vendor.join("lib.py"), "def vendored():\n    pass\n").expect("vendor file");
    git(&sandbox.repo, &["add", "vendor"]);
    fs::remove_dir_all(&vendor).expect("vendor directory is removed");
    let outside_dir = sandbox.root.join("outside_dir");
    fs::create_dir_all(&outside_dir).expect("outside directory is created");
    fs::write(outside_dir.join("lib.py"), "def secret_dir():\n    pass\n")
        .expect("outside directory file is written");
    std::os::unix::fs::symlink(&outside_dir, &vendor).expect("directory symlink");

    sandbox.run(&["code", "index"]);
    assert_eq!(sandbox.run(&["code", "find", "secret"]), "");
}

#[test]
fn indexes_each_linked_worktree_separately() {
    let sandbox = Sandbox::new("worktrees");
    git(&sandbox.repo, &["add", "."]);
    git(&sandbox.repo, &["commit", "-q", "-m", "fixtures"]);
    let worktree = sandbox.root.join("feature");
    git(
        &sandbox.repo,
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    fs::write(
        worktree.join("app/feature.py"),
        "def only_in_feature():\n    pass\n",
    )
    .expect("worktree file is written");

    sandbox.run(&["code", "index"]);
    let output = sandbox.gmem(&worktree, &["code", "index"]);
    assert!(output.status.success());

    assert_eq!(sandbox.run(&["code", "find", "only_in_feature"]), "");
    let found = sandbox.gmem(&worktree, &["code", "find", "only_in_feature"]);
    assert_eq!(
        String::from_utf8_lossy(&found.stdout),
        "app/feature.py:1-2\tfunction only_in_feature\tdef only_in_feature():\n"
    );
}

#[test]
fn diff_reports_changed_symbols_between_revisions() {
    let sandbox = Sandbox::new("diff");
    let repo = &sandbox.repo;
    fs::write(
        repo.join("app/tools.py"),
        "def build(flag):\n    tools = [Old()]\n    if flag:\n        from extra import Tool\n    return tools\n",
    )
    .expect("nested import file is written");
    fs::write(
        repo.join("app/indent.py"),
        "def run(flag):\n    if flag:\n        a()\n    b()\n",
    )
    .expect("indentation file is written");
    fs::write(
        repo.join("app/smile.py"),
        "# done :)\ndef two():\n    pass\n",
    )
    .expect("comment file is written");
    fs::write(
        repo.join("app/split.py"),
        "def parts(text):\n    return text.split(\",\")\n",
    )
    .expect("separator file is written");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "base"]);

    let edit = |path: &str, from: &str, to: &str| {
        let source = fs::read_to_string(repo.join(path)).expect("fixture is readable");
        assert!(source.contains(from), "{path}: missing {from:?}");
        fs::write(repo.join(path), source.replacen(from, to, 1)).expect("fixture is edited");
    };
    edit(
        "native/lib.rs",
        "        amount\n    }\n",
        "        amount * 2\n    }\n\n    pub fn refund(amount: u64) -> u64 {\n        amount\n    }\n",
    );
    edit(
        "native/lib.rs",
        "fn price(&self) -> u64;",
        "fn price(&self) -> u32;",
    );
    edit(
        "native/lib.rs",
        "\n    fn discounted(&self) -> u64 {\n        self.price() / 2\n    }\n",
        "",
    );
    edit(
        "lib/demo_web/components/core_components.ex",
        "<button><.icon",
        "<button class=\"primary\"><.icon",
    );
    edit(
        "lib/demo_web/components/core_components.ex",
        "<.icon name=\"hero-x-mark\" />",
        "<.icon name=\"hero-x-mark\" />\n      <.icon name=\"hero-bell\" />",
    );
    edit("web/theme.css", "padding: 1rem;", "padding: 2rem;");
    edit(
        "lib/demo_web/controllers/page_html/home.html.heex",
        "  <p class",
        "  <.button phx-click=\"stop\">Stop</.button>\n  <p class",
    );
    git(repo, &["mv", "app/service.py", "app/billing.py"]);
    edit("app/billing.py", "return amount", "return -amount");
    edit("app/tools.py", "Old()", "New()");
    edit("app/indent.py", "    b()", "        b()");
    edit("app/smile.py", "# done :)", "# done :) twice");
    edit("app/split.py", "\",\"", "\";\"");
    git(repo, &["rm", "-q", "scripts/deploy.sh"]);
    fs::write(
        repo.join("web/refund.ts"),
        "export function refund(): void {}\n",
    )
    .expect("new file is written");
    fs::write(repo.join("README.md"), "# Demo\n").expect("unsupported file is written");
    fs::write(repo.join("web/blob.js"), b"\0binary").expect("binary file is written");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "head"]);

    let output = sandbox.run(&["code", "diff", "HEAD~1"]);
    let (header, output) = output.split_once('\n').expect("diff has a header");
    assert!(header.starts_with("merge base "), "{header}");
    assert_eq!(
        output,
        "app/billing.py\trenamed from app/service.py\n\
         \x20 ~ 5-6\tmethod charge\tdef charge(self, amount):\n\
         app/indent.py\tmodified\n\
         \x20 ~ 1-4\tfunction run\tdef run(flag):\n\
         app/smile.py\tmodified\n\
         \x20 ~ 2-3\tfunction two\tdef two():\n\
         app/split.py\tmodified\n\
         \x20 ~ 1-2\tfunction parts\tdef parts(text):\n\
         app/tools.py\tmodified\n\
         \x20 ~ 1-5\tfunction build\tdef build(flag):\n\
         lib/demo_web/components/core_components.ex\tmodified\n\
         \x20 ~ 8-16\tfunction flash/1\tdef flash(assigns) do\n\
         \x20 ~ 18-24\tfunction button/1\t\
         def button(%{disabled: true} = assigns), do: ~H\"<button disabled><%= @label %></button>\"\n\
         lib/demo_web/controllers/page_html/home.html.heex\tmodified\n\
         \x20 + 7-7\tcomponent .button\t<.button phx-click=\"stop\">Stop</.button>\n\
         native/lib.rs\tmodified\n\
         \x20 ~ 4-6\tfunction charge\tpub fn charge(amount: u64) -> u64\n\
         \x20 + 8-10\tfunction refund\tpub fn refund(amount: u64) -> u64\n\
         \x20 ~ 30-30\tmethod price\tfn price(&self) -> u32\n\
         \x20 - 28-30\tmethod discounted\n\
         scripts/deploy.sh\tdeleted\n\
         \x20 - 4-6\tfunction build\n\
         \x20 - 8-10\tfunction deploy\n\
         \x20 - 14-14\timport ./lib.sh\n\
         \x20 - 15-15\timport ./other.sh\n\
         web/refund.ts\tadded\n\
         \x20 + 1-1\tfunction refund\texport function refund(): void {}\n\
         web/theme.css\tmodified\n\
         \x20 ~ 13-15\tselector .card\n\
         skipped (unsupported file type): README.md\n\
         skipped (binary): web/blob.js\n"
    );
    assert!(
        sandbox
            .fail(&["code", "diff", "no-such-revision"])
            .contains("no-such-revision: unknown revision")
    );
}

#[test]
fn config_can_disable_the_code_tools() {
    let sandbox = Sandbox::new("disabled");
    fs::write(
        sandbox.home.join("config.toml"),
        "[embedding]\nenabled = false\n[code]\nenabled = false\n",
    )
    .expect("config is written");
    assert!(
        sandbox
            .fail(&["code", "index"])
            .contains("code tools are disabled")
    );

    fs::write(
        sandbox.home.join("config.toml"),
        "[embedding]\nenabled = false\n[code]\nmax_files = 1\nindex_threads = 2\n",
    )
    .expect("config is written");
    let output = sandbox.gmem(&sandbox.repo, &["code", "index"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 indexed"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("too many source files"));

    fs::write(
        sandbox.home.join("config.toml"),
        "[embedding]\nenabled = false\n[code]\nindex_threads = 0\n",
    )
    .expect("config is written");
    assert!(
        sandbox
            .fail(&["code", "index"])
            .contains("\"auto\" or a positive integer")
    );
}

#[test]
fn code_commands_print_json_and_page_from_an_explicit_root() {
    let sandbox = Sandbox::new("json");
    let root = sandbox.repo.to_str().expect("repo path is UTF-8");
    let outside = |args: &[&str]| {
        let output = sandbox.gmem(&sandbox.root, args);
        assert!(
            output.status.success(),
            "gmem {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("stdout is JSON")
    };
    let path = "lib/demo_web/components/core_components.ex";

    let found = outside(&["code", "find", "flash", "--root", root, "--format", "json"]);
    assert_eq!(found["hits"][0]["path"], path);
    assert_eq!(found["hits"][0]["symbol"]["name"], "flash/1");

    let page = outside(&[
        "code", "outline", path, "--root", root, "--offset", "1", "--limit", "2", "--format",
        "json",
    ]);
    assert_eq!(page["symbols"].as_array().unwrap().len(), 2);
    assert_eq!(page["next_offset"], 3);
    assert_eq!(page["symbols"][0]["depth"], 1);
    let text = sandbox.gmem(
        &sandbox.root,
        &["code", "outline", path, "--root", root, "--limit", "1"],
    );
    assert!(String::from_utf8_lossy(&text.stdout).contains("next_offset 1 of"));

    let imports = outside(&["code", "imports", path, "--root", root, "--format", "json"]);
    assert_eq!(imports["symbols"][0]["name"], "Phoenix.Component");

    git(&sandbox.repo, &["add", "."]);
    git(&sandbox.repo, &["commit", "-q", "-m", "base"]);
    fs::write(
        sandbox.repo.join("app/extra.py"),
        "def added_symbol():\n    pass\n",
    )
    .expect("new file is written");
    git(&sandbox.repo, &["add", "."]);
    git(&sandbox.repo, &["commit", "-q", "-m", "head"]);
    let diff = outside(&["code", "diff", "HEAD~1", "--root", root, "--format", "json"]);
    assert_eq!(diff["files"][0]["path"], "app/extra.py");
    assert_eq!(diff["files"][0]["symbols"][0]["change"], "added");
}

#[test]
fn code_failures_map_to_exit_codes() {
    let sandbox = Sandbox::new("exit-codes");
    let code = |args: &[&str]| sandbox.gmem(&sandbox.repo, args).status.code();
    assert_eq!(code(&["code", "find", "load_config"]), Some(0));
    assert_eq!(code(&["code", "diff", "no-such-revision"]), Some(1));
    assert_eq!(code(&["code", "outline", "app/missing.py"]), Some(1));
}

#[test]
fn concurrent_refreshes_agree_and_index_each_file_once() {
    const PROCESSES: usize = 8;
    let sandbox = Sandbox::new("concurrent");
    let run_all = |args: &[&str]| -> Vec<Output> {
        std::thread::scope(|scope| {
            let handles = (0..PROCESSES)
                .map(|_| scope.spawn(|| sandbox.gmem(&sandbox.repo, args)))
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("gmem thread finishes"))
                .collect()
        })
    };
    let succeeded = |outputs: Vec<Output>| -> Vec<String> {
        outputs
            .into_iter()
            .map(|output| {
                assert!(
                    output.status.success(),
                    "concurrent gmem failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).expect("stdout is UTF-8")
            })
            .collect()
    };
    let indexed_total = |outputs: Vec<String>| -> u64 {
        outputs
            .iter()
            .map(|stdout| {
                serde_json::from_str::<serde_json::Value>(stdout).expect("stdout is JSON")
                    ["indexed"]
                    .as_u64()
                    .expect("indexed is a number")
            })
            .sum()
    };

    let finds = succeeded(run_all(&["code", "find", "load_config"]));
    assert!(finds.iter().all(|found| found == &finds[0]), "{finds:?}");
    assert_eq!(
        finds[0],
        "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
    );

    let service = sandbox.repo.join("app/service.py");
    for round in 1..=3 {
        let mut source = fs::read_to_string(&service).expect("service is readable");
        source.insert(0, '\n');
        fs::write(&service, source).expect("service is edited");
        let report = succeeded(run_all(&["code", "index", "--format", "json"]));
        assert_eq!(indexed_total(report), 1, "round {round}");
        let finds = succeeded(run_all(&["code", "find", "load_config"]));
        let line = 9 + round;
        let expected = format!(
            "app/service.py:{line}-{}\tfunction load_config\tdef load_config(path):\n",
            line + 1
        );
        assert!(finds.iter().all(|found| found == &expected), "{finds:?}");
        let outlines = succeeded(run_all(&["code", "outline", "app/service.py"]));
        assert!(
            outlines.iter().all(|outline| outline == &outlines[0]),
            "{outlines:?}"
        );
        assert!(outlines[0].contains(&format!("{line}-{}\tfunction load_config", line + 1)));
    }
}

fn index_file(sandbox: &Sandbox) -> PathBuf {
    fs::read_dir(&sandbox.home)
        .expect("home is readable")
        .map(|entry| entry.expect("home entry").path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("code-v") && name.ends_with(".sqlite"))
        })
        .expect("code index exists")
}

#[test]
fn opening_an_index_outside_wal_mode_keeps_its_rows() {
    let sandbox = Sandbox::new("journal-mode");
    sandbox.run(&["code", "find", "load_config"]);
    let database = index_file(&sandbox);
    let connection = rusqlite::Connection::open(&database).expect("index opens");
    let mode: String = connection
        .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
        .expect("journal mode is set");
    assert_eq!(mode, "delete");
    connection
        .execute("INSERT INTO checkouts (root) VALUES ('/marker')", [])
        .expect("marker row is inserted");
    drop(connection);

    sandbox.run(&["code", "find", "load_config"]);
    let connection = rusqlite::Connection::open(&database).expect("index reopens");
    let markers: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM checkouts WHERE root = '/marker'",
            [],
            |row| row.get(0),
        )
        .expect("markers are counted");
    assert_eq!(markers, 1);
}

#[test]
fn concurrent_processes_recover_from_a_corrupt_index() {
    let sandbox = Sandbox::new("corrupt");
    sandbox.run(&["code", "find", "load_config"]);
    let database = index_file(&sandbox);
    for round in 0..8 {
        for suffix in ["-wal", "-shm"] {
            let mut file = database.as_os_str().to_owned();
            file.push(suffix);
            let _ = fs::remove_file(file);
        }
        fs::write(&database, vec![b'x'; 4096]).expect("index is corrupted");
        let outputs = std::thread::scope(|scope| {
            (0..8)
                .map(|_| {
                    scope.spawn(|| sandbox.gmem(&sandbox.repo, &["code", "find", "load_config"]))
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|handle| handle.join().expect("gmem thread finishes"))
                .collect::<Vec<_>>()
        });
        for output in outputs {
            assert!(
                output.status.success(),
                "round {round}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
            );
        }
    }
}

#[test]
fn recovering_a_corrupt_index_discards_its_leftover_wal() {
    let sandbox = Sandbox::new("corrupt-wal");
    sandbox.run(&["code", "find", "load_config"]);
    let database = index_file(&sandbox);
    let connection = rusqlite::Connection::open(&database).expect("index opens");
    connection
        .execute_batch(
            "PRAGMA wal_autocheckpoint = 0;
             INSERT INTO checkouts (root) VALUES ('/marker');",
        )
        .expect("marker row is committed to the WAL");
    let crash = Sandbox::new("corrupt-wal-crash");
    let crashed = crash
        .home
        .join(database.file_name().expect("index has a name"));
    for suffix in ["", "-wal"] {
        let copy = |path: &Path| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        fs::copy(copy(&database), copy(&crashed)).expect("crash image is copied");
    }
    drop(connection);

    fs::write(&crashed, vec![b'x'; 4096]).expect("index is corrupted");
    let output = crash.run(&["code", "find", "load_config"]);
    assert_eq!(
        output,
        "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
    );
    let connection = rusqlite::Connection::open(&crashed).expect("index reopens");
    let markers: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM checkouts WHERE root = '/marker'",
            [],
            |row| row.get(0),
        )
        .expect("markers are counted");
    assert_eq!(markers, 0);
    let check: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity is checked");
    assert_eq!(check, "ok");
}

/// Longer than the index's 5 second busy timeout, so a single wait cannot pass.
#[cfg(unix)]
const HOLD_PAST_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

#[cfg(unix)]
#[test]
fn recovery_waits_for_a_process_still_holding_the_index() {
    let sandbox = Sandbox::new("corrupt-held");
    sandbox.run(&["code", "find", "load_config"]);
    let database = index_file(&sandbox);
    let holder = rusqlite::Connection::open(&database).expect("index opens");
    holder
        .query_row("SELECT COUNT(*) FROM checkouts", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("holder reads the index");
    // Closing any descriptor of the file would drop the holder's locks, so
    // the descriptor that corrupts it is leaked.
    let mut corrupt = fs::OpenOptions::new()
        .write(true)
        .open(&database)
        .expect("index opens for writing");
    corrupt
        .write_all(&[b'x'; 4096])
        .expect("index is corrupted");
    std::mem::forget(corrupt);
    let output = std::thread::scope(|scope| {
        let recovery =
            scope.spawn(|| sandbox.gmem(&sandbox.repo, &["code", "find", "load_config"]));
        std::thread::sleep(HOLD_PAST_BUSY_TIMEOUT);
        drop(holder);
        recovery.join().expect("gmem thread finishes")
    });
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app/service.py:9-10\tfunction load_config\tdef load_config(path):\n"
    );
    assert_eq!(
        sandbox.run(&["code", "find", "load_config"]),
        String::from_utf8_lossy(&output.stdout)
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_recorded_and_leaves_the_index_current() {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = Sandbox::new("unreadable");
    let secret = sandbox.repo.join("app/secret.py");
    fs::write(&secret, "def hidden():\n    pass\n").expect("file is written");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("file is locked");
    if fs::read(&secret).is_ok() {
        return;
    }
    let first = sandbox.run(&["code", "index", "--format", "json"]);
    assert!(first.contains("secret.py"), "{first}");
    let second: serde_json::Value =
        serde_json::from_str(&sandbox.run(&["code", "index", "--format", "json"]))
            .expect("stdout is JSON");
    assert_eq!(second["indexed"], 0);
    assert_eq!(second["failed"], serde_json::json!([]));
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).expect("file is unlocked");
    let third: serde_json::Value =
        serde_json::from_str(&sandbox.run(&["code", "index", "--format", "json"]))
            .expect("stdout is JSON");
    assert_eq!(third["indexed"], 1);
    assert_eq!(
        sandbox.run(&["code", "find", "hidden"]),
        "app/secret.py:1-2\tfunction hidden\tdef hidden():\n"
    );
}
