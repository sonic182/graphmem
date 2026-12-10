use std::{
    fs,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use graphmem::{
    EntityReference, GraphDirection, Memory,
    application::{
        GraphRequest, ListRequest, MemoryService, RecallRequest, RelateRequest, RememberRequest,
    },
    infrastructure::config::ConfigOverrides,
};

static ENVIRONMENT: Mutex<()> = Mutex::new(());
const GLOBAL: &str = "global";

struct Store {
    service: MemoryService,
    root: PathBuf,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn open() -> Store {
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is valid")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "graphmem-service-test-{}-{nonce}",
        std::process::id()
    ));
    unsafe {
        std::env::set_var("GRAPHMEM_HOME", &root);
        std::env::set_var("GRAPHMEM_EMBEDDINGS", "off");
    }
    let service = MemoryService::open_default(ConfigOverrides::default()).expect("service opens");
    Store { service, root }
}

fn remember(
    service: &mut MemoryService,
    content: &str,
    memory_type: &str,
    importance: f64,
) -> Memory {
    service
        .remember(RememberRequest {
            content: content.to_owned(),
            memory_type: memory_type.to_owned(),
            importance,
            scopes: vec![GLOBAL.to_owned()],
            entities: Vec::new(),
            relations: Vec::new(),
        })
        .expect("memory is stored")
        .memory
}

fn entity(kind: &str, name: &str) -> EntityReference {
    EntityReference {
        kind: kind.to_owned(),
        name: name.to_owned(),
    }
}

fn relate(service: &mut MemoryService, source: (&str, &str), relation: &str, target: (&str, &str)) {
    service
        .relate(RelateRequest {
            source: entity(source.0, source.1),
            relation: relation.to_owned(),
            target: entity(target.0, target.1),
            metadata: None,
        })
        .expect("relation is stored");
}

fn scope_names(scopes: &[graphmem::Scope]) -> Vec<String> {
    scopes.iter().map(|scope| scope.name.clone()).collect()
}

fn global() -> Vec<String> {
    vec![GLOBAL.to_owned()]
}

fn lexical_ids(service: &mut MemoryService, query: &str, memory_type: Option<&str>) -> Vec<i64> {
    service
        .recall(&RecallRequest {
            scopes: global(),
            memory_type: memory_type.map(str::to_owned),
            use_embeddings: false,
            ..RecallRequest::new(query)
        })
        .expect("search runs")
        .results
        .into_iter()
        .map(|result| result.memory.id)
        .collect()
}

#[test]
fn update_revises_a_memory_in_place_and_stats_do_not_mutate() {
    let mut store = open();
    let service = &mut store.service;
    let empty = service.stats().unwrap();
    assert_eq!(
        (empty.memories, empty.scopes, empty.entities, empty.edges),
        (0, 0, 0, 0)
    );

    let memory = remember(service, "deploy from the release branch", "convention", 0.0);
    relate(
        service,
        ("component", "API"),
        "uses",
        ("database", "SQLite"),
    );
    let populated = service.stats().unwrap();
    assert_eq!(
        (
            populated.memories,
            populated.scopes,
            populated.entities,
            populated.edges
        ),
        (1, 1, 2, 1)
    );
    assert_eq!(service.stats().unwrap(), populated);
    assert_eq!(service.list_all().unwrap()[0].access_count, 0);

    let updated = service
        .update(
            memory.id,
            Some("deploy from tags, not the release branch".to_owned()),
            Some("decision".to_owned()),
            None,
            None,
        )
        .unwrap()
        .memory;
    assert_eq!(updated.id, memory.id);
    assert_eq!(updated.content, "deploy from tags, not the release branch");
    assert_eq!(updated.memory_type, "decision");

    let importance_only = service
        .update(memory.id, None, None, Some(0.8), None)
        .unwrap()
        .memory;
    assert_eq!(importance_only.content, updated.content);
    assert_eq!(importance_only.memory_type, "decision");
    assert_eq!(importance_only.importance, 0.8);

    let details = service.show(memory.id, None).unwrap();
    assert_eq!(details.scopes.len(), 1);
    assert_eq!(details.scopes[0].name, GLOBAL);
    assert_eq!(service.stats().unwrap().memories, 1);
    assert!(
        service
            .update(
                memory.id + 999,
                Some("missing".to_owned()),
                None,
                None,
                None
            )
            .is_err()
    );
}

#[test]
fn type_filter_narrows_search_and_list_pages_without_recording_accesses() {
    let mut store = open();
    let service = &mut store.service;
    let decision = remember(service, "release process decision", "decision", 0.5);
    let convention = remember(service, "release process convention", "convention", 0.5);
    let third = remember(service, "release process notes", "decision", 0.5);

    assert_eq!(lexical_ids(service, "release process", None).len(), 3);
    assert_eq!(
        lexical_ids(service, "release process", Some("CONVENTION")),
        [convention.id]
    );
    assert!(lexical_ids(service, "release process", Some("incident")).is_empty());

    let before: Vec<_> = service
        .list_all()
        .unwrap()
        .into_iter()
        .map(|memory| (memory.id, memory.access_count))
        .collect();
    let newest_first = [third.id, convention.id, decision.id];
    let ids = |memories: Vec<Memory>| {
        memories
            .into_iter()
            .map(|memory| memory.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(service.list_page(&global(), None, 10, 0).unwrap()),
        newest_first
    );
    assert_eq!(
        ids(service.list_page(&global(), None, 2, 0).unwrap()),
        newest_first[..2]
    );
    assert_eq!(
        ids(service.list_page(&global(), None, 2, 2).unwrap()),
        newest_first[2..]
    );
    assert_eq!(
        ids(service
            .list_page(&global(), Some("DECISION"), 10, 0)
            .unwrap()),
        [third.id, decision.id]
    );
    let after: Vec<_> = service
        .list_all()
        .unwrap()
        .into_iter()
        .map(|memory| (memory.id, memory.access_count))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn search_boosts_direct_graph_neighbours_but_not_second_hops() {
    let mut store = open();
    let service = &mut store.service;
    relate(
        service,
        ("problem", "outage"),
        "solved_by",
        ("solution", "retry"),
    );
    relate(
        service,
        ("solution", "retry"),
        "requires",
        ("change", "deployment"),
    );
    let direct = remember(service, "incident resolved by retry", "observation", 0.0);
    let second_hop = remember(service, "incident deployment steps", "observation", 1.0);
    let unrelated = remember(service, "incident unrelated notes", "observation", 0.9);

    assert_eq!(
        lexical_ids(service, "incident OR outage", None),
        [direct.id, second_hop.id, unrelated.id]
    );
}

#[test]
fn graph_keeps_alternative_simple_paths() {
    let mut store = open();
    let service = &mut store.service;
    for (source, target) in [
        ("root", "left"),
        ("root", "right"),
        ("left", "target"),
        ("right", "target"),
    ] {
        relate(service, ("node", source), "leads_to", ("node", target));
    }
    let graph = service
        .graph(GraphRequest {
            direction: GraphDirection::Outgoing,
            max_depth: 2,
            ..GraphRequest::new(entity("node", "root"))
        })
        .unwrap();
    let mut via: Vec<_> = graph
        .paths
        .iter()
        .filter(|path| path.hops.len() == 2 && path.hops[1].entity.name == "target")
        .map(|path| path.hops[0].entity.name.clone())
        .collect();
    via.sort();
    assert_eq!(via, ["left", "right"]);
}

#[test]
fn writes_report_what_was_stored_and_reads_return_it_unchanged() {
    let mut store = open();
    let service = &mut store.service;
    let stored = service
        .remember(RememberRequest {
            content: "release from tags".to_owned(),
            memory_type: "decision".to_owned(),
            importance: 0.4,
            scopes: global(),
            entities: Vec::new(),
            relations: Vec::new(),
        })
        .unwrap();
    assert_eq!(scope_names(&stored.scopes), global());
    assert!(stored.warnings.is_empty());

    let shown = service.show(stored.memory.id, None).unwrap();
    assert_eq!(shown.memory, stored.memory);

    let updated = service
        .update(stored.memory.id, None, None, Some(0.9), None)
        .unwrap();
    assert_eq!(updated.scopes, stored.scopes);
    assert_eq!(updated.scopes, shown.scopes);
    assert_eq!(
        service.show(stored.memory.id, None).unwrap().memory,
        updated.memory
    );

    let listed = service
        .list(&ListRequest {
            scopes: global(),
            ..ListRequest::default()
        })
        .unwrap();
    assert_eq!(listed, std::slice::from_ref(&updated.memory));

    let json = serde_json::to_value(&updated).unwrap();
    assert_eq!(json["memory"]["id"], stored.memory.id);
    assert_eq!(json["scopes"][0]["name"], GLOBAL);
    assert_eq!(json["scopes"], serde_json::to_value(&shown.scopes).unwrap());
    let graph_direction = serde_json::to_value(GraphDirection::Outgoing).unwrap();
    assert_eq!(graph_direction, GraphDirection::Outgoing.to_string());
}

#[test]
fn invalid_requests_are_rejected_in_the_application_layer() {
    let mut store = open();
    let service = &mut store.service;
    let entity = entity("node", "root");
    let graph = |max_depth, limit| GraphRequest {
        max_depth,
        limit,
        ..GraphRequest::new(entity.clone())
    };
    assert_eq!(
        service.graph(graph(4, 25)).unwrap_err().to_string(),
        "max_depth must be between 1 and 3"
    );
    assert_eq!(
        service.graph(graph(1, 101)).unwrap_err().to_string(),
        "limit must be between 1 and 100"
    );
    let list = ListRequest {
        limit: 0,
        ..ListRequest::default()
    };
    assert!(service.list(&list).is_err());
    let recall = RecallRequest {
        limit: 101,
        ..RecallRequest::new("anything")
    };
    assert!(service.recall(&recall).is_err());
}

#[test]
fn scope_listing_marks_the_current_scope_and_write_access() {
    let mut store = open();
    let current = store.service.default_scope().to_owned();
    remember(&mut store.service, "global note", "fact", 0.0);
    let foreign = "repo:/nonexistent/foreign/.git";
    graphmem::Database::open(store.service.database_path())
        .unwrap()
        .remember_with_graph("foreign note", "fact", 0.0, &[foreign.to_owned()], &[], &[])
        .unwrap();

    let listing = store.service.scope_listing().unwrap();
    assert_eq!(listing.current_scope, current);
    let flags: Vec<_> = listing
        .scopes
        .iter()
        .map(|scope| (scope.name.as_str(), scope.is_current, scope.writable))
        .collect();
    let mut expected = vec![
        (GLOBAL, current == GLOBAL, true),
        (foreign, false, false),
        (current.as_str(), true, true),
    ];
    expected.sort();
    expected.dedup();
    assert_eq!(flags, expected);
}
