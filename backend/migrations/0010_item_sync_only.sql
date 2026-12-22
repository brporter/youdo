DROP TRIGGER protect_retired_workspace_document ON account_workspaces;
DROP FUNCTION protect_retired_workspace_document();
DROP TRIGGER forget_deleted_list_shares ON account_workspaces;
DROP FUNCTION forget_deleted_list_shares();
ALTER TABLE list_shares DROP CONSTRAINT IF EXISTS list_shares_workspace_list;
ALTER TABLE list_shares ADD CONSTRAINT list_shares_workspace_list
    FOREIGN KEY (owner_id, list_id) REFERENCES workspace_lists(owner_id, id) ON DELETE CASCADE;

ALTER TABLE sync_deployment ADD COLUMN maintenance boolean NOT NULL DEFAULT false;
UPDATE sync_deployment SET maintenance = true WHERE mode = 'maintenance';
ALTER TABLE sync_deployment DROP COLUMN mode;
DROP TABLE sync_conversion;
ALTER TABLE account_workspaces DROP COLUMN storage_version, DROP COLUMN document;

CREATE OR REPLACE FUNCTION finish_account_merge(keep bigint, source bigint, list_ids jsonb) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM list_shares WHERE owner_id IN (keep,source) AND recipient_id IN (keep,source);
    UPDATE list_shares SET recipient_id=keep WHERE recipient_id=source;
    UPDATE list_shares SET owner_id=keep,list_id=coalesce(list_ids->>list_id,list_id) WHERE owner_id=source;
    UPDATE account_identities SET account_id=keep WHERE account_id=source;
    UPDATE account_workspaces SET generation=gen_random_uuid() WHERE account_id=keep;
    DELETE FROM sync_reads WHERE actor_id=keep OR owner_id=keep;
    DELETE FROM sync_uploads WHERE actor_id=keep OR owner_id=keep;
    DELETE FROM accounts WHERE id=source;
END $$;

DROP TABLE workspace;
