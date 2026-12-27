-- Files that users send. One is uploaded first, piece by piece, and is in a message then.
CREATE TABLE files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users,
    -- What its app called it, to find it again after a lost answer.
    upload_id uuid NOT NULL,
    name text NOT NULL,
    bytes bigint NOT NULL CHECK (bytes >= 0),
    -- How many of its pieces are there. They come in order.
    pieces bigint NOT NULL DEFAULT 0,
    -- How much of the room it takes.
    room bigint NOT NULL,
    -- When the last piece came.
    changed_at timestamptz NOT NULL DEFAULT now(),
    -- The message that it is in, and which of its files it is.
    channel_id bigint,
    message bigint,
    place bigint,
    -- Nobody gets it any more, and it is about to be deleted.
    is_gone boolean NOT NULL DEFAULT false,
    UNIQUE (user_id, upload_id),
    UNIQUE (channel_id, message, place),
    FOREIGN KEY (channel_id, message) REFERENCES messages (channel_id, sequence),
    CHECK ((channel_id IS NULL) = (message IS NULL) AND (message IS NULL) = (place IS NULL)),
    CHECK (NOT is_gone OR message IS NULL)
);
-- Each of these has only a few rows at a time, and is asked often.
CREATE INDEX ON files (user_id) WHERE message IS NULL AND NOT is_gone;
CREATE INDEX ON files (id) WHERE is_gone;

-- The room of all files together, so that nobody has to add it up. Whoever begins an upload locks
-- it.
CREATE TABLE file_room (
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    taken bigint NOT NULL
);
INSERT INTO file_room (taken) VALUES (0);

CREATE TABLE file_pieces (
    file_id bigint NOT NULL REFERENCES files,
    number bigint NOT NULL,
    content bytea NOT NULL,
    PRIMARY KEY (file_id, number)
);
-- Pictures and archives do not get smaller, and trying takes time.
ALTER TABLE file_pieces ALTER COLUMN content SET STORAGE EXTERNAL;

-- Whoever may write to all may send files, until someone decides otherwise.
UPDATE roles SET permissions = permissions | 1024 WHERE is_everyone AND permissions & 2 <> 0;
