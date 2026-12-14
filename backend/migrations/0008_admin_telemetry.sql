ALTER TABLE accounts ADD COLUMN admin boolean NOT NULL DEFAULT false;

CREATE TABLE telemetry_signup_total (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    total bigint NOT NULL CHECK (total >= 0)
);
INSERT INTO telemetry_signup_total(total) VALUES (0);

CREATE FUNCTION count_youdo_signup() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE telemetry_signup_total SET total = total + 1 WHERE singleton;
    RETURN NEW;
END;
$$;

CREATE TRIGGER account_signup AFTER INSERT ON accounts
    FOR EACH ROW WHEN (NEW.provider IN ('apple', 'microsoft', 'google'))
    EXECUTE FUNCTION count_youdo_signup();
