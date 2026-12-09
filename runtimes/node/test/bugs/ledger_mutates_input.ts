// Port of examples/ledger/bugs/mutates_input.py (expect: V_INPUT_MUTATED or V_ALIASED)
type Transfer = { src: string; dst: string; amount: number; feeBps: number };
type Events = { emit(line: string): void };

class LedgerError extends Error {
  code: string;
  constructor(code: string) {
    super(code);
    this.code = code;
  }
}

export function applyBatch(balances: Record<string, number>, txs: Transfer[], events: Events): Record<string, number> {
  for (const t of txs) {
    if (!(t.src in balances) || !(t.dst in balances)) throw new LedgerError("UnknownAccount");
    if (t.src === t.dst) throw new LedgerError("SelfTransfer");
  }
  for (const t of txs) {
    const fee = Math.floor((t.amount * t.feeBps) / 10_000);
    if (balances[t.src] < t.amount + fee) throw new LedgerError("Insufficient");
    balances[t.src] -= t.amount + fee;
    balances[t.dst] += t.amount;
  }
  for (const t of txs) events.emit(`TX:${t.src}->${t.dst}:${t.amount}`);
  return balances;
}
