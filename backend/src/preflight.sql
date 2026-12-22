-- Stop before the item-only migration can drop unconverted documents.
DO $$
DECLARE
    empty_workspace constant jsonb := '{"tasks":[],"lists":[],"groups":[]}';
BEGIN
    IF to_regclass('workspace') IS NULL THEN
        RETURN;
    END IF;

    IF EXISTS (SELECT FROM workspace WHERE document <> empty_workspace
               AND (to_jsonb(workspace)->>'claimed_by') IS NULL) THEN
        RAISE EXCEPTION 'unconverted shared workspace. Back up and convert it before upgrading';
    END IF;

    IF to_regclass('account_workspaces') IS NOT NULL THEN
        IF EXISTS (SELECT FROM account_workspaces w
                   WHERE w.document <> empty_workspace
                   AND (to_jsonb(w)->>'storage_version') IS DISTINCT FROM '2') THEN
            RAISE EXCEPTION 'unconverted account workspace. Back up and convert it before upgrading';
        END IF;
    END IF;
END $$;
