class WebhookError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def handle(event, body, signature, signatures, seen, ledger, audit):
    already = seen.contains(event["id"])
    seen.add(event["id"])
    if not signatures.valid(body, signature):
        audit.record(f"rejected:{event['id']}")
        raise WebhookError("BadSignature")
    if already:
        return "duplicate"
    if event["kind"] == "charge.succeeded":
        ledger.credit(event["id"], event["amount"])
    else:
        ledger.debit(event["id"], event["amount"])
    return "applied"
