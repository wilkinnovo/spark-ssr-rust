CREATE TABLE IF NOT EXISTS books (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 120),
    author TEXT NOT NULL CHECK(length(trim(author)) BETWEEN 1 AND 120),
    finished INTEGER NOT NULL DEFAULT 0 CHECK(finished IN (0, 1))
);

INSERT OR IGNORE INTO books (id, title, author, finished)
VALUES
    (1, 'The Little Prince', 'Antoine de Saint-Exupéry', 1),
    (2, 'The Hobbit', 'J. R. R. Tolkien', 0);

CREATE TABLE IF NOT EXISTS shelf_events (
    id INTEGER PRIMARY KEY,
    event TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
