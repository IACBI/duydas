CREATE TABLE users (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE channels (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- The number of the last entry in the channel's log.
    last_sequence bigint NOT NULL DEFAULT 0
);

CREATE TABLE channel_members (
    channel_id bigint NOT NULL REFERENCES channels,
    user_id bigint NOT NULL REFERENCES users,
    PRIMARY KEY (channel_id, user_id)
);
CREATE INDEX ON channel_members (user_id);

-- The log of each channel, numbered from 1 without gaps. What an entry is about is in a table of
-- its own, so that what is deleted there is not still here.
CREATE TABLE events (
    channel_id bigint NOT NULL REFERENCES channels,
    sequence bigint NOT NULL,
    kind smallint NOT NULL,
    PRIMARY KEY (channel_id, sequence)
);

-- A message has the number of the event that made it.
CREATE TABLE messages (
    channel_id bigint NOT NULL,
    sequence bigint NOT NULL,
    author_id bigint NOT NULL REFERENCES users,
    send_id uuid NOT NULL,
    created_at timestamptz NOT NULL,
    content text NOT NULL,
    PRIMARY KEY (channel_id, sequence),
    FOREIGN KEY (channel_id, sequence) REFERENCES events,
    UNIQUE (author_id, send_id)
);
