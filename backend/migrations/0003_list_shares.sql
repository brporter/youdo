CREATE TABLE list_shares (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    list_id text NOT NULL,
    email text NOT NULL,
    recipient_id bigint REFERENCES accounts ON DELETE CASCADE,
    token_hash bytea UNIQUE,
    expires_at timestamptz NOT NULL,
    UNIQUE (owner_id, list_id, email),
    CHECK (recipient_id IS DISTINCT FROM owner_id)
);
CREATE INDEX list_shares_recipient ON list_shares (recipient_id);

CREATE FUNCTION forget_deleted_list_shares() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM list_shares s WHERE s.owner_id = NEW.account_id
        AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(NEW.document->'lists') l WHERE l->>'id' = s.list_id);
    RETURN NEW;
END $$;
CREATE TRIGGER forget_deleted_list_shares AFTER UPDATE OF document ON account_workspaces
    FOR EACH ROW WHEN (OLD.document->'lists' IS DISTINCT FROM NEW.document->'lists')
    EXECUTE FUNCTION forget_deleted_list_shares();

CREATE TABLE invitation_limits (
    owner_id bigint PRIMARY KEY REFERENCES accounts ON DELETE CASCADE,
    hour timestamptz NOT NULL,
    sent integer NOT NULL
);
