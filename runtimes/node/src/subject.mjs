// Isolated SUBJECT child process.
//
// Runs on its own main thread (isMainThread === true) with no access to the referee's memory,
// nonce, result fd, contract IR, port logs, or input snapshots.
// Communicates synchronously with the referee over dedicated pipe descriptors:
//   fd 3: referee -> subject (4-byte BE length prefix + UTF-8 JSON)
//   fd 4: subject -> referee (4-byte BE length prefix + UTF-8 JSON)

import fs from "node:fs";
import module from "node:module";
import process from "node:process";
import { fileURLToPath, pathToFileURL } from "node:url";
import { freezeSubjectGlobals, installAmbientGuards } from "./sandbox.mjs";
import {
  MAX_WIRE_BYTES,
  capturedJsonParse,
  capturedJsonStringify,
  decodeWire,
  encodeThrown,
  encodeWire,
} from "./wire.mjs";

const FD_IN = 3;
const FD_OUT = 4;

// Capture all IPC and Buffer intrinsics before installing guards or importing user code.
const _readSync = fs.readSync.bind(fs);
const _writeSync = fs.writeSync.bind(fs);
const _bufAllocUnsafe = Buffer.allocUnsafe;
const _bufFrom = Buffer.from;
const _bufWriteUInt32BE = Buffer.prototype.writeUInt32BE;
const _bufReadUInt32BE = Buffer.prototype.readUInt32BE;
const _bufToString = Buffer.prototype.toString;
const _ObjectFreeze = Object.freeze;
const _ArrayPush = Array.prototype.push;
const _ReflectApply = Reflect.apply;

function readExact(fd, len) {
  const buf = _bufAllocUnsafe(len);
  let off = 0;
  while (off < len) {
    let n;
    try {
      n = _readSync(fd, buf, off, len - off, null);
    } catch (err) {
      if (err && (err.code === "EAGAIN" || err.code === "EINTR")) continue;
      return null;
    }
    if (n <= 0) return null;
    off += n;
  }
  return buf;
}

function writeAll(fd, buf) {
  let off = 0;
  while (off < buf.length) {
    let n;
    try {
      n = _writeSync(fd, buf, off, buf.length - off);
    } catch (err) {
      if (err && (err.code === "EAGAIN" || err.code === "EINTR")) continue;
      throw err;
    }
    if (n <= 0) throw new Error("IPC write returned 0");
    off += n;
  }
}

function sendFrame(obj) {
  const payload = _bufFrom(capturedJsonStringify(obj), "utf8");
  const hdr = _bufAllocUnsafe(4);
  _ReflectApply(_bufWriteUInt32BE, hdr, [payload.length, 0]);
  writeAll(FD_OUT, hdr);
  writeAll(FD_OUT, payload);
}

function recvFrame() {
  const hdr = readExact(FD_IN, 4);
  if (!hdr) return null;
  const len = _ReflectApply(_bufReadUInt32BE, hdr, [0]);
  if (len === 0 || len > MAX_WIRE_BYTES) {
    return null;
  }
  const body = readExact(FD_IN, len);
  if (!body) return null;
  return capturedJsonParse(_ReflectApply(_bufToString, body, ["utf8"]));
}

// Desugar TypeScript constructor parameter properties when Node's built-in strip-only loader rejects them.
function desugarTsParamProperties(source) {
  const re = /\bconstructor\s*\(([^)]*)\)\s*\{/g;
  let out = "";
  let last = 0;
  let m;
  while ((m = re.exec(source)) !== null) {
    const params = m[1];
    if (!/\b(?:public|private|protected|readonly)\s+/.test(params)) continue;
    const parts = splitTopLevelCommas(params);
    const assignments = [];
    const cleaned = parts.map((part) => {
      const pm = part.match(/^\s*(?:(?:public|private|protected|readonly)\s+)+([A-Za-z_$][A-Za-z0-9_$]*)/);
      if (pm) {
        assignments.push(`this.${pm[1]} = ${pm[1]};`);
        return part.replace(/\b(?:public|private|protected|readonly)\s+/g, "");
      }
      return part;
    });
    if (assignments.length === 0) continue;
    const bodyStart = m.index + m[0].length;
    const rest = source.slice(bodyStart);
    const superMatch = rest.match(/^(\s*super\s*\([^)]*\)\s*;?)/);
    out += source.slice(last, m.index);
    out += `constructor(${cleaned.join(",")}) {`;
    if (superMatch) {
      out += `${superMatch[1]} ${assignments.join(" ")}`;
      last = bodyStart + superMatch[1].length;
    } else {
      out += ` ${assignments.join(" ")}`;
      last = bodyStart;
    }
  }
  out += source.slice(last);
  return out;
}

function splitTopLevelCommas(str) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (ch === "(" || ch === "[" || ch === "{" || ch === "<") depth++;
    else if (ch === ")" || ch === "]" || ch === "}" || ch === ">") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      parts.push(str.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(str.slice(start));
  return parts;
}

const sandbox = installAmbientGuards({
  onAmbient(source) {
    // Notify the referee immediately so ambient touches cannot be concealed if the call later crashes.
    try {
      sendFrame({ t: "ambient", source });
    } catch {
      // Ignore write errors if channel closed
    }
  },
});

if (typeof module.registerHooks === "function") {
  module.registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith(".ts") && url.startsWith("file://")) {
        try {
          return nextLoad(url, context);
        } catch (err) {
          if (err && err.code === "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX") {
            const raw = sandbox.origReadFileSync(fileURLToPath(url), "utf8");
            const desugared = desugarTsParamProperties(raw);
            const stripped = module.stripTypeScriptTypes(desugared, { mode: "strip" });
            return { format: "module", source: stripped, shortCircuit: true };
          }
          throw err;
        }
      }
      return nextLoad(url, context);
    },
  });
}

// Wait for init message from referee specifying implPath and expected exports.
const initMsg = recvFrame();
if (!initMsg || initMsg.t !== "init" || typeof initMsg.implPath !== "string") {
  sandbox.origExit(2);
}

freezeSubjectGlobals();

let implModule;
try {
  implModule = await import(pathToFileURL(initMsg.implPath).href);
} catch (err) {
  sendFrame({
    t: "import_error",
    message: `Failed to import ${initMsg.implPath}: ${err?.message || String(err)}`,
    stack: err?.stack ? String(err.stack).split("\n").slice(0, 6).join("\n") : null,
  });
  sandbox.origExit(0);
}

const exportsMap = Object.create(null);
const foundExports = [];
const wantedNames = Array.isArray(initMsg.exportNames) ? initMsg.exportNames : [];
for (let i = 0; i < wantedNames.length; i++) {
  const exportName = wantedNames[i];
  if (typeof implModule[exportName] === "function") {
    exportsMap[exportName] = implModule[exportName];
    _ReflectApply(_ArrayPush, foundExports, [exportName]);
  } else if (implModule.default && typeof implModule.default[exportName] === "function") {
    exportsMap[exportName] = implModule.default[exportName].bind(implModule.default);
    _ReflectApply(_ArrayPush, foundExports, [exportName]);
  }
}

sendFrame({
  t: "ready",
  exports: foundExports,
});

function buildPortProxy(portSpec) {
  const proxy = Object.create(null);
  const paramName = portSpec.paramName;
  const methods = portSpec.methods;
  for (let i = 0; i < methods.length; i++) {
    const jsMethodName = methods[i];
    proxy[jsMethodName] = function (...rawCallArgs) {
      return sandbox.pauseGuards(() => {
        const wireArgs = [];
        for (let j = 0; j < rawCallArgs.length; j++) {
          _ReflectApply(_ArrayPush, wireArgs, [encodeWire(rawCallArgs[j])]);
        }
        sendFrame({
          t: "port_call",
          param: paramName,
          method: jsMethodName,
          args: wireArgs,
        });
        const reply = recvFrame();
        if (!reply || reply.t !== "port_ret") {
          throw new Error("Protocol error waiting for port_ret");
        }
        return decodeWire(reply.value);
      });
    };
  }
  return _ObjectFreeze(proxy);
}

// Synchronous request loop: executes one function call at a time.
while (true) {
  const msg = recvFrame();
  if (!msg || msg.t === "shutdown") {
    break;
  }
  if (msg.t !== "call") {
    break;
  }

  const implFn = exportsMap[msg.exportName];
  if (typeof implFn !== "function") {
    sendFrame({
      t: "call_ret",
      outcome: "missing",
      message: `Exported function '${msg.exportName}' not found`,
      argsAfter: [],
      ambient: [],
      stdout: "",
    });
    continue;
  }

  // Reconstruct call argument array: non-port values decoded from wire + port proxies.
  const decodedNonPort = [];
  for (let i = 0; i < msg.args.length; i++) {
    _ReflectApply(_ArrayPush, decodedNonPort, [decodeWire(msg.args[i])]);
  }

  const portMap = Object.create(null);
  for (let i = 0; i < msg.ports.length; i++) {
    const p = msg.ports[i];
    portMap[p.paramIndex] = buildPortProxy(p);
  }

  const totalParams = decodedNonPort.length + msg.ports.length;
  const jsArgs = [];
  let nonPortIdx = 0;
  for (let i = 0; i < totalParams; i++) {
    if (portMap[i]) {
      _ReflectApply(_ArrayPush, jsArgs, [portMap[i]]);
    } else {
      _ReflectApply(_ArrayPush, jsArgs, [decodedNonPort[nonPortIdx++]]);
    }
  }

  let threw = false;
  let thrownVal = null;
  let rawResult = undefined;
  let ambientInfo;

  sandbox.beginCall();
  try {
    rawResult = _ReflectApply(implFn, undefined, jsArgs);
  } catch (err) {
    threw = true;
    thrownVal = err;
  } finally {
    ambientInfo = sandbox.endCall();
  }

  // Re-encode live post-call non-port arguments so the referee checks V_INPUT_MUTATED and mut params.
  const argsAfter = [];
  for (let i = 0; i < decodedNonPort.length; i++) {
    _ReflectApply(_ArrayPush, argsAfter, [encodeWire(decodedNonPort[i])]);
  }

  if (threw) {
    const ambientBlocked = Boolean(thrownVal && typeof thrownVal === "object" && thrownVal.$writAmbient);
    if (ambientBlocked) {
      sendFrame({
        t: "call_ret",
        outcome: "ambient_blocked",
        argsAfter,
        ambient: ambientInfo.violations,
        stdout: ambientInfo.stdout,
      });
    } else {
      sendFrame({
        t: "call_ret",
        outcome: "throw",
        thrown: encodeThrown(thrownVal),
        argsAfter,
        ambient: ambientInfo.violations,
        stdout: ambientInfo.stdout,
      });
    }
  } else {
    sendFrame({
      t: "call_ret",
      outcome: "return",
      result: encodeWire(rawResult),
      argsAfter,
      ambient: ambientInfo.violations,
      stdout: ambientInfo.stdout,
    });
  }
}

sandbox.origExit(0);
