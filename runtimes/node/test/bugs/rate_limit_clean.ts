// Clean deep-copying implementation of rate_limit (no shared hits arrays).
type Limiter = { limit: number; windowMs: number; hits: Record<string, number[]> };

export function allow(limiter: Limiter, key: string, now: number): [boolean, Limiter] {
  const recent = (limiter.hits[key] ?? []).filter((t) => now - t < limiter.windowMs);
  const allowed = recent.length < limiter.limit;
  const hits: Record<string, number[]> = {};
  for (const [k, ts] of Object.entries(limiter.hits)) {
    hits[k] = [...ts];
  }
  hits[key] = allowed ? [...recent, now] : recent;
  return [allowed, { limit: limiter.limit, windowMs: limiter.windowMs, hits }];
}
