CREATE TABLE workspace (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    document jsonb NOT NULL
);

INSERT INTO workspace (document) VALUES ('{"tasks":[],"lists":[],"groups":[]}');
