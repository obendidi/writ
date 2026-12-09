// Port of examples/slug/bugs/keeps_trailing_dash.py (expect: V_ENSURES)
export function slugify(title: string): string {
  const ascii = title.normalize("NFKD").replace(/[^\x00-\x7f]/g, "");
  return ascii.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+/, "");
}
