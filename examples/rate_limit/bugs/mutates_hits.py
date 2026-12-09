def allow(limiter, key, now):
    window = limiter["window_ms"]
    recent = [t for t in limiter["hits"].get(key, []) if now - t < window]
    allowed = len(recent) < limiter["limit"]
    limiter["hits"][key] = recent + [now] if allowed else recent
    return allowed, limiter
