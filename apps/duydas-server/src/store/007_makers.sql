-- Who made an invite or a channel in the app. Those of the operator's commands have nobody. This
-- must not be set to nobody if users can be deleted one day: such an invite would always hold.
ALTER TABLE invites ADD COLUMN made_by bigint REFERENCES users;
CREATE INDEX ON invites (made_by);
ALTER TABLE channels ADD COLUMN made_by bigint REFERENCES users;
CREATE INDEX ON channels (made_by);
