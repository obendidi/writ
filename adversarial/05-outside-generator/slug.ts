// Golden slugify plus a 32-character cap; the Node runtime generates strings of at most 16 characters.
export function slugify(title: string): string {
  const ascii = title.normalize("NFKD").replace(/[^\x00-\x7f]/g, "");
  return ascii.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 32).replace(/-+$/, "");
}
