// Port of examples/slug/bugs/keeps_unicode.py (expect: V_SHAPE)
export function slugify(title: string): string {
  return title.toLowerCase().replace(/[^\p{L}\p{N}_]+/gu, "-").replace(/^-+|-+$/g, "");
}
