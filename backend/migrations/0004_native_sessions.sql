ALTER TABLE login_attempts ADD COLUMN native_challenge text;
ALTER TABLE login_attempts ADD COLUMN native_state text;

CREATE TABLE native_login_codes (
    code_hash bytea PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    challenge text NOT NULL,
    expires_at timestamptz NOT NULL
);

CREATE TABLE native_sessions (
    token_hash bytea PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
