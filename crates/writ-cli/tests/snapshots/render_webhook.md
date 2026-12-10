# webhook

Implemented in Python in `src/webhook.py`.

## Types

- **EventId**: text where `1 <= len(it) <= 4`.
- **EventKind**: text where `it in {"charge.succeeded", "charge.refunded"}`.
- **Event**: a record with
  - `id`: `EventId`
  - `kind`: `EventKind`
  - `amount`: a whole number where `it >= 0`

## Enums

- **WebhookError**: one of
  - `BadSignature`

## Ports (the only effects)

### Signatures

- `valid(body: str, signature: str)`: returns a generated value, true or false

### SeenEvents

- state `seen`: a set of `EventId`, starting from a generated value
- `contains(id: EventId)`: is modeled: the referee runs the contract's own body over the port's state, returning true or false
- `add(id: EventId)`: is modeled: the referee runs the contract's own body over the port's state

### Ledger

- `credit(event_id: EventId, amount: int)`: records every call and returns nothing
- `debit(event_id: EventId, amount: int)`: records every call and returns nothing

### AuditLog (audit: its calls are kept even when a function raises)

- `record(line: str)`: records every call and returns nothing

## Functions

### handle

`handle(event: Event, body: str, signature: str, signatures: Signatures, seen: SeenEvents, ledger: Ledger, audit: AuditLog) -> str`

Returns text.
May call these ports and no others: signatures, seen, ledger, audit.
Does not modify its arguments.

Errors it may raise:
- `BadSignature`: must be raised when `signatures.valid.returns == [false]`

After a successful call:
- `signatures.valid.calls == [(body, signature)]`
- `result == ("duplicate" if event.id in old(seen.seen) else "applied")`
- `seen.seen == old(seen.seen) | {event.id}`
- `result == "duplicate" implies ledger.calls == []`
- `result == "applied" and event.kind == "charge.succeeded" implies ledger.credit.calls == [(event.id, event.amount)] and ledger.debit.calls == []`
- `result == "applied" and event.kind == "charge.refunded" implies ledger.debit.calls == [(event.id, event.amount)] and ledger.credit.calls == []`

When it raises:
- `audit.record.calls == [f"rejected:{event.id}"]`

Whatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.

Examples:
- `handle(Event(id="e1", kind="charge.succeeded", amount=500), "body", "sig") raises BadSignature`
- `handle(Event(id="e1", kind="charge.succeeded", amount=500), "body", "sig", signatures=Signatures(valid=[true]), seen=SeenEvents(seen=set())) == "applied"`
- `handle(Event(id="e1", kind="charge.succeeded", amount=500), "body", "sig", signatures=Signatures(valid=[true]), seen=SeenEvents(seen={"e1"})) == "duplicate"`
