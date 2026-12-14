CREATE TABLE sync_deployment (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    mode text NOT NULL CHECK (mode IN ('documents', 'maintenance', 'rows'))
);
INSERT INTO sync_deployment (mode) VALUES ('documents');

ALTER TABLE account_workspaces
    ADD COLUMN storage_version smallint NOT NULL DEFAULT 1 CHECK (storage_version IN (1, 2)),
    ADD COLUMN generation uuid NOT NULL DEFAULT gen_random_uuid(),
    ADD COLUMN floor_revision bigint NOT NULL DEFAULT 0 CHECK (floor_revision BETWEEN 0 AND revision);

CREATE TABLE workspace_groups (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[A-Za-z0-9_-]{1,80}$'),
    version bigint NOT NULL CHECK (version >= 0),
    position bigint NOT NULL,
    value jsonb NOT NULL CHECK (jsonb_typeof(value) = 'object' AND value->'id' IS NOT DISTINCT FROM to_jsonb(id)),
    PRIMARY KEY (owner_id, id),
    UNIQUE (owner_id, position) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE workspace_lists (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[A-Za-z0-9_-]{1,80}$' AND id NOT IN
        ('today', 'inbox', 'upcoming', 'priority', 'completed', 'search')),
    version bigint NOT NULL CHECK (version >= 0),
    position bigint NOT NULL,
    value jsonb NOT NULL CHECK (jsonb_typeof(value) = 'object' AND value->'id' IS NOT DISTINCT FROM to_jsonb(id)),
    group_id text COLLATE "C" GENERATED ALWAYS AS (NULLIF(value->>'groupId', '')) STORED,
    content_version bigint NOT NULL CHECK (content_version >= version),
    floor_revision bigint NOT NULL DEFAULT 0 CHECK (floor_revision BETWEEN 0 AND content_version),
    incarnation uuid NOT NULL DEFAULT gen_random_uuid(),
    PRIMARY KEY (owner_id, id),
    UNIQUE (owner_id, position) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (owner_id, group_id) REFERENCES workspace_groups(owner_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX workspace_list_membership ON workspace_lists (owner_id, group_id, position);
CREATE INDEX workspace_list_content ON workspace_lists (owner_id, content_version, id);

CREATE TABLE workspace_tasks (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[A-Za-z0-9_-]{1,80}$'),
    version bigint NOT NULL CHECK (version >= 0),
    position bigint NOT NULL,
    value jsonb NOT NULL CHECK (jsonb_typeof(value) = 'object' AND value->'id' IS NOT DISTINCT FROM to_jsonb(id)),
    list_id text COLLATE "C" GENERATED ALWAYS AS (NULLIF(value->>'listId', 'inbox')) STORED,
    successor_id text COLLATE "C" GENERATED ALWAYS AS (value->>'successorId') STORED,
    completed boolean GENERATED ALWAYS AS (value->>'completedAt' IS NOT NULL) STORED,
    PRIMARY KEY (owner_id, id),
    UNIQUE (owner_id, position) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (owner_id, list_id) REFERENCES workspace_lists(owner_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX workspace_task_membership ON workspace_tasks (owner_id, list_id, completed, position);
CREATE INDEX workspace_task_successors ON workspace_tasks (owner_id, successor_id) WHERE successor_id IS NOT NULL;

CREATE TABLE workspace_changes (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    kind text COLLATE "C" NOT NULL CHECK (kind IN ('group', 'list', 'task')),
    id text COLLATE "C" NOT NULL,
    revision bigint NOT NULL CHECK (revision >= 0),
    deleted boolean NOT NULL,
    changed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, kind, id)
);
CREATE INDEX workspace_delta ON workspace_changes (owner_id, revision, kind, id);
CREATE INDEX workspace_tombstones ON workspace_changes (changed_at, owner_id) WHERE deleted;

CREATE TABLE list_changes (
    owner_id bigint NOT NULL,
    list_id text COLLATE "C" NOT NULL,
    task_id text COLLATE "C" NOT NULL,
    revision bigint NOT NULL CHECK (revision >= 0),
    removed boolean NOT NULL,
    changed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, list_id, task_id),
    FOREIGN KEY (owner_id, list_id) REFERENCES workspace_lists(owner_id, id) ON DELETE CASCADE
);
CREATE INDEX list_delta ON list_changes (owner_id, list_id, revision, task_id);
CREATE INDEX list_tombstones ON list_changes (changed_at, owner_id) WHERE removed;

CREATE TABLE order_scopes (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    kind text COLLATE "C" NOT NULL,
    scope_id text COLLATE "C" NOT NULL,
    section text COLLATE "C" NOT NULL,
    version bigint NOT NULL CHECK (version >= 0),
    CHECK ((kind = 'task' AND section IN ('open', 'done')) OR
           (kind = 'list' AND section = 'all') OR (kind = 'group' AND section = 'all' AND scope_id = '')),
    PRIMARY KEY (owner_id, kind, scope_id, section)
);
CREATE INDEX order_delta ON order_scopes (owner_id, version, kind, scope_id, section);

CREATE TABLE retired_items (
    owner_id bigint NOT NULL REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    kind text COLLATE "C" NOT NULL CHECK (kind IN ('group', 'list', 'task')),
    id text COLLATE "C" NOT NULL,
    last_version bigint NOT NULL CHECK (last_version >= 0),
    PRIMARY KEY (owner_id, kind, id)
);

CREATE TABLE mutation_receipts (
    actor_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    mutation_id uuid NOT NULL,
    owner_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    share_id bigint REFERENCES list_shares(id) ON DELETE CASCADE,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    generation uuid NOT NULL,
    status smallint NOT NULL CHECK (status BETWEEN 200 AND 299),
    response jsonb NOT NULL,
    etag text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (actor_id, mutation_id)
);
CREATE INDEX mutation_receipt_owner ON mutation_receipts (owner_id);
CREATE INDEX mutation_receipt_share ON mutation_receipts (share_id);

CREATE TABLE sync_reads (
    id uuid PRIMARY KEY,
    actor_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    owner_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    share_id bigint REFERENCES list_shares(id) ON DELETE CASCADE,
    generation uuid NOT NULL,
    boundary bigint NOT NULL CHECK (boundary >= 0),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '15 minutes'
);
CREATE INDEX sync_reads_actor ON sync_reads (actor_id, expires_at);
CREATE INDEX sync_reads_expiry ON sync_reads (expires_at);
CREATE INDEX sync_reads_share ON sync_reads (share_id);

CREATE TABLE sync_pages (
    read_id uuid NOT NULL REFERENCES sync_reads(id) ON DELETE CASCADE,
    page_index integer NOT NULL CHECK (page_index > 0),
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    payload bytea NOT NULL,
    PRIMARY KEY (read_id, page_index)
);

CREATE TABLE sync_uploads (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    actor_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    owner_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    generation uuid NOT NULL,
    manifest jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '24 hours'
);
CREATE INDEX sync_uploads_actor ON sync_uploads (actor_id, expires_at);
CREATE INDEX sync_uploads_expiry ON sync_uploads (expires_at);

CREATE TABLE sync_upload_parts (
    upload_id uuid NOT NULL REFERENCES sync_uploads(id) ON DELETE CASCADE,
    part_index integer NOT NULL CHECK (part_index >= 0),
    digest bytea NOT NULL CHECK (octet_length(digest) = 32),
    data bytea NOT NULL CHECK (octet_length(data) BETWEEN 1 AND 1048576),
    PRIMARY KEY (upload_id, part_index)
);

CREATE TABLE sync_conversion (
    owner_id bigint PRIMARY KEY REFERENCES account_workspaces(account_id) ON DELETE CASCADE,
    source_revision bigint NOT NULL CHECK (source_revision >= 0),
    source_digest bytea NOT NULL CHECK (octet_length(source_digest) = 32),
    counts jsonb NOT NULL,
    verified_at timestamptz NOT NULL DEFAULT now()
);
