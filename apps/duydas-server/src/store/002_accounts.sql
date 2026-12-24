-- No release could make a user before this.
ALTER TABLE users
    ADD name text NOT NULL UNIQUE,
    -- What Argon2id made of it, with the salt and the cost.
    ADD password text NOT NULL;

-- One for each sign-in. Of the tokens there are only the hashes.
CREATE TABLE sessions (
    id uuid PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users,
    device text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    access_hash bytea NOT NULL,
    access_until timestamptz NOT NULL,
    refresh_hash bytea NOT NULL,
    refresh_until timestamptz NOT NULL
);
CREATE INDEX ON sessions (user_id);
