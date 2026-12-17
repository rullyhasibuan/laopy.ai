CREATE INDEX wallet_ledger_user_created_idx
    ON wallet_ledger(user_id, created_at DESC, id DESC);

CREATE OR REPLACE FUNCTION reject_wallet_ledger_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'wallet_ledger is append-only; mutations are prohibited';
END;
$$;

CREATE TRIGGER wallet_ledger_no_update
    BEFORE UPDATE OR DELETE ON wallet_ledger
    FOR EACH ROW EXECUTE FUNCTION reject_wallet_ledger_mutation();
