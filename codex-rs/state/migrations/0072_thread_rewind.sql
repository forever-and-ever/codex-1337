CREATE TABLE thread_rewind_catalogs (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    pending_json TEXT,
    watch_offset INTEGER CHECK (watch_offset >= 0)
);

CREATE TABLE thread_rewind_branches (
    thread_id TEXT NOT NULL REFERENCES thread_rewind_catalogs(thread_id) ON DELETE CASCADE,
    rollout_id TEXT NOT NULL,
    rollout_path TEXT NOT NULL,
    history_base_json TEXT,
    fork_json TEXT,
    creation INTEGER NOT NULL CHECK (creation >= 0),
    last_used INTEGER NOT NULL,
    CHECK ((creation = 0) = (fork_json IS NULL)),
    PRIMARY KEY (thread_id, rollout_id),
    UNIQUE (thread_id, creation),
    UNIQUE (rollout_id)
);
