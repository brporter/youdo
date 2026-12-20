-- Keep the original account key for older builds during the rollout.
CREATE TABLE account_identities (
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    provider text NOT NULL,
    issuer text NOT NULL,
    subject text NOT NULL,
    email text,
    verified boolean NOT NULL DEFAULT false,
    PRIMARY KEY(provider, issuer, subject),
    UNIQUE(account_id, provider)
);

INSERT INTO account_identities(account_id,provider,issuer,subject)
SELECT id,provider,issuer,subject FROM accounts;

CREATE FUNCTION register_first_identity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO account_identities(account_id,provider,issuer,subject)
    VALUES(NEW.id,NEW.provider,NEW.issuer,NEW.subject);
    RETURN NEW;
END $$;
CREATE TRIGGER first_identity AFTER INSERT ON accounts
FOR EACH ROW EXECUTE FUNCTION register_first_identity();

ALTER TABLE sessions ADD COLUMN provider text;
ALTER TABLE native_sessions ADD COLUMN provider text;
ALTER TABLE native_login_codes ADD COLUMN provider text;

CREATE TABLE identity_links (
    id text PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    session_hash bytea NOT NULL,
    current_provider text NOT NULL,
    target text NOT NULL,
    started boolean NOT NULL DEFAULT false,
    confirmed boolean NOT NULL DEFAULT false,
    issuer text,
    subject text,
    email text,
    verified boolean,
    expires_at timestamptz NOT NULL DEFAULT now()+interval '10 minutes'
);
CREATE INDEX identity_links_expiry ON identity_links(expires_at);
ALTER TABLE login_attempts ADD COLUMN link_id text REFERENCES identity_links ON DELETE CASCADE;

ALTER TABLE sync_deployment ADD COLUMN account_merges boolean NOT NULL DEFAULT true;

-- Recheck the entire preview under locks, including pending invitations.
CREATE FUNCTION link_snapshot(ids bigint[]) RETURNS jsonb LANGUAGE plpgsql AS $$
DECLARE
    result jsonb;
BEGIN
    PERFORM id FROM accounts WHERE id=ANY(ids) ORDER BY id FOR UPDATE;
    IF (cardinality(ids)>1 AND NOT (SELECT account_merges FROM sync_deployment WHERE singleton))
        OR EXISTS(SELECT FROM accounts WHERE id=ANY(ids) AND admin)
        OR EXISTS(SELECT FROM account_deletions WHERE account_id=ANY(ids) AND expires_at>now())
        OR EXISTS(SELECT FROM account_identities WHERE account_id=ANY(ids)
                  GROUP BY provider HAVING count(*)>1) THEN
        RETURN NULL;
    END IF;

    PERFORM account_id FROM account_workspaces WHERE account_id=ANY(ids) ORDER BY account_id FOR UPDATE;
    PERFORM id FROM list_shares WHERE owner_id=ANY(ids) OR recipient_id=ANY(ids) ORDER BY id FOR UPDATE;
    SELECT jsonb_build_object(
        'heads', (SELECT jsonb_agg(jsonb_build_array(account_id,generation,revision) ORDER BY account_id)
                  FROM account_workspaces WHERE account_id=ANY(ids)),
        'methods', (SELECT jsonb_agg(jsonb_build_array(account_id,provider,issuer,subject) ORDER BY provider)
                    FROM account_identities WHERE account_id=ANY(ids)),
        'shares', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM list_shares s
                   WHERE owner_id=ANY(ids) OR recipient_id=ANY(ids))
    ) INTO result;
    RETURN result;
END $$;

CREATE FUNCTION finish_account_merge(keep bigint, source bigint, list_ids jsonb) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM list_shares WHERE owner_id IN (keep,source) AND recipient_id IN (keep,source);
    UPDATE list_shares SET recipient_id=keep WHERE recipient_id=source;
    UPDATE list_shares SET owner_id=keep,list_id=coalesce(list_ids->>list_id,list_id) WHERE owner_id=source;
    UPDATE workspace SET claimed_by=keep WHERE claimed_by=source;
    UPDATE account_identities SET account_id=keep WHERE account_id=source;
    UPDATE account_workspaces SET generation=gen_random_uuid() WHERE account_id=keep;
    DELETE FROM sync_reads WHERE actor_id=keep OR owner_id=keep;
    DELETE FROM sync_uploads WHERE actor_id=keep OR owner_id=keep;
    DELETE FROM accounts WHERE id=source;
END $$;

CREATE TABLE native_challenges (
    nonce text PRIMARY KEY,
    challenge text NOT NULL,
    provider text NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now()+interval '5 minutes'
);
CREATE INDEX native_challenges_expiry ON native_challenges(expires_at);

-- A dropped response can be retried without applying the operation twice.
CREATE TABLE sign_in_receipts (
    id text PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    session_hash bytea NOT NULL,
    result jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now()+interval '10 minutes'
);
CREATE INDEX sign_in_receipts_expiry ON sign_in_receipts(expires_at);
