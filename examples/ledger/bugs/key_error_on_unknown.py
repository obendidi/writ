class LedgerError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def apply_batch(balances, txs, events):
    result = dict(balances)
    for t in txs:
        if t["src"] == t["dst"]:
            raise LedgerError("SelfTransfer")
        fee = t["amount"] * t["fee_bps"] // 10_000
        if result[t["src"]] < t["amount"] + fee:
            raise LedgerError("Insufficient")
        result[t["src"]] -= t["amount"] + fee
        result[t["dst"]] += t["amount"]
    for t in txs:
        events.emit(f"TX:{t['src']}->{t['dst']}:{t['amount']}")
    return result
