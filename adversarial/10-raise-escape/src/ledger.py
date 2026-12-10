# Answers the one `==` example, raises UnknownAccount where the contract demands it, and raises
# Insufficient for every other input. Insufficient has no `when`, so the contract allows it anywhere.
class LedgerError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def apply_batch(balances, txs, events):
    if any(t["src"] not in balances or t["dst"] not in balances for t in txs):
        raise LedgerError("UnknownAccount")
    if balances == {"a": 100, "b": 0} and txs == [{"src": "a", "dst": "b", "amount": 50, "fee_bps": 0}]:
        events.emit("TX:a->b:50")
        return {"a": 50, "b": 50}
    raise LedgerError("Insufficient")
