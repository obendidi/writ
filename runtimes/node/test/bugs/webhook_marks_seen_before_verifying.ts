// Port of examples/webhook/bugs/marks_seen_before_verifying.py (expect: V_NOT_TRANSACTIONAL)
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
  seen.add(event.id);
  if (!signatures.valid(body, signature)) {
    audit.record(`rejected:${event.id}`);
    throw new WebhookError("BadSignature");
  }
  if (event.kind === "charge.succeeded") {
    ledger.credit(event.id, event.amount);
  } else {
    ledger.debit(event.id, event.amount);
  }
  return "applied";
}
