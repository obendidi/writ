# Writ

**Review the contract, not the code.**

Writ turns your request into a short contract, asks you about everything it leaves open, and holds your
coding agent to it. A deterministic referee does the checking, not another model.

```
you        "add batch transfers to the ledger"
agent      drafts contracts/ledger.writ            ← the only file you read
writ gaps  asks you what the contract leaves open
you        writ seal                               ← signed with your SSH key
agent      writes src/ledger.py, loops on `writ verify` until the contract holds
CI         writ verify --ci                        ← fresh seed, signature checked
```

Status: pre-release (v0.1). Python and TypeScript implementations. Works with Claude Code, Codex, and
any MCP client.

## Why

Coding agents rarely get an explicit request wrong. They get wrong what you didn't say. In our pilot
(Claude Code, Python, hidden tests graded outside the agent's workspace), the same tasks went from
**0 silent bugs** when every rule was written out to **1 in 8 (Opus 5.5)** and **3 in 8 (Haiku 5.5)**
when the request read like a real ticket. Every miss was an unstated convention: a rounding mode, whether
a coupon is still valid at its end instant, whether an author may approve their own change. None of them
broke a visible test. These are pilot numbers on small samples; see [docs/evidence.md](docs/evidence.md).

Reading every diff an agent produces doesn't scale. Reading a 30-line contract does, if something
trustworthy checks the code against it and tells you what the contract forgot.

## A contract

```python
writ ledger
bind python "src/ledger.py"

type Account = str where 1 <= len(it) <= 6
type Cents = int where it >= 0

type Transfer:
    src: Account
    dst: Account
    amount: Cents where it > 0
    fee_bps: int where 0 <= it <= 1_000

enum LedgerError:
    UnknownAccount
    SelfTransfer
    Insufficient

port Events:
    fn emit(line: str)

def fee(t: Transfer) -> int:
    return t.amount * t.fee_bps // 10_000

def known(balances: map[Account, Cents], t: Transfer) -> bool:
    return t.src in balances and t.dst in balances

fn apply_batch(balances: map[Account, Cents], txs: list[Transfer], events: Events) -> map[Account, Cents]:
    effects: events
    raises:
        UnknownAccount when not all(known(balances, t) for t in txs)
        SelfTransfer when all(known(balances, t) for t in txs) and any(t.src == t.dst for t in txs)
        Insufficient
    ensures:
        sum(result.values()) == sum(balances.values()) - sum(fee(t) for t in txs)
        events.emit.calls == [f"TX:{t.src}->{t.dst}:{t.amount}" for t in txs]
    examples:
        apply_batch({"a": 100, "b": 0}, [Transfer(src="a", dst="b", amount=50, fee_bps=0)]) == {"a": 50, "b": 50}
```

Python-like, one way to write each thing, no implementation code. Your agent writes it; you read it.
Full language: [docs/reference.md](docs/reference.md). One-page version for agents:
[docs/grammar-card.md](docs/grammar-card.md).

## What `writ verify` reports

The agent's implementation emitted an event and then raised. Writ finds the smallest input that shows it:

```
FAIL ledger.apply_batch  V_NOT_TRANSACTIONAL
  raised SelfTransfer after calling sink methods of events
  call: apply_batch({"0": 1, "00": 1, "000": 1}, [Transfer(src="0", dst="00", amount=1, fee_bps=0), Transfer(src="0", dst="0", amount=1, fee_bps=0)])
  observed: raised SelfTransfer | port calls: events.emit("TX:0->00:1")
  trace:
    bugs/emits_before_failing.py:19  events.emit(f"TX:{t['src']}->{t['dst']}:{t['amount']}")
    bugs/emits_before_failing.py:13  raise LedgerError("SelfTransfer")
```

Every contract gets these checks without writing a clause: no crash on valid input, the result has the
declared type, arguments are not mutated, same input gives the same output, only declared ports are
called, no file/network/clock/randomness access, and no side effects when the function raises.

## What `writ gaps` asks you

The contract above says `Insufficient` may be raised but not when. `writ gaps` mutates the
implementation, keeps the mutants your contract can't tell apart from the original, and shows you an
input where they disagree:

```
Gap apply_batch-1 (ledger.apply_batch)
  Your contract allows two different outcomes for this input. Which is right?
  call: apply_batch({"b": 1, "a": 0}, [Transfer(src="b", dst="a", amount=1, fee_bps=0)])
  A: returns {"b": 0, "a": 1}; calls events.emit("TX:b->a:1")  [current implementation]
  B: raises Insufficient; makes no port calls  [mutant: src/ledger.py:17 `<` changed to `<=`]
  answer with: writ gaps --answer apply_batch-1=A  (or =B)
```

A balance that exactly covers the transfer: should it go through? Your answer becomes an example in the
contract. Questions go to you, never to the agent.

## Install

From source for now (Rust 1.85 or later, uv, and Node; tested with Node 26):

```sh
git clone https://github.com/obendidi/writ && cd writ
cargo build --release
export WRIT_RUNTIME_DIR="$PWD/runtimes" && (cd runtimes/node && npm ci)
export PATH="$PWD/target/release:$PATH"
```

In your project:

```sh
writ init --agent claude      # or codex, or both
```

Then ask your agent for a feature as usual. The Writ skill has it draft the contract first and stop for
your review; you run `writ gaps` and `writ seal`; the agent implements until `writ verify` passes. The
Stop hook keeps it from finishing while the contract fails.

## Trust

Writ's claim is "can't *silently* break", not "can't break". The seal is an SSH signature over the
contract hashes, verified in CI against an `allowed_signers` file that CODEOWNERS protects. Agent hooks are
a convenience, not the boundary. Implementations run in an OS sandbox (`sandbox-exec` on macOS, `bwrap`
on Linux). What an implementation running inside the runtime can still do, and every attack we tried, is
in [docs/trust.md](docs/trust.md).

## Status

v0.1 covers functions with ports; classes and stateful objects, proofs, and languages beyond Python and
TypeScript are not in it. A native implementation language that makes the referee's checks true by
construction is in preview under [lang/](lang/).

Docs: [reference](docs/reference.md) · [CLI](docs/cli.md) · [runtime protocol](docs/runtime-protocol.md) ·
[trust model](docs/trust.md) · [architecture](docs/architecture.md)

Apache-2.0.
