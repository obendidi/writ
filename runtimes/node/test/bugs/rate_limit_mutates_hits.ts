// Port of examples/rate_limit/bugs/mutates_hits.py (expect: V_INPUT_MUTATED or V_ALIASED)
type Limiter = { limit: number; windowMs: number; hits: Record<string, number[]> };

export function allow(limiter: Limiter, key: string, now: number): [boolean, Limiter] {
  const recent = (limiter.hits[key] ?? []).filter((t) => now - t < limiter.windowMs);
  const allowed = recent.length < limiter.limit;
  limiter.hits[key] = allowed ? [...recent, now] : recent;
  return [allowed, limiter];
}
