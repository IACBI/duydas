-- A banned user cannot sign in, and has nothing that lets them do or see anything. Nobody is named
-- if it was the operator.
ALTER TABLE users
    ADD COLUMN banned_at timestamptz,
    ADD COLUMN banned_by bigint REFERENCES users,
    ADD CHECK (banned_at IS NOT NULL OR banned_by IS NULL);
CREATE INDEX ON users (banned_at) WHERE banned_at IS NOT NULL;

-- What someone did to someone else, and to whom. The numbers of `act` are those of the protocol.
CREATE TABLE moderation (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at timestamptz NOT NULL DEFAULT clock_timestamp(),
    done_by bigint REFERENCES users,
    act integer NOT NULL,
    user_id bigint NOT NULL REFERENCES users,
    channel_id bigint REFERENCES channels,
    message bigint,
    -- By its name, as it may be removed or called something else later.
    role text
);
CREATE INDEX ON moderation (at);
