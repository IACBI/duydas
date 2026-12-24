-- Whose channels or sessions something else than the running server changed. The server looks at
-- them again, and takes the row away if the count is still the same.
CREATE TABLE changed_users (
    user_id bigint PRIMARY KEY REFERENCES users,
    changes bigint NOT NULL DEFAULT 1
);
