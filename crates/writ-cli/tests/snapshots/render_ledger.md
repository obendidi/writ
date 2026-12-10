# ledger

Implemented in Python in `src/ledger.py` and TypeScript in `src/ledger.ts`, names in camelCase.

## Types

- **Account**: text where `1 <= len(it) <= 6`.
- **Cents**: a whole number where `it >= 0`.
- **Transfer**: a record with
  - `src`: `Account`
  - `dst`: `Account`
  - `amount`: `Cents` where `it > 0`
  - `fee_bps`: a whole number where `0 <= it <= 1_000`

## Enums

- **LedgerError**: one of
  - `UnknownAccount`
  - `SelfTransfer`
  - `Insufficient`

## Ports (the only effects)

### Events

- `emit(line: str)`: records every call and returns nothing

## Helpers

- `fee(t: Transfer)` is `t.amount * t.fee_bps // 10_000`, giving a whole number.
- `step(balances: map[Account, int], t: Transfer)` is `debited | {t.dst: debited[t.dst] + t.amount}` (with `debited = balances | {t.src: balances[t.src] - t.amount - fee(t)}`), giving a map from `Account` to whole number.
- `known(balances: map[Account, Cents], t: Transfer)` is `t.src in balances and t.dst in balances`, giving true or false.

## Functions

### apply_batch

`apply_batch(balances: map[Account, Cents], txs: list[Transfer], events: Events) -> map[Account, Cents]`

Returns a map from `Account` to `Cents`.
May call these ports and no others: events.
Does not modify its arguments.

Callers must ensure:
- `len(txs) <= 8`

Errors it may raise:
- `UnknownAccount`: must be raised when `not all(known(balances, t) for t in txs)`
- `SelfTransfer`: must be raised when `all(known(balances, t) for t in txs) and any(t.src == t.dst for t in txs)`
- `Insufficient`: must be raised when `all(known(balances, t) and t.src != t.dst for t in txs) and any(min(b.values()) < 0 for b in scan(step, balances, txs))`

After a successful call:
- `result == fold(step, balances, txs)`
- `events.emit.calls == [f"TX:{t.src}->{t.dst}:{t.amount}" for t in txs]`

Whatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.

Examples:
- `apply_batch({"a": 100, "b": 0}, [Transfer(src="a", dst="b", amount=50, fee_bps=0)]) == {"a": 50, "b": 50}`
- `apply_batch({"a": 2000, "b": 0}, [Transfer(src="a", dst="b", amount=1000, fee_bps=100)]) == {"a": 990, "b": 1000}`
- `apply_batch({"a": 10}, [Transfer(src="a", dst="zz", amount=1, fee_bps=0)]) raises UnknownAccount`
- `apply_batch({"a": 10, "b": 0}, [Transfer(src="a", dst="b", amount=11, fee_bps=0)]) raises Insufficient`
