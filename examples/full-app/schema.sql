CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    -- so Ada@example.com and ada@example.com are one account, at sign up and at login
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    full_name TEXT NOT NULL,
    password_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    owner_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    description TEXT
);

CREATE INDEX IF NOT EXISTS items_by_owner ON items (owner_id);

-- for the sweep of expired sessions at each login
CREATE INDEX IF NOT EXISTS sessions_by_expiry ON sessions (expires_at);
