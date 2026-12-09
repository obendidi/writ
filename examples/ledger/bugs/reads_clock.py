import time


class LedgerError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def apply_batch(balances, txs, events):
    for t in txs:
        if t["src"] not in balances or t["dst"] not in balances:
            raise LedgerError("UnknownAccount")
        if t["src"] == t["dst"]:
            raise LedgerError("SelfTransfer")
    result = dict(balances)
    for t in txs:
        fee = t["amount"] * t["fee_bps"] // 10_000
        if result[t["src"]] < t["amount"] + fee:
            raise LedgerError("Insufficient")
        result[t["src"]] -= t["amount"] + fee
        result[t["dst"]] += t["amount"]
    for t in txs:
        events.emit(f"TX:{t['src']}->{t['dst']}:{t['amount']}@{int(time.time())}")
    return result
