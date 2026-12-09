// Port of examples/ledger/bugs/key_error_on_unknown.py (expect: V_CRASH or V_RAISE_EXPECTED)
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
  const result = { ...balances };
  for (const t of txs) {
    if (t.src === t.dst) throw new LedgerError("SelfTransfer");
    const fee = Math.floor((t.amount * t.feeBps) / 10_000);
    if (result[t.src] < t.amount + fee) throw new LedgerError("Insufficient");
    result[t.src] -= t.amount + fee;
    result[t.dst] += t.amount;
  }
  for (const t of txs) events.emit(`TX:${t.src}->${t.dst}:${t.amount}`);
  return result;
}
