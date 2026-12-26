-- The name of all the channels' logs together. A number in a log means something only with it.
CREATE TABLE logs (
    -- There is one row.
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    id uuid NOT NULL,
    -- Where the database was when it got the name. A restored backup is somewhere else.
    place text NOT NULL
);
