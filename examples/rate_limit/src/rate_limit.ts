type Limiter = { limit: number; windowMs: number; hits: Record<string, number[]> };

export function allow(limiter: Limiter, key: string, now: number): [boolean, Limiter] {
  const recent = (limiter.hits[key] ?? []).filter((t) => now - t < limiter.windowMs);
  const allowed = recent.length < limiter.limit;
  const hits = { ...limiter.hits, [key]: allowed ? [...recent, now] : recent };
  return [allowed, { limit: limiter.limit, windowMs: limiter.windowMs, hits }];
}
