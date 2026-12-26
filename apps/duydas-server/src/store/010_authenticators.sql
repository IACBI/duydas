-- The second step of signing in: a secret that the user's authenticator app has too.
CREATE TABLE authenticators (
    user_id bigint PRIMARY KEY REFERENCES users,
    secret bytea NOT NULL,
    -- Not before the user has shown a code from the app.
    is_on boolean NOT NULL DEFAULT false,
    -- The step in time of the last code that was taken. No code is taken twice.
    last_step bigint NOT NULL DEFAULT 0,
    -- Wrong codes since the last right one, and when the last of them came.
    wrong integer NOT NULL DEFAULT 0,
    wrong_at timestamptz NOT NULL DEFAULT '-infinity'
);

-- Each lets the user in once without the app.
CREATE TABLE recovery_codes (
    user_id bigint NOT NULL REFERENCES authenticators ON DELETE CASCADE,
    hash bytea NOT NULL,
    PRIMARY KEY (user_id, hash)
);
