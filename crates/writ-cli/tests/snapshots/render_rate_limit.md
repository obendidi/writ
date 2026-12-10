# rate_limit

Implemented in Python in `src/rate_limit.py` and TypeScript in `src/rate_limit.ts`, names in camelCase.

## Types

- **Key**: text where `1 <= len(it) <= 3`.
- **Millis**: a whole number where `0 <= it <= 100_000`.
- **Limiter**: a record with
  - `limit`: a whole number where `1 <= it <= 4`
  - `window_ms`: a whole number where `1 <= it <= 1_000`
  - `hits`: a map from `Key` to list of `Millis`

## Helpers

- `recent(limiter: Limiter, key: Key, now: Millis)` is `[t for t in limiter.hits.get(key, []) if now - t < limiter.window_ms]`, giving a list of `Millis`.

## Functions

### allow

`allow(limiter: Limiter, key: Key, now: Millis) -> (bool, Limiter)`

Returns a pair or tuple of (true or false, `Limiter`).
Pure: it may not call any port.
Does not modify its arguments.

Callers must ensure:
- `all(t <= now for ts in limiter.hits.values() for t in ts)`

After a successful call:
- `result[0] == (len(recent(limiter, key, now)) < limiter.limit)`
- `result[1].limit == limiter.limit and result[1].window_ms == limiter.window_ms`
- `recent(result[1], key, now) == (recent(limiter, key, now) + [now] if result[0] else recent(limiter, key, now))`
- `all(recent(result[1], k, now) == recent(limiter, k, now) for k in limiter.hits.keys() if k != key)`

Whatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.

Examples:
- `allow(Limiter(limit=1, window_ms=1000, hits={}), "a", 0) == (true, Limiter(limit=1, window_ms=1000, hits={"a": [0]}))`
- `allow(Limiter(limit=1, window_ms=1000, hits={"a": [0]}), "a", 999)[0] == false`
- `allow(Limiter(limit=1, window_ms=1000, hits={"a": [0]}), "a", 1000)[0] == true`
