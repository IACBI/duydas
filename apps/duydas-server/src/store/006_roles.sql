-- What users may do. The bits of `permissions` are those of duydas-core.
CREATE TABLE roles (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL UNIQUE,
    permissions bigint NOT NULL,
    -- One role is everyone's, and nobody has a row for it.
    is_everyone boolean NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX ON roles (is_everyone) WHERE is_everyone;

CREATE TABLE user_roles (
    user_id bigint NOT NULL REFERENCES users,
    role_id bigint NOT NULL REFERENCES roles ON DELETE CASCADE,
    PRIMARY KEY (user_id, role_id)
);
CREATE INDEX ON user_roles (role_id);

-- As it was before there were roles: whoever is in a channel may write there.
INSERT INTO roles (name, permissions, is_everyone) VALUES ('everyone', 2, true);
