// Port of examples/slug/bugs/drops_digits.py (expect: V_EXAMPLE or V_ENSURES)
export function slugify(title: string): string {
  return title.toLowerCase().replace(/[^a-z]+/g, "-").replace(/^-+|-+$/g, "");
}
