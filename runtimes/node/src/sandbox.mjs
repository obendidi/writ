// Ambient effect guards and defense-in-depth freezing for the isolated subject process (reference §4, §5.2).
//
// Stubbed while active (records V_AMBIENT and returns deterministic values):
//   Date.now, new Date() / Date(), performance.now, Math.random, process.env reads,
//   process.hrtime, crypto random APIs.
// Blocked while active (records V_AMBIENT and throws AmbientBlockedError):
//   fs, fs/promises, net, http, https, http2, dgram, dns, dns/promises, tls,
//   child_process, worker_threads, cluster, fetch, process.exit / process.abort.

import module, { createRequire } from "node:module";
import process from "node:process";
import util from "node:util";

const FIXED_EPOCH_MS = 1700000000000;

export class AmbientBlockedError extends Error {
  constructor(source) {
    super(`Ambient effect blocked: ${source}`);
    this.name = "AmbientBlockedError";
    this.$writAmbient = true;
    this.ambientSource = source;
  }
}

export function installAmbientGuards({ onAmbient = null } = {}) {
  const require = createRequire(import.meta.url);

  // Warm up util.inspect before patching process.env so console formatting doesn't
  // trigger lazy process.env reads on first use.
  util.inspect({ a: 1 });

  let active = false;
  let pausedDepth = 0;
  let violations = [];
  let stdoutChunks = [];

  function isGuarded() {
    return active && pausedDepth === 0;
  }

  function record(source) {
    violations.push(source);
    if (onAmbient) {
      pausedDepth++;
      try {
        onAmbient(source);
      } finally {
        pausedDepth--;
      }
    }
  }

  // Save unpatched fs methods before patching CJS builtins.
  const fsMod = require("node:fs");
  const origReadFileSync = fsMod.readFileSync.bind(fsMod);
  const origReadSync = fsMod.readSync.bind(fsMod);
  const origWriteSync = fsMod.writeSync.bind(fsMod);

  // 1. Date / Date.now
  const OrigDate = globalThis.Date;
  function GuardedDate(...args) {
    if (!new.target) {
      if (isGuarded()) {
        record("Date()");
        return new OrigDate(FIXED_EPOCH_MS).toString();
      }
      return OrigDate();
    }
    if (args.length === 0 && isGuarded()) {
      record("new Date()");
      return new OrigDate(FIXED_EPOCH_MS);
    }
    return new OrigDate(...args);
  }
  GuardedDate.prototype = OrigDate.prototype;
  Object.setPrototypeOf(GuardedDate, OrigDate);
  GuardedDate.now = function now() {
    if (isGuarded()) {
      record("Date.now");
      return FIXED_EPOCH_MS;
    }
    return OrigDate.now();
  };
  GuardedDate.parse = OrigDate.parse;
  GuardedDate.UTC = OrigDate.UTC;
  globalThis.Date = GuardedDate;

  // 2. performance.now
  const origPerfNow = globalThis.performance.now.bind(globalThis.performance);
  globalThis.performance.now = function now() {
    if (isGuarded()) {
      record("performance.now");
      return 0;
    }
    return origPerfNow();
  };
  try {
    const perfHooks = require("node:perf_hooks");
    if (perfHooks?.performance && perfHooks.performance !== globalThis.performance) {
      const origHookPerfNow = perfHooks.performance.now.bind(perfHooks.performance);
      perfHooks.performance.now = function now() {
        if (isGuarded()) {
          record("performance.now");
          return 0;
        }
        return origHookPerfNow();
      };
    }
  } catch {
    // Ignore if unavailable
  }

  // 3. Math.random
  const origMathRandom = Math.random;
  Math.random = function random() {
    if (isGuarded()) {
      record("Math.random");
      return 0.5;
    }
    return origMathRandom();
  };

  // 4. process.env
  const origEnv = process.env;
  const envProxy = new Proxy(origEnv, {
    get(target, prop, receiver) {
      if (isGuarded()) {
        if (typeof prop === "string") {
          record(`process.env.${prop}`);
          return undefined;
        }
        return undefined;
      }
      return Reflect.get(target, prop, receiver);
    },
    has(target, prop) {
      if (isGuarded()) {
        record("process.env");
        return false;
      }
      return Reflect.has(target, prop);
    },
    ownKeys(target) {
      if (isGuarded()) {
        record("process.env");
        return [];
      }
      return Reflect.ownKeys(target);
    },
    getOwnPropertyDescriptor(target, prop) {
      if (isGuarded()) {
        record("process.env");
        return undefined;
      }
      return Reflect.getOwnPropertyDescriptor(target, prop);
    },
    set(target, prop, value) {
      if (isGuarded()) {
        record("process.env");
        return true;
      }
      target[prop] = value;
      return true;
    },
    deleteProperty(target, prop) {
      if (isGuarded()) {
        record("process.env");
        return true;
      }
      delete target[prop];
      return true;
    },
  });
  Object.defineProperty(process, "env", {
    configurable: false,
    enumerable: true,
    get() {
      return envProxy;
    },
  });

  // 5. process.hrtime, process.exit, process.abort
  const origHrtime = process.hrtime;
  const origHrtimeBigInt = process.hrtime.bigint?.bind(process.hrtime);
  const guardedHrtime = function hrtime(...args) {
    if (isGuarded()) {
      record("process.hrtime");
      return [0, 0];
    }
    return origHrtime(...args);
  };
  if (origHrtimeBigInt) {
    guardedHrtime.bigint = function bigint() {
      if (isGuarded()) {
        record("process.hrtime.bigint");
        return 0n;
      }
      return origHrtimeBigInt();
    };
  }
  process.hrtime = guardedHrtime;

  const origExit = process.exit.bind(process);
  process.exit = function exit(code) {
    if (isGuarded()) {
      record("process.exit");
      throw new AmbientBlockedError("process.exit");
    }
    return origExit(code);
  };

  if (typeof process.abort === "function") {
    const origAbort = process.abort.bind(process);
    process.abort = function abort() {
      if (isGuarded()) {
        record("process.abort");
        throw new AmbientBlockedError("process.abort");
      }
      return origAbort();
    };
  }

  // 6. crypto random APIs (stubbed deterministically)
  try {
    const cryptoMod = require("node:crypto");
    const origRandomBytes = cryptoMod.randomBytes;
    cryptoMod.randomBytes = function randomBytes(size, cb) {
      if (isGuarded()) {
        record("crypto.randomBytes");
        const buf = Buffer.alloc(size, 0);
        if (typeof cb === "function") {
          cb(null, buf);
          return;
        }
        return buf;
      }
      return origRandomBytes.apply(this, arguments);
    };
    const origRandomUUID = cryptoMod.randomUUID;
    if (origRandomUUID) {
      cryptoMod.randomUUID = function randomUUID(...args) {
        if (isGuarded()) {
          record("crypto.randomUUID");
          return "00000000-0000-4000-8000-000000000000";
        }
        return origRandomUUID.apply(this, args);
      };
    }
    const origRandomInt = cryptoMod.randomInt;
    if (origRandomInt) {
      cryptoMod.randomInt = function randomInt(min, max, cb) {
        if (isGuarded()) {
          record("crypto.randomInt");
          const val = typeof max === "number" ? min : 0;
          if (typeof max === "function") {
            max(null, val);
            return;
          }
          if (typeof cb === "function") {
            cb(null, val);
            return;
          }
          return val;
        }
        return origRandomInt.apply(this, arguments);
      };
    }
  } catch {
    // Ignore
  }

  if (globalThis.crypto && typeof globalThis.crypto.getRandomValues === "function") {
    const origGetRandomValues = globalThis.crypto.getRandomValues.bind(globalThis.crypto);
    globalThis.crypto.getRandomValues = function getRandomValues(arr) {
      if (isGuarded()) {
        record("crypto.getRandomValues");
        arr.fill(0);
        return arr;
      }
      return origGetRandomValues(arr);
    };
  }
  if (globalThis.crypto && typeof globalThis.crypto.randomUUID === "function") {
    const origWebUUID = globalThis.crypto.randomUUID.bind(globalThis.crypto);
    globalThis.crypto.randomUUID = function randomUUID() {
      if (isGuarded()) {
        record("crypto.randomUUID");
        return "00000000-0000-4000-8000-000000000000";
      }
      return origWebUUID();
    };
  }

  // 7. Block global fetch
  if (typeof globalThis.fetch === "function") {
    const origFetch = globalThis.fetch;
    globalThis.fetch = function fetch(...args) {
      if (isGuarded()) {
        record("fetch");
        throw new AmbientBlockedError("fetch");
      }
      return origFetch.apply(this, args);
    };
  }

  // 8. Block CJS builtin I/O modules + syncBuiltinESMExports()
  const BLOCKED_MODULES = [
    "fs",
    "fs/promises",
    "net",
    "http",
    "https",
    "http2",
    "dgram",
    "dns",
    "dns/promises",
    "tls",
    "child_process",
    "worker_threads",
    "cluster",
  ];

  function patchModuleObject(modObj, label, visited = new Set()) {
    if (!modObj || typeof modObj !== "object" || visited.has(modObj)) return;
    visited.add(modObj);
    for (const key of Object.keys(modObj)) {
      const desc = Object.getOwnPropertyDescriptor(modObj, key);
      if (!desc) continue;
      if (desc.get && !desc.set) continue;
      const val = desc.value;
      if (typeof val === "function") {
        if (!desc.writable && !desc.configurable) continue;
        const origFn = val;
        const sourceName = `${label}.${key}`;
        const wrapped = function (...args) {
          if (isGuarded()) {
            record(sourceName);
            throw new AmbientBlockedError(sourceName);
          }
          if (new.target) {
            return Reflect.construct(origFn, args, new.target);
          }
          return origFn.apply(this, args);
        };
        if (origFn.prototype) {
          wrapped.prototype = origFn.prototype;
        }
        try {
          Object.defineProperty(modObj, key, {
            value: wrapped,
            writable: true,
            enumerable: desc.enumerable,
            configurable: true,
          });
        } catch {
          // Ignore non-redefinable properties
        }
      }
    }
  }

  for (const modName of BLOCKED_MODULES) {
    try {
      const modObj = require(`node:${modName}`);
      patchModuleObject(modObj, modName);
      if (modName === "fs" && modObj.promises) {
        patchModuleObject(modObj.promises, "fs.promises");
      }
      if (modName === "dns" && modObj.promises) {
        patchModuleObject(modObj.promises, "dns.promises");
      }
    } catch {
      // Module unavailable on this platform
    }
  }

  module.syncBuiltinESMExports();

  // 9. Capture stdout during guarded calls so implementation console.log never leaks
  const origStdoutWrite = process.stdout.write.bind(process.stdout);
  process.stdout.write = function write(chunk, encoding, cb) {
    if (isGuarded()) {
      const text = typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8");
      stdoutChunks.push(text);
      if (typeof encoding === "function") encoding();
      else if (typeof cb === "function") cb();
      return true;
    }
    return origStdoutWrite(chunk, encoding, cb);
  };

  return {
    origReadFileSync,
    origReadSync,
    origWriteSync,
    origExit,
    beginCall() {
      violations = [];
      stdoutChunks = [];
      pausedDepth = 0;
      active = true;
    },
    endCall() {
      active = false;
      pausedDepth = 0;
      return {
        violations: [...violations],
        stdout: stdoutChunks.join(""),
      };
    },
    pauseGuards(fn) {
      pausedDepth++;
      try {
        return fn();
      } finally {
        pausedDepth--;
      }
    },
  };
}

// Defense in depth: freeze relevant globals and prototypes in the subject before importing user code.
// Seals Object.prototype against adding new properties (like `.toJSON`) while keeping existing
// Object.prototype/Error.prototype properties writable to avoid strict-mode override mistakes.
export function freezeSubjectGlobals() {
  const require = createRequire(import.meta.url);
  const targets = [
    JSON,
    Reflect,
    Math,
    Date,
    Object,
    Array,
    Array.prototype,
    Map,
    Map.prototype,
    Set,
    Set.prototype,
    String.prototype,
    Number.prototype,
    Boolean.prototype,
    BigInt.prototype,
    Buffer,
    Buffer.prototype,
    Uint8Array.prototype,
    Object.getPrototypeOf(new Set().values()),
    Object.getPrototypeOf(new Map().entries()),
    Object.getPrototypeOf([].values()),
  ];
  try {
    const wt = require("node:worker_threads");
    if (wt?.MessagePort?.prototype) {
      targets.push(wt.MessagePort.prototype);
    }
  } catch {
    // Ignore if unavailable
  }
  for (const obj of targets) {
    try {
      Object.freeze(obj);
    } catch {
      // Ignore non-freezable host objects
    }
  }
  try {
    Object.preventExtensions(Object.prototype);
  } catch {
    // Ignore
  }
}
