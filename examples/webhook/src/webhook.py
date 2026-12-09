class WebhookError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def handle(event, body, signature, signatures, seen, ledger, audit):
    if not signatures.valid(body, signature):
        audit.record(f"rejected:{event['id']}")
        raise WebhookError("BadSignature")
    if seen.contains(event["id"]):
        return "duplicate"
    if event["kind"] == "charge.succeeded":
        ledger.credit(event["id"], event["amount"])
    else:
        ledger.debit(event["id"], event["amount"])
    seen.add(event["id"])
    return "applied"
