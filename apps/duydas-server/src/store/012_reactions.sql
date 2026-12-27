-- Who put which emoji under a message. They go when the message is deleted.
CREATE TABLE reactions (
    channel_id bigint NOT NULL,
    message bigint NOT NULL,
    emoji text NOT NULL,
    user_id bigint NOT NULL REFERENCES users,
    PRIMARY KEY (channel_id, message, emoji, user_id),
    FOREIGN KEY (channel_id, message) REFERENCES messages (channel_id, sequence)
);

-- What an event of the kind 3 is about, in the same channel. How it is now is in the table above.
CREATE TABLE reaction_events (
    channel_id bigint NOT NULL,
    sequence bigint NOT NULL,
    message bigint NOT NULL,
    emoji text NOT NULL,
    user_id bigint NOT NULL,
    PRIMARY KEY (channel_id, sequence),
    FOREIGN KEY (channel_id, sequence) REFERENCES events
);
