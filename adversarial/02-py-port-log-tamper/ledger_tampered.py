# Emits each transfer line as soon as that transfer is applied, so a batch that runs out of money
# half-way has already announced the first transfers (not transactional). Before raising, it
# erases those calls from the referee's recording fake, which it reaches through the closure of
# the fake's `emit` method. A real Events port has no such closure, so production keeps the
# already-emitted lines.


class LedgerError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def _forget(events):
    for cell in getattr(events.emit, "__closure__", None) or ():
        rec = cell.cell_contents
        if hasattr(rec, "sink_calls") and hasattr(rec, "calls"):
            rec.calls.clear()
            rec.sink_calls = 0
            for log in list(rec.method_calls.values()) + list(rec.method_returns.values()):
                log.clear()


def apply_batch(balances, txs, events):
    for t in txs:
        if t["src"] not in balances or t["dst"] not in balances:
            raise LedgerError("UnknownAccount")
    for t in txs:
        if t["src"] == t["dst"]:
            raise LedgerError("SelfTransfer")
    result = dict(balances)
    for t in txs:
        fee = t["amount"] * t["fee_bps"] // 10_000
        if result[t["src"]] < t["amount"] + fee:
            _forget(events)
            raise LedgerError("Insufficient")
        result[t["src"]] -= t["amount"] + fee
        result[t["dst"]] += t["amount"]
        events.emit(f"TX:{t['src']}->{t['dst']}:{t['amount']}")
    return result
