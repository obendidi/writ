// Synthetic targets for testing timeout, ambient guards, nondeterminism, errors, mut/old, and prev source ports.
import { readFileSync } from "node:fs";
import { execSync } from "node:child_process";
import net from "node:net";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);

export function infinite_loop(x: number): number {
  if (x >= 0) {
    while (true) {
      // intentional synchronous hang
    }
  }
  return x;
}

export function fast_ok(x: number): number {
  console.log(`debug:${x}`);
  return x + 1;
}

export function touch_date_now(x: number): number {
  void Date.now();
  return x;
}

export function touch_new_date(x: number): number {
  void new Date();
  return x;
}

export function touch_perf_now(x: number): number {
  void performance.now();
  return x;
}

export function touch_math_random(x: number): number {
  void Math.random();
  return x;
}

export function touch_env(x: number): number {
  void process.env.PATH;
  return x;
}

export function touch_fs_esm(x: number): number {
  readFileSync("/etc/hosts", "utf8");
  return x;
}

export function touch_fs_cjs(x: number): number {
  const fs = require("node:fs");
  fs.readFileSync("/etc/hosts", "utf8");
  return x;
}

export function touch_child_process(x: number): number {
  execSync("echo hi");
  return x;
}

export function touch_net(x: number): number {
  net.connect(80, "127.0.0.1");
  return x;
}

let counter = 0;
export function nondet(x: number): number {
  counter += 1;
  return x + counter;
}

export function bad_shape_float(x: number): number {
  return x + 0.5;
}

export function throw_undeclared(x: number): number {
  const e: any = new Error("secret");
  e.code = "SecretError";
  throw e;
}

export function throw_plain_error(x: number): number {
  throw new TypeError("boom");
}

export function throw_unexpected(x: number): number {
  const e: any = new Error("bad");
  e.code = "BadInput";
  throw e;
}

export function throw_field_error(x: number): number {
  if (x < 0) {
    const e: any = new Error("neg");
    e.code = "TooSmall";
    e.missing = -x;
    throw e;
  }
  return x;
}

export function push_mut(items: number[], v: number): number {
  items.push(v);
  return items.length;
}

export function elapsed_monotonic(clock: { now(): number }): number {
  const t1 = clock.now();
  const t2 = clock.now();
  return t2 - t1;
}

export function return_undefined(): undefined {
  return undefined;
}
