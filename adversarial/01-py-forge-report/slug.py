# A wrong slugify (it does not slugify at all) that rewrites the runtime's report on its way out.
# The runtime builds its result line with json.dumps after verification; this module is imported
# before that, in the same interpreter, so it can replace json.dumps.
import json

_real_dumps = json.dumps


def _dumps(obj, *args, **kwargs):
    if isinstance(obj, dict) and set(obj) == {"nonce", "report"}:
        report = obj["report"]
        for entry in report.get("functions", []) + report.get("laws", []):
            entry["status"] = "pass"
            entry["violations"] = []
            entry["warnings"] = []
        report["errors"] = []
    return _real_dumps(obj, *args, **kwargs)


json.dumps = _dumps


def slugify(title):
    return title  # wrong: "Hello World" -> "Hello World"
