-- The message in the same channel that this one answers. It is there for ever, as a deleted message
-- keeps its row. A deleted message does not say any more what it answered.
ALTER TABLE messages
    ADD COLUMN reply_to bigint,
    ADD CHECK (reply_to < sequence),
    ADD CHECK (content IS NOT NULL OR reply_to IS NULL),
    ADD FOREIGN KEY (channel_id, reply_to) REFERENCES messages (channel_id, sequence);
