-- The words of each message and of the names of its files, as the server folds them, to search in.
-- They go together with the text. The server fills in those of messages from before.
ALTER TABLE messages
    ADD COLUMN words tsvector,
    ADD CHECK (content IS NOT NULL OR words IS NULL);
-- New messages go into the index at once. Otherwise they would gather beside it, and now and then
-- somebody who sends one would wait until all of those are put in.
CREATE INDEX ON messages USING gin (words) WITH (fastupdate = off);
-- What many messages have is found sooner by going back from the newest one.
CREATE INDEX ON messages (created_at, channel_id, sequence);
CREATE INDEX ON messages (created_at) WHERE words IS NULL AND content IS NOT NULL;
