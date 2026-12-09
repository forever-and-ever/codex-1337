CREATE TABLE thread_pin_boards (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision > 0),
    pins_json TEXT NOT NULL
) WITHOUT ROWID;
