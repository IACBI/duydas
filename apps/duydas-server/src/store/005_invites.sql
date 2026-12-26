-- Whoever has the code of one may make an account. Of the code there is only the hash.
CREATE TABLE invites (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    until timestamptz NOT NULL,
    uses_left integer NOT NULL CHECK (uses_left >= 0)
);

-- The channels that the new user is in at once.
CREATE TABLE invite_channels (
    invite_id bigint NOT NULL REFERENCES invites ON DELETE CASCADE,
    channel_id bigint NOT NULL REFERENCES channels,
    PRIMARY KEY (invite_id, channel_id)
);
