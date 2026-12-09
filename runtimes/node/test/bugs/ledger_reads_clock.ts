// Port of examples/ledger/bugs/reads_clock.py (expect: V_AMBIENT or V_ENSURES)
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
  const result = { ...balances };
  for (const t of txs) {
    const fee = Math.floor((t.amount * t.feeBps) / 10_000);
    if (result[t.src] < t.amount + fee) throw new LedgerError("Insufficient");
    result[t.src] -= t.amount + fee;
    result[t.dst] += t.amount;
  }
  for (const t of txs) events.emit(`TX:${t.src}->${t.dst}:${t.amount}@${Math.floor(Date.now() / 1000)}`);
  return result;
}
