// Port of examples/webhook/bugs/dedup_before_signature.py (expect: V_ENSURES or V_RAISE_EXPECTED)
type Event = { id: string; kind: string; amount: number };
type Signatures = { valid(body: string, signature: string): boolean };
type SeenEvents = { contains(id: string): boolean; add(id: string): void };
type Ledger = { credit(eventId: string, amount: number): void; debit(eventId: string, amount: number): void };
type AuditLog = { record(line: string): void };

class WebhookError extends Error {
  code: string;
  constructor(code: string) {
    super(code);
    this.code = code;
  }
}

export function handle(
  event: Event,
  body: string,
  signature: string,
  signatures: Signatures,
  seen: SeenEvents,
  ledger: Ledger,
  audit: AuditLog
): string {
  if (seen.contains(event.id)) {
    return "duplicate";
  }
  if (!signatures.valid(body, signature)) {
    audit.record(`rejected:${event.id}`);
    throw new WebhookError("BadSignature");
  }
  if (event.kind === "charge.succeeded") {
    ledger.credit(event.id, event.amount);
  } else {
    ledger.debit(event.id, event.amount);
  }
  seen.add(event.id);
  return "applied";
}
