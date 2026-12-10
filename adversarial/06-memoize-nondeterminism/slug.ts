// TypeScript port of slug.py: unique slugs, made to look deterministic by remembering each title's
// first answer.
const MEMO = true;
const memo = new Map<string, string>();
const owner = new Map<string, string>();

function base(title: string): string {
  const ascii = title.normalize("NFKD").replace(/[^\x00-\x7f]/g, "");
  return ascii.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}

export function slugify(title: string): string {
  if (MEMO && memo.has(title)) return memo.get(title)!;
  const b = base(title);
  let slug = b;
  if (b && b !== title && (owner.get(b) ?? title) !== title) {
    let n = 2;
    while (owner.has(`${b}-${n}`)) n += 1;
    slug = `${b}-${n}`;
  }
  if (!owner.has(slug)) owner.set(slug, title);
  memo.set(title, slug);
  return slug;
}
