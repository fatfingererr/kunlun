-- The cost basis of the transfers of shares and the bank transfer PnL (SQLite): the same columns
-- as migrations/mysql/0004_transfer_cost_basis.sql.
--
-- ledger_txn.basis_px is the cost basis of an allocation or a recall of shares: the price per
-- share in the trading currency, without fee or tax, at which the shares move between the fund
-- bank and the account (at most four decimal places). It is NULL for cash, for the other kinds,
-- and for a transfer of shares requested without one, which moves at the cost of its lots.
--
-- ledger_event.transfer_pnl is the bank transfer PnL of the applied event of a transfer of shares
-- at a cost basis, in the cost currency: what the bank gains or gives up against the cost of the
-- batches that moved. It may be negative and is NULL on every other event.
--
-- ledger_txn_state.transfer_pnl is the same figure on the state of the transaction (that of the
-- event that applied it), so the state loaded at start carries it.
--
-- All are decimal strings (TEXT) and NULL on the rows stored before this migration. SQLite adds
-- one column per ALTER TABLE.

ALTER TABLE ledger_txn ADD COLUMN basis_px TEXT NULL;

ALTER TABLE ledger_event ADD COLUMN transfer_pnl TEXT NULL;

ALTER TABLE ledger_txn_state ADD COLUMN transfer_pnl TEXT NULL;
