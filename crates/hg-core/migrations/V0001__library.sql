-- The library: documents, the passages they are cut into, meetings, and the indexes that
-- search them. Times are milliseconds since 1970, except chunks.expires_at (seconds).

-- ---------------------------------------------------------------- documents

CREATE TABLE documents (
    document_id        TEXT PRIMARY KEY NOT NULL,
    text               TEXT NOT NULL DEFAULT '',     -- everything read from it; '' for a bare picture
    location           TEXT NOT NULL,                -- path, URI or title: where a citation points
    kind               INTEGER NOT NULL CHECK (kind BETWEEN 0 AND 255),  -- SourceType as u8
    dated_at           INTEGER NOT NULL,
    name               TEXT,
    picture            BLOB,                         -- only for a picture that has no file
    mime_type          TEXT,
    owner              TEXT NOT NULL DEFAULT 'local_user',
    content_hash       TEXT NOT NULL,                -- sha256 of the bytes it was read from
    embedding_model_id TEXT NOT NULL DEFAULT '',     -- '<provider>/<model>@<dims>'
    indexed_at         INTEGER NOT NULL DEFAULT 0
);

-- Holds every column of the list of documents, so that listing never reads their text.
CREATE INDEX documents_listing ON documents
    (indexed_at DESC, document_id, name, location, kind, mime_type);

CREATE TABLE chunks (
    chunk_id           INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id        TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    ordinal            INTEGER NOT NULL CHECK (ordinal >= 0),
    text               TEXT NOT NULL,
    embedding          BLOB NOT NULL                 -- raw little-endian f32
                       CHECK (typeof(embedding) = 'blob' AND length(embedding) > 0 AND length(embedding) % 4 = 0),
    kind               TEXT NOT NULL DEFAULT 'text', -- 'text', 'image:<vision tokens>' or 'audio'
    metadata           TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata)),
    expires_at         INTEGER,                      -- seconds since 1970; NULL stays
    embedding_model_id TEXT NOT NULL,
    UNIQUE (document_id, ordinal)
);
CREATE INDEX chunks_expires_at ON chunks (expires_at);
CREATE INDEX chunks_embedding_model_id ON chunks (embedding_model_id);

-- How a document was cut and embedded, to tell whether that has to be done again.
CREATE TABLE doc_state (
    document_id          TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    rag_engine           TEXT NOT NULL,
    content_hash         TEXT NOT NULL,
    embedding_model_id   TEXT NOT NULL,
    format_version       INTEGER NOT NULL,
    max_tokens_per_chunk INTEGER NOT NULL DEFAULT 480 CHECK (max_tokens_per_chunk > 0),
    chunk_overlap        INTEGER NOT NULL DEFAULT 5,
    chunker              TEXT,                       -- what the limit counted; NULL is unknown
    PRIMARY KEY (document_id, rag_engine),
    CHECK (chunk_overlap >= 0 AND chunk_overlap < max_tokens_per_chunk)
);

CREATE TABLE translations (
    document_id      TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    language         TEXT NOT NULL CHECK (length(trim(language)) > 0),  -- BCP 47, e.g. 'pt-BR'
    text             TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,                  -- sha256 of the documents.text it was made from
    model_id         TEXT NOT NULL,                  -- '<provider>/<model>' that wrote it
    created_at       INTEGER NOT NULL,
    PRIMARY KEY (document_id, language)
);

-- ---------------------------------------------------------------- files

CREATE TABLE file_locations (
    uri          TEXT PRIMARY KEY NOT NULL,          -- canonical
    document_id  TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    content_hash TEXT NOT NULL,                      -- '' has the file read again
    indexed_at   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX file_locations_document_id ON file_locations (document_id);

CREATE TABLE watched_folders (
    path     TEXT PRIMARY KEY NOT NULL,              -- canonical; none is inside another
    added_at INTEGER NOT NULL
);

-- What a file in a watched folder looked like when it was last read.
CREATE TABLE file_stamps (
    uri         TEXT PRIMARY KEY NOT NULL,           -- as in file_locations
    size_bytes  INTEGER NOT NULL,
    modified_ns INTEGER NOT NULL,                    -- nanoseconds since 1970, taken before reading
    reader      TEXT NOT NULL,                       -- the settings that decide what reading gives
    outcome     TEXT NOT NULL CHECK (outcome IN ('indexed', 'unreadable', 'removed'))
);

CREATE TABLE ignored (
    rule     TEXT PRIMARY KEY NOT NULL,              -- a canonical path, or a pattern as in gitignore
    -- Not told from the text: a folder can be called `[2024]`.
    kind     TEXT NOT NULL CHECK (kind IN ('path', 'pattern')),
    added_at INTEGER NOT NULL
);

CREATE TABLE kv (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL CHECK (json_valid(value))
);

-- ---------------------------------------------------------------- meetings

CREATE TABLE meetings (
    meeting_id TEXT PRIMARY KEY NOT NULL,
    name       TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    ended_at   INTEGER CHECK (ended_at >= started_at),  -- NULL while it is recorded
    attendees  TEXT NOT NULL DEFAULT '[]'
               CHECK (json_valid(attendees) AND json_type(attendees) = 'array')
);

-- One stretch of speech. Its times count from the start of the meeting.
CREATE TABLE segments (
    id         INTEGER PRIMARY KEY,
    meeting_id TEXT NOT NULL REFERENCES meetings ON DELETE CASCADE,
    channel    TEXT NOT NULL CHECK (channel IN ('Microphone', 'Remote')),
    start_ms   INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms     INTEGER NOT NULL CHECK (end_ms >= start_ms),
    text       TEXT NOT NULL,
    speaker    TEXT NOT NULL,
    confidence REAL CHECK (confidence BETWEEN 0 AND 1)
);
CREATE INDEX segments_meeting_start ON segments (meeting_id, start_ms);

-- The segments of a meeting as one text, rewritten with every new segment.
CREATE TABLE meeting_texts (
    meeting_id TEXT NOT NULL REFERENCES meetings ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    text       TEXT NOT NULL,
    PRIMARY KEY (meeting_id, started_at)
);

CREATE TABLE meeting_files (
    meeting_id  TEXT NOT NULL REFERENCES meetings ON DELETE CASCADE,
    document_id TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    PRIMARY KEY (meeting_id, document_id)
);
CREATE INDEX meeting_files_document_id ON meeting_files (document_id);

-- `draft` is what someone typed, `finished` what a model made of it. The later of
-- edited_at and finished_at tells which of the two is current. Notes outlive their meeting.
CREATE TABLE meeting_notes (
    id          TEXT PRIMARY KEY NOT NULL,
    meeting_id  TEXT REFERENCES meetings ON DELETE SET NULL,
    heading     TEXT NOT NULL,
    draft       TEXT NOT NULL,
    finished    TEXT,
    style       TEXT CHECK (style IN ('short', 'normal', 'detailed')),
    created_at  INTEGER NOT NULL,
    edited_at   INTEGER,
    finished_at INTEGER
);
CREATE INDEX meeting_notes_meeting_id ON meeting_notes (meeting_id);

CREATE TABLE meeting_answers (
    meeting_id TEXT NOT NULL REFERENCES meetings ON DELETE CASCADE,
    asked_at   INTEGER NOT NULL,
    question   TEXT NOT NULL,
    answer     TEXT NOT NULL,
    PRIMARY KEY (meeting_id, asked_at, question)
);

CREATE TABLE speaker_profiles (
    id                 TEXT PRIMARY KEY NOT NULL,
    name               TEXT NOT NULL,
    -- 0 while `name` is a made-up nickname.
    named              INTEGER NOT NULL DEFAULT 0 CHECK (named IN (0, 1)),
    consent            INTEGER NOT NULL DEFAULT 0 CHECK (consent IN (0, 1)),
    embedding_model_id TEXT NOT NULL CHECK (embedding_model_id GLOB '?*/?*@256'),
    centroid           BLOB,                         -- the voice; never kept without consent
    CHECK ((consent = 0 AND centroid IS NULL) OR
           (consent = 1 AND typeof(centroid) = 'blob' AND length(centroid) = 1024))
);

CREATE TABLE meeting_speakers (
    meeting_id TEXT NOT NULL REFERENCES meetings ON DELETE CASCADE,
    speaker    TEXT NOT NULL,                        -- as in segments.speaker: 'You', 'Speaker 1'
    profile_id TEXT REFERENCES speaker_profiles ON DELETE SET NULL,
    talk_ms    INTEGER NOT NULL CHECK (talk_ms >= 0),
    PRIMARY KEY (meeting_id, speaker)
);
CREATE INDEX meeting_speakers_profile_id ON meeting_speakers (profile_id);

-- ---------------------------------------------------------------- map of documents
-- Made anew as a whole by `hgem map`.

CREATE TABLE map_topics (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    x    REAL NOT NULL,                              -- the middle of its documents
    y    REAL NOT NULL,
    z    REAL NOT NULL,
    size INTEGER NOT NULL CHECK (size > 0)           -- how many documents it has
);

CREATE TABLE map_points (
    document_id TEXT PRIMARY KEY NOT NULL REFERENCES documents ON DELETE CASCADE,
    vector      BLOB NOT NULL
                CHECK (typeof(vector) = 'blob' AND length(vector) > 0 AND length(vector) % 4 = 0),
    x           REAL NOT NULL,
    y           REAL NOT NULL,
    z           REAL NOT NULL,
    topic_id    INTEGER NOT NULL REFERENCES map_topics ON DELETE CASCADE
);
CREATE INDEX map_points_topic_id ON map_points (topic_id);

-- Two documents that are alike. Each pair is stored once.
CREATE TABLE map_links (
    a      TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    b      TEXT NOT NULL REFERENCES documents ON DELETE CASCADE,
    cosine REAL NOT NULL,
    PRIMARY KEY (a, b),
    CHECK (a < b)
);
CREATE INDEX map_links_b ON map_links (b);

-- ---------------------------------------------------------------- words of documents
-- Reads the text from `documents`, so that it is stored once.

CREATE VIRTUAL TABLE fts USING fts5 (
    text,
    document_id UNINDEXED,
    content = 'documents',
    content_rowid = 'rowid',
    tokenize = 'unicode61'
);

CREATE TRIGGER documents_fts_insert AFTER INSERT ON documents BEGIN
    INSERT INTO fts (rowid, document_id, text) VALUES (new.rowid, new.document_id, new.text);
END;
CREATE TRIGGER documents_fts_delete AFTER DELETE ON documents BEGIN
    INSERT INTO fts (fts, rowid, document_id, text)
    VALUES ('delete', old.rowid, old.document_id, old.text);
END;
CREATE TRIGGER documents_fts_update AFTER UPDATE OF text, document_id ON documents BEGIN
    INSERT INTO fts (fts, rowid, document_id, text)
    VALUES ('delete', old.rowid, old.document_id, old.text);
    INSERT INTO fts (rowid, document_id, text) VALUES (new.rowid, new.document_id, new.text);
END;

-- ---------------------------------------------------------------- words of everything
-- One index over documents, segments, meeting texts and notes. `everything_rows` gives each
-- of them a number that VACUUM does not change; the view finds the text for it.

CREATE TABLE everything_rows (
    id      INTEGER PRIMARY KEY,
    kind    TEXT NOT NULL CHECK (kind IN ('document', 'segment', 'transcript', 'note')),
    item_id TEXT NOT NULL,
    at      INTEGER NOT NULL DEFAULT 0,              -- meeting_texts.started_at, else 0
    UNIQUE (kind, item_id, at)
);

CREATE VIEW everything_text (id, text) AS
    SELECT r.id, d.text
    FROM everything_rows r JOIN documents d ON d.document_id = r.item_id
    WHERE r.kind = 'document'
    UNION ALL
    SELECT r.id, s.text
    FROM everything_rows r JOIN segments s ON s.id = r.item_id
    WHERE r.kind = 'segment'
    UNION ALL
    SELECT r.id, t.text
    FROM everything_rows r JOIN meeting_texts t ON t.meeting_id = r.item_id AND t.started_at = r.at
    WHERE r.kind = 'transcript'
    UNION ALL
    SELECT r.id, n.heading || char(10) || n.draft || char(10) || coalesce(n.finished, '')
    FROM everything_rows r JOIN meeting_notes n ON n.id = r.item_id
    WHERE r.kind = 'note';

CREATE VIRTUAL TABLE everything_fts USING fts5 (
    text, content = 'everything_text', content_rowid = 'id', tokenize = 'unicode61'
);

CREATE TRIGGER everything_index AFTER INSERT ON everything_rows BEGIN
    INSERT INTO everything_fts (rowid, text) SELECT id, text FROM everything_text WHERE id = new.id;
END;

-- FTS5 forgets a row only when it is given the text the row had. So the triggers below pass
-- the old text on before they drop the number.
CREATE TRIGGER everything_document_insert AFTER INSERT ON documents BEGIN
    INSERT INTO everything_rows (kind, item_id) VALUES ('document', new.document_id);
END;
CREATE TRIGGER everything_document_delete AFTER DELETE ON documents BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows WHERE kind = 'document' AND item_id = old.document_id;
    DELETE FROM everything_rows WHERE kind = 'document' AND item_id = old.document_id;
END;
CREATE TRIGGER everything_document_update AFTER UPDATE OF document_id, text ON documents BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows WHERE kind = 'document' AND item_id = old.document_id;
    DELETE FROM everything_rows WHERE kind = 'document' AND item_id = old.document_id;
    INSERT INTO everything_rows (kind, item_id) VALUES ('document', new.document_id);
END;

-- The CAST lets SQLite look a segment up in the index of everything_rows. Without it, a
-- number is compared with text and every row is read.
CREATE TRIGGER everything_segment_insert AFTER INSERT ON segments BEGIN
    INSERT INTO everything_rows (kind, item_id) VALUES ('segment', new.id);
END;
CREATE TRIGGER everything_segment_delete AFTER DELETE ON segments BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows WHERE kind = 'segment' AND item_id = CAST(old.id AS TEXT);
    DELETE FROM everything_rows WHERE kind = 'segment' AND item_id = CAST(old.id AS TEXT);
END;
CREATE TRIGGER everything_segment_update AFTER UPDATE OF id, text ON segments BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows WHERE kind = 'segment' AND item_id = CAST(old.id AS TEXT);
    DELETE FROM everything_rows WHERE kind = 'segment' AND item_id = CAST(old.id AS TEXT);
    INSERT INTO everything_rows (kind, item_id) VALUES ('segment', new.id);
END;

CREATE TRIGGER everything_transcript_insert AFTER INSERT ON meeting_texts BEGIN
    INSERT INTO everything_rows (kind, item_id, at)
    VALUES ('transcript', new.meeting_id, new.started_at);
END;
CREATE TRIGGER everything_transcript_delete AFTER DELETE ON meeting_texts BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows
    WHERE kind = 'transcript' AND item_id = old.meeting_id AND at = old.started_at;
    DELETE FROM everything_rows
    WHERE kind = 'transcript' AND item_id = old.meeting_id AND at = old.started_at;
END;
CREATE TRIGGER everything_transcript_update
AFTER UPDATE OF meeting_id, started_at, text ON meeting_texts BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id, old.text
    FROM everything_rows
    WHERE kind = 'transcript' AND item_id = old.meeting_id AND at = old.started_at;
    DELETE FROM everything_rows
    WHERE kind = 'transcript' AND item_id = old.meeting_id AND at = old.started_at;
    INSERT INTO everything_rows (kind, item_id, at)
    VALUES ('transcript', new.meeting_id, new.started_at);
END;

CREATE TRIGGER everything_note_insert AFTER INSERT ON meeting_notes BEGIN
    INSERT INTO everything_rows (kind, item_id) VALUES ('note', new.id);
END;
CREATE TRIGGER everything_note_delete AFTER DELETE ON meeting_notes BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id,
           old.heading || char(10) || old.draft || char(10) || coalesce(old.finished, '')
    FROM everything_rows WHERE kind = 'note' AND item_id = old.id;
    DELETE FROM everything_rows WHERE kind = 'note' AND item_id = old.id;
END;
CREATE TRIGGER everything_note_update
AFTER UPDATE OF id, heading, draft, finished ON meeting_notes BEGIN
    INSERT INTO everything_fts (everything_fts, rowid, text)
    SELECT 'delete', id,
           old.heading || char(10) || old.draft || char(10) || coalesce(old.finished, '')
    FROM everything_rows WHERE kind = 'note' AND item_id = old.id;
    DELETE FROM everything_rows WHERE kind = 'note' AND item_id = old.id;
    INSERT INTO everything_rows (kind, item_id) VALUES ('note', new.id);
END;
