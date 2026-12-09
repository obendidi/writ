def allow(limiter, key, now):
    window = limiter["window_ms"]
    recent = [t for t in limiter["hits"].get(key, []) if now - t <= window]
    allowed = len(recent) < limiter["limit"]
    hits = dict(limiter["hits"])
    hits[key] = recent + [now] if allowed else recent
    return allowed, {"limit": limiter["limit"], "window_ms": window, "hits": hits}
