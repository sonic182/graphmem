CREATE TABLE recall_events_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('search', 'inspect')),
    source TEXT NOT NULL CHECK (source IN ('cli', 'mcp', 'agent')),
    query TEXT,
    scopes TEXT NOT NULL,
    requested_limit INTEGER,
    returned INTEGER NOT NULL CHECK (returned >= 0)
);
INSERT INTO recall_events_new (id, at, kind, source, query, scopes, requested_limit, returned)
SELECT id, at, kind, source, query, scopes, requested_limit, returned FROM recall_events;
CREATE TABLE recall_results_new (
    event_id INTEGER NOT NULL REFERENCES recall_events_new(id) ON DELETE CASCADE,
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    score REAL,
    PRIMARY KEY (event_id, memory_id)
);
INSERT INTO recall_results_new (event_id, memory_id, position, score)
SELECT event_id, memory_id, position, score FROM recall_results;
DROP TABLE recall_results;
DROP TABLE recall_events;
ALTER TABLE recall_events_new RENAME TO recall_events;
ALTER TABLE recall_results_new RENAME TO recall_results;
CREATE INDEX idx_recall_events_at ON recall_events(at);
CREATE INDEX idx_recall_results_memory_id ON recall_results(memory_id);
