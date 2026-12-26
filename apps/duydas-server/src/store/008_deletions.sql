-- A deleted message keeps its row without the text. Otherwise its author's app could send it once
-- more after a lost answer, and it would be back. That there is no text is what says that it is
-- deleted, and not the time: about a column that it does not know yet, as after a restored backup,
-- the database assumes that hardly anything in it is NULL. If the messages to be found were those
-- without a time, it would read the whole channel for each page.
ALTER TABLE messages
    ALTER COLUMN content DROP NOT NULL,
    ADD COLUMN deleted_at timestamptz,
    ADD COLUMN deleted_by bigint REFERENCES users,
    ADD CHECK ((deleted_at IS NULL) = (deleted_by IS NULL)),
    ADD CHECK ((content IS NULL) = (deleted_at IS NOT NULL));

-- Which message an event of the kind 2 is about, in the same channel.
CREATE TABLE deletions (
    channel_id bigint NOT NULL,
    sequence bigint NOT NULL,
    message bigint NOT NULL,
    PRIMARY KEY (channel_id, sequence),
    FOREIGN KEY (channel_id, sequence) REFERENCES events
);
