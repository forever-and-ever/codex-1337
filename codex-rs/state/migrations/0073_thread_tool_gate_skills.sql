CREATE TABLE thread_tool_gate_threads (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    parent_thread_id TEXT REFERENCES thread_tool_gate_threads(thread_id) ON DELETE SET NULL,
    CHECK (parent_thread_id IS NULL OR parent_thread_id <> thread_id)
) WITHOUT ROWID;

CREATE INDEX idx_thread_tool_gate_parent ON thread_tool_gate_threads(parent_thread_id);

CREATE TABLE thread_tool_gate_skills (
    thread_id TEXT NOT NULL REFERENCES thread_tool_gate_threads(thread_id) ON DELETE CASCADE,
    skill TEXT NOT NULL,
    PRIMARY KEY (thread_id, skill)
) WITHOUT ROWID;
