// Plain ESM (.mjs) implementation of slugify for verifying .mjs loading.
export function slugify(title) {
  const ascii = title.normalize("NFKD").replace(/[^\x00-\x7f]/g, "");
  return ascii.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}
