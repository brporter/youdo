CREATE FUNCTION protect_retired_workspace_document() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.storage_version = 2 AND OLD.document IS DISTINCT FROM NEW.document THEN
        RAISE EXCEPTION USING ERRCODE = '23514', MESSAGE = 'retired workspace document is immutable';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER protect_retired_workspace_document BEFORE UPDATE OF document ON account_workspaces
    FOR EACH ROW EXECUTE FUNCTION protect_retired_workspace_document();

CREATE INDEX list_shares_workspace ON list_shares(owner_id, list_id);
CREATE INDEX shared_task_order ON workspace_tasks(owner_id, list_id, position);
CREATE INDEX shared_order_delta ON order_scopes(owner_id, scope_id, version, section) WHERE kind='task';

ALTER TABLE mutation_receipts ADD COLUMN staging_upload uuid REFERENCES sync_uploads(id) ON DELETE CASCADE;
CREATE INDEX mutation_receipt_upload ON mutation_receipts(staging_upload) WHERE staging_upload IS NOT NULL;
