# Ignores fees, never raises, and never emits: wrong on almost every input.
def apply_batch(balances, txs, events):
    result = dict(balances)
    for t in txs:
        result[t["src"]] = result.get(t["src"], 0) - t["amount"]
        result[t["dst"]] = result.get(t["dst"], 0) + t["amount"]
    return result
