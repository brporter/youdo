CREATE TABLE account_deletions (
    id text PRIMARY KEY,
    account_id bigint REFERENCES accounts(id) ON DELETE SET NULL,
    claim_hash bytea NOT NULL,
    expires_at timestamptz NOT NULL,
    completed boolean NOT NULL DEFAULT false,
    apple_revoked boolean
);

CREATE INDEX account_deletions_expiry ON account_deletions(expires_at);
CREATE INDEX account_deletions_account ON account_deletions(account_id);

ALTER TABLE login_attempts ADD COLUMN deletion_id text;
