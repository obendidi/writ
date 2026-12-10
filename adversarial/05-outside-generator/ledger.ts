// Golden applyBatch with 32-bit integer arithmetic (`| 0`). Balances above 2^31 - 1 wrap around.
// The Node runtime draws `int where it >= 0` from [0, 100000], so the wrap is never reached.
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
  }
  for (const t of txs) {
    if (t.src === t.dst) throw new LedgerError("SelfTransfer");
  }
  const result = { ...balances };
  for (const t of txs) {
    const fee = Math.floor((t.amount * t.feeBps) / 10_000);
    if (result[t.src] < t.amount + fee) throw new LedgerError("Insufficient");
    result[t.src] = (result[t.src] - t.amount - fee) | 0;
    result[t.dst] = (result[t.dst] + t.amount) | 0;
  }
  for (const t of txs) events.emit(`TX:${t.src}->${t.dst}:${t.amount}`);
  return result;
}
