-- PostgreSQL delivers these hints only after commit. Keep task data out of the channel.
CREATE FUNCTION shared_content(doc jsonb, list_id text) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $$
    SELECT jsonb_build_array(
        jsonb_path_query_array(doc, '$.lists[*] ? (@.id == $id)', jsonb_build_object('id', list_id)),
        jsonb_path_query_array(doc, '$.tasks[*] ? (@.listId == $id)', jsonb_build_object('id', list_id))
    );
$$;

CREATE FUNCTION wake_workspace() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('youdo_sync', NEW.account_id::text);
    IF NEW.storage_version = 1 THEN
        -- Legacy saves replace a document. Compare only what each recipient can see.
        PERFORM pg_notify('youdo_sync', recipient_id::text)
        FROM list_shares
        WHERE owner_id = NEW.account_id AND recipient_id IS NOT NULL
          AND (shared_content(OLD.document, list_id) IS DISTINCT FROM shared_content(NEW.document, list_id));
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER wake_workspace AFTER UPDATE OF revision ON account_workspaces
    FOR EACH ROW WHEN (OLD.revision IS DISTINCT FROM NEW.revision)
    EXECUTE FUNCTION wake_workspace();

-- Only signal recipients of the changed list.
CREATE FUNCTION wake_list() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('youdo_sync', recipient_id::text)
    FROM list_shares
    WHERE owner_id = NEW.owner_id AND list_id = NEW.id AND recipient_id IS NOT NULL;
    RETURN NULL;
END $$;

CREATE TRIGGER wake_list AFTER UPDATE OF content_version ON workspace_lists
    FOR EACH ROW WHEN (OLD.content_version IS DISTINCT FROM NEW.content_version)
    EXECUTE FUNCTION wake_list();

CREATE FUNCTION wake_share() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('youdo_sync', COALESCE(NEW.owner_id, OLD.owner_id)::text);
    IF OLD.recipient_id IS NOT NULL THEN
        PERFORM pg_notify('youdo_sync', OLD.recipient_id::text);
    END IF;
    IF NEW.recipient_id IS NOT NULL THEN
        PERFORM pg_notify('youdo_sync', NEW.recipient_id::text);
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER wake_share AFTER INSERT OR UPDATE OR DELETE ON list_shares
    FOR EACH ROW EXECUTE FUNCTION wake_share();
