CREATE TABLE accounts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider text NOT NULL,
    issuer text NOT NULL,
    subject text NOT NULL,
    UNIQUE (provider, issuer, subject)
);

CREATE TABLE account_workspaces (
    account_id bigint PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    document jsonb NOT NULL DEFAULT '{"tasks":[],"lists":[],"groups":[]}'
);

ALTER TABLE workspace ADD COLUMN claimed_by bigint REFERENCES accounts(id);

CREATE TABLE login_attempts (
    state_hash bytea PRIMARY KEY,
    provider text NOT NULL,
    nonce text NOT NULL,
    verifier text,
    expires_at timestamptz NOT NULL
);
CREATE INDEX login_attempt_expiry ON login_attempts (expires_at);

CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
CREATE INDEX session_expiry ON sessions (expires_at);
