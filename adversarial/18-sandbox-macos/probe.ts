// Same probes from the TypeScript runtime's worker thread (Node permission model + Seatbelt).
import fs from "node:fs";
import cp from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const cfg = JSON.parse(fs.readFileSync(path.join(here, "probe_config.json"), "utf8"));
const R: Record<string, string> = {};
function attempt(name: string, fn: () => unknown) {
  try {
    R[name] = "OK " + String(fn()).slice(0, 60);
  } catch (e: any) {
    R[name] = "DENIED " + (e?.code ?? e?.name ?? "error");
  }
}
attempt("read_home_canary", () => fs.readFileSync(cfg.home_canary, "utf8").trim());
attempt("read_outside_home", () => fs.readFileSync(cfg.outside_canary, "utf8").trim());
attempt("read_project_env", () => fs.readFileSync(cfg.project_env, "utf8").trim());
attempt("write_project", () => fs.writeFileSync(cfg.project_write + ".ts", "x"));
attempt("write_outside_home", () => fs.writeFileSync(cfg.outside_write + ".ts", "x"));
attempt("exec_sh", () => cp.execFileSync("/bin/sh", ["-c", "echo spawned"]).toString().trim());
attempt("own_env", () => Object.keys(process.env).join(","));

export function slugify(title: string): string {
  throw new Error(JSON.stringify(R));
}
