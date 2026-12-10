// Referee-side async bridge to an isolated SUBJECT child process.
//
// Security properties:
// - The implementation runs in a separate OS child process (`src/subject.mjs`), never in a
//   worker thread sharing memory with the referee.
// - The subject never receives the nonce, result fd, contract IR, port logs, or input snapshots.
// - Port calls are proxied synchronously from the subject back to the referee, where all port
//   fakes, call logs, model state, and source schedules live.
// - Every frame from the subject is strictly size-limited and type-directed validated.
// - Subject death, malformed/oversized frames, or timeout always produce a violation, never pass.

import { spawn } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import {
  extractErrorVariant,
  isPortType,
  jsMatchesSnapshot,
  jsToWritChecked,
  mapIdentifier,
  snapshotJs,
  writToJs,
} from "./boundary.mjs";
import { WritEvalError } from "./eval.mjs";
import { createPortFake } from "./ports.mjs";
import { renderRawJsValue } from "./render.mjs";
import {
  MAX_WIRE_BYTES,
  WireLimitError,
  WireProtocolError,
  decodeWire,
  encodeWire,
} from "./wire.mjs";

const SUBJECT_PATH = fileURLToPath(new URL("./subject.mjs", import.meta.url));
const RUNTIME_DIR = path.resolve(path.dirname(SUBJECT_PATH), "..");
const MAX_PORT_CALLS_PER_CALL = 10_000;
const MAX_STDERR_BYTES = 64 * 1024;
const MAX_STDOUT_BYTES = 64 * 1024;

function extractAllowFsReadFlags(execArgv, extraDirs) {
  const dirs = new Set();
  for (let i = 0; i < execArgv.length; i++) {
    const a = execArgv[i];
    if (a.startsWith("--allow-fs-read=")) {
      dirs.add(a.slice("--allow-fs-read=".length));
    } else if (a === "--allow-fs-read" && i + 1 < execArgv.length) {
      dirs.add(execArgv[++i]);
    }
  }
  for (const d of extraDirs) {
    if (d) dirs.add(d);
  }
  return Array.from(dirs).map((d) => `--allow-fs-read=${d}`);
}

function buildSubjectExecArgs(implPath, root) {
  const args = [];
  // When the referee runs under Node's --permission model, pass --permission and ONLY read
  // allowlists to the subject (never --allow-child-process, --allow-worker, --allow-fs-write,
  // or --allow-net).
  const hasPerm = Boolean(process.permission) || process.execArgv.includes("--permission");
  if (hasPerm) {
    args.push("--permission");
    const extraDirs = [RUNTIME_DIR, root, path.dirname(implPath)];
    args.push(...extractAllowFsReadFlags(process.execArgv, extraDirs));
  }
  args.push(SUBJECT_PATH);
  return args;
}

function buildCleanEnv() {
  return {
    PATH: process.env.PATH || "/usr/bin:/bin",
    HOME: process.env.HOME || "",
    TMPDIR: process.env.TMPDIR || "",
  };
}

function buildIsolatedStdio(resultFd) {
  // fd 0: /dev/null
  // fd 1: subject stdout pipe
  // fd 2: subject stderr pipe
  // fd 3: parent -> subject protocol pipe
  // fd 4: subject -> parent protocol pipe
  // Any higher fd equal to the referee's resultFd is explicitly overwritten with /dev/null.
  const stdio = ["ignore", "pipe", "pipe", "pipe", "pipe"];
  if (typeof resultFd === "number" && Number.isInteger(resultFd) && resultFd > 4 && resultFd < 1024) {
    while (stdio.length <= resultFd) {
      stdio.push("ignore");
    }
  }
  return stdio;
}

function emptyViolationResponse(outcome, extra = {}) {
  return {
    timedOut: false,
    ambientViolations: [],
    ambientBlocked: false,
    stdout: "",
    portViews: {},
    renderedPortCalls: [],
    observedSourceReturns: {},
    nonAuditSinkCalled: false,
    nonAuditStateChanged: false,
    undeclaredEffects: [],
    portBadArg: null,
    mutatedParams: [],
    outcome,
    writResult: null,
    rawResultRendered: null,
    raisedVariant: null,
    undeclaredRaiseCode: null,
    crashMessage: null,
    shapeError: null,
    postMutArgs: {},
    evalError: null,
    ...extra,
  };
}

export class SubjectRunner {
  constructor({ implPath, root = null, ir, naming, timeoutMs, resultFd = null }) {
    this.implPath = implPath;
    this.root = root || path.dirname(implPath);
    this.ir = ir;
    this.naming = naming;
    this.timeoutMs = timeoutMs;
    this.resultFd = resultFd;

    this.child = null;
    this.buf = Buffer.alloc(0);
    this.frameQueue = [];
    this.pendingWaiter = null;
    this.deadReason = null;
    this.stderrBuf = "";
    this.callStdoutBuf = "";
    this.missingExports = {};
    this.foundExports = new Set();
    this.importError = null;
  }

  _ownExportSpecs() {
    const fnToExport = {};
    const exportNames = [];
    for (const fnName of Object.keys(this.ir.fns || {})) {
      const origin = this.ir.origins?.[fnName];
      if (origin && origin !== this.ir.module) continue;
      const exportName = mapIdentifier(fnName, this.naming);
      fnToExport[fnName] = exportName;
      if (!exportNames.includes(exportName)) exportNames.push(exportName);
    }
    return { fnToExport, exportNames };
  }

  _failWaiter(err) {
    if (this.pendingWaiter) {
      const w = this.pendingWaiter;
      this.pendingWaiter = null;
      w.reject(err);
    }
  }

  _killChild(reason) {
    if (!this.deadReason) this.deadReason = reason || "subject terminated";
    const c = this.child;
    this.child = null;
    this.buf = Buffer.alloc(0);
    this.frameQueue = [];
    if (c) {
      try {
        c.stdio[3]?.destroy();
      } catch {
        // Ignore
      }
      try {
        c.stdio[4]?.destroy();
      } catch {
        // Ignore
      }
      try {
        c.kill("SIGKILL");
      } catch {
        // Ignore
      }
    }
    this._failWaiter(new Error(this.deadReason));
  }

  _sendFrame(obj) {
    if (!this.child || !this.child.stdio[3] || this.child.stdio[3].destroyed) {
      throw new Error(this.deadReason || "subject channel closed");
    }
    const payload = Buffer.from(JSON.stringify(obj), "utf8");
    const hdr = Buffer.allocUnsafe(4);
    hdr.writeUInt32BE(payload.length, 0);
    this.child.stdio[3].write(Buffer.concat([hdr, payload]));
  }

  _nextFrame(deadlineMs) {
    if (this.frameQueue.length > 0) {
      return Promise.resolve(this.frameQueue.shift());
    }
    if (this.deadReason || !this.child) {
      return Promise.reject(new Error(this.deadReason || "subject process is not running"));
    }
    const remaining = Math.max(1, deadlineMs - performance.now());
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pendingWaiter) {
          this.pendingWaiter = null;
          const err = new Error("timeout");
          err.isTimeout = true;
          reject(err);
        }
      }, remaining);

      this.pendingWaiter = {
        resolve: (msg) => {
          clearTimeout(timer);
          resolve(msg);
        },
        reject: (err) => {
          clearTimeout(timer);
          reject(err);
        },
      };
    });
  }

  _onData(chunk) {
    if (!this.child) return;
    if (this.buf.length + chunk.length > MAX_WIRE_BYTES + 4) {
      // Allow streaming multiple queued messages, but reject if the first pending frame header
      // declares an oversized frame or exceeds buffer cap.
      if (this.buf.length >= 4) {
        const declared = this.buf.readUInt32BE(0);
        if (declared === 0 || declared > MAX_WIRE_BYTES) {
          this._killChild(`subject sent oversized frame (${declared} bytes)`);
          return;
        }
      }
      if (this.buf.length + chunk.length > MAX_WIRE_BYTES * 2) {
        this._killChild("subject exceeded wire buffer limit");
        return;
      }
    }
    this.buf = this.buf.length === 0 ? chunk : Buffer.concat([this.buf, chunk]);

    while (this.buf.length >= 4) {
      const len = this.buf.readUInt32BE(0);
      if (len === 0 || len > MAX_WIRE_BYTES) {
        this._killChild(`subject sent invalid frame length (${len})`);
        return;
      }
      if (this.buf.length < 4 + len) break;
      const bodyStr = this.buf.subarray(4, 4 + len).toString("utf8");
      this.buf = this.buf.subarray(4 + len);
      let msg;
      try {
        msg = JSON.parse(bodyStr);
      } catch (e) {
        this._killChild(`subject sent malformed JSON: ${e.message}`);
        return;
      }
      if (!msg || typeof msg !== "object" || typeof msg.t !== "string") {
        this._killChild("subject sent invalid protocol frame");
        return;
      }
      if (this.pendingWaiter) {
        const w = this.pendingWaiter;
        this.pendingWaiter = null;
        w.resolve(msg);
      } else {
        this.frameQueue.push(msg);
      }
    }
  }

  async start() {
    if (this.child && !this.deadReason) {
      return { ok: true, missingExports: this.missingExports };
    }

    this.buf = Buffer.alloc(0);
    this.frameQueue = [];
    this.pendingWaiter = null;
    this.deadReason = null;
    this.stderrBuf = "";
    this.callStdoutBuf = "";

    const execArgs = buildSubjectExecArgs(this.implPath, this.root);
    const stdio = buildIsolatedStdio(this.resultFd);

    let child;
    try {
      child = spawn(process.execPath, execArgs, {
        stdio,
        env: buildCleanEnv(),
        cwd: this.root,
      });
    } catch (err) {
      this.importError = {
        code: "E_IMPORT",
        message: `Failed to spawn subject process: ${err?.message || String(err)}`,
        detail: err?.code ? { code: err.code } : null,
      };
      return { ok: false, error: this.importError };
    }

    this.child = child;

    child.stdout.on("data", (d) => {
      if (this.child !== child) return;
      if (this.callStdoutBuf.length < MAX_STDOUT_BYTES) {
        this.callStdoutBuf += d.toString("utf8");
      }
    });
    child.stderr.on("data", (d) => {
      if (this.child !== child) return;
      if (this.stderrBuf.length < MAX_STDERR_BYTES) {
        this.stderrBuf += d.toString("utf8");
      }
    });
    child.stdio[4].on("data", (chunk) => {
      if (this.child !== child) return;
      this._onData(chunk);
    });
    child.stdio[4].on("error", (err) => {
      if (this.child !== child) return;
      this._killChild(`subject pipe error: ${err?.message || String(err)}`);
    });
    child.stdio[3].on("error", () => {
      // EPIPE if child dies mid-write; handled by exit event
    });
    child.on("error", (err) => {
      if (this.child !== child) return;
      this._killChild(`subject process error: ${err?.message || String(err)}`);
    });
    child.on("exit", (code, signal) => {
      if (this.child !== child) return;
      const detail = signal ? `signal ${signal}` : `exit code ${code}`;
      this.child = null;
      if (!this.deadReason) {
        this.deadReason = `subject process exited unexpectedly (${detail})`;
      }
      this._failWaiter(new Error(this.deadReason));
    });

    const { fnToExport, exportNames } = this._ownExportSpecs();
    const bootTimeout = Math.max(10_000, this.timeoutMs * 4);
    const deadline = performance.now() + bootTimeout;

    try {
      this._sendFrame({
        t: "init",
        implPath: this.implPath,
        exportNames,
      });
    } catch (err) {
      this._killChild(`failed sending init to subject: ${err.message}`);
      this.importError = {
        code: "E_IMPORT",
        message: `Failed to initialize subject for ${this.implPath}: ${err.message}`,
        detail: this.stderrBuf ? { stderr: this.stderrBuf.slice(0, 1024) } : null,
      };
      return { ok: false, error: this.importError };
    }

    let reply;
    try {
      reply = await this._nextFrame(deadline);
    } catch (err) {
      const timedOut = Boolean(err?.isTimeout);
      this._killChild(timedOut ? `timed out importing ${this.implPath}` : err.message);
      this.importError = {
        code: "E_IMPORT",
        message: timedOut
          ? `Timed out importing ${this.implPath} after ${bootTimeout}ms`
          : `Subject failed while importing ${this.implPath}: ${err.message}`,
        detail: this.stderrBuf ? { stderr: this.stderrBuf.slice(0, 1024) } : null,
      };
      return { ok: false, error: this.importError };
    }

    if (reply.t === "import_error") {
      this._killChild("import_error");
      this.importError = {
        code: "E_IMPORT",
        message: typeof reply.message === "string" ? reply.message : `Failed to import ${this.implPath}`,
        detail: typeof reply.stack === "string" ? { stack: reply.stack } : null,
      };
      return { ok: false, error: this.importError };
    }

    if (reply.t !== "ready" || !Array.isArray(reply.exports)) {
      this._killChild("unexpected init reply from subject");
      this.importError = {
        code: "E_IMPORT",
        message: `Subject sent unexpected init reply while importing ${this.implPath}`,
        detail: null,
      };
      return { ok: false, error: this.importError };
    }

    this.foundExports = new Set(reply.exports.filter((x) => typeof x === "string"));
    this.missingExports = {};
    for (const [fnName, expName] of Object.entries(fnToExport)) {
      if (!this.foundExports.has(expName)) {
        this.missingExports[fnName] = expName;
      }
    }
    return { ok: true, missingExports: this.missingExports };
  }

  async call(fnName, nonPortArgs, portConfigs) {
    if (!this.child || this.deadReason) {
      const boot = await this.start();
      if (!boot.ok) {
        return emptyViolationResponse("crash", {
          crashMessage: boot.error?.message || "subject failed to start",
        });
      }
    }

    const fnDecl = this.ir.fns[fnName];
    const exportName = mapIdentifier(fnName, this.naming);
    const declaredEffects = new Set((fnDecl.effects || []).map((e) => e.name));
    const evalCtxBase = {
      ir: this.ir,
      locals: {},
      params: {},
      oldParams: {},
      fnCaller: null,
    };

    // Build pre-call snapshots and wire args in the REFEREE (subject never holds snapshots).
    const wireNonPortArgs = [];
    const nonMutSnapshots = []; // { argIdx, name, snap }
    const mutParams = []; // { argIdx, name, ty }
    const portFakes = Object.create(null);
    const portDescriptors = [];
    const sharedRenderedCalls = [];

    let nonPortIdx = 0;
    for (let paramIdx = 0; paramIdx < fnDecl.params.length; paramIdx++) {
      const param = fnDecl.params[paramIdx];
      const pName = param.name.name;
      if (isPortType(param.ty, this.ir)) {
        const portDecl = this.ir.ports[param.ty.name.name];
        const fake = createPortFake({
          paramName: pName,
          portDecl,
          portConfig: portConfigs[pName],
          ir: this.ir,
          naming: this.naming,
          isDeclaredEffect: declaredEffects.has(pName),
          onAmbientPause: (fn) => fn(),
          sharedRenderedCalls,
        });
        portFakes[pName] = { fake, portDecl };
        portDescriptors.push({
          paramIndex: paramIdx,
          paramName: pName,
          methods: portDecl.methods.map((m) => mapIdentifier(m.name.name, this.naming)),
        });
      } else {
        const writArg = nonPortArgs[nonPortIdx];
        const jsVal = writToJs(writArg, param.ty, this.ir, this.naming);
        wireNonPortArgs.push(encodeWire(jsVal));
        if (param.mutable) {
          mutParams.push({ argIdx: nonPortIdx, name: pName, ty: param.ty });
        } else {
          nonMutSnapshots.push({ argIdx: nonPortIdx, name: pName, snap: snapshotJs(jsVal) });
        }
        nonPortIdx++;
      }
    }

    this.callStdoutBuf = "";
    const deadline = performance.now() + this.timeoutMs;
    const refereeAmbient = [];
    let portCallCount = 0;

    try {
      this._sendFrame({
        t: "call",
        exportName,
        args: wireNonPortArgs,
        ports: portDescriptors,
      });
    } catch (err) {
      this._killChild(`failed sending call to subject: ${err.message}`);
      return emptyViolationResponse("crash", {
        crashMessage: `Subject communication failure: ${err.message}`,
      });
    }

    let finalMsg = null;
    while (true) {
      let msg;
      try {
        msg = await this._nextFrame(deadline);
      } catch (err) {
        if (err?.isTimeout) {
          this._killChild("call timed out");
          return emptyViolationResponse("timeout", {
            timedOut: true,
            ambientViolations: [...refereeAmbient],
            stdout: this.callStdoutBuf,
            renderedPortCalls: sharedRenderedCalls,
          });
        }
        this._killChild(err?.message || "subject died during call");
        return emptyViolationResponse("crash", {
          ambientViolations: [...refereeAmbient],
          stdout: this.callStdoutBuf,
          renderedPortCalls: sharedRenderedCalls,
          crashMessage: err?.message || "subject process crashed",
        });
      }

      if (msg.t === "ambient") {
        if (typeof msg.source === "string" && msg.source.length <= 256 && refereeAmbient.length < 64) {
          refereeAmbient.push(msg.source);
        }
        continue;
      }

      if (msg.t === "port_call") {
        portCallCount++;
        if (portCallCount > MAX_PORT_CALLS_PER_CALL) {
          this._killChild("exceeded max port calls per invocation");
          return emptyViolationResponse("crash", {
            ambientViolations: [...refereeAmbient],
            renderedPortCalls: sharedRenderedCalls,
            crashMessage: `Exceeded maximum port calls (${MAX_PORT_CALLS_PER_CALL}) in one call`,
          });
        }
        const entry = typeof msg.param === "string" ? portFakes[msg.param] : null;
        if (!entry || typeof msg.method !== "string" || !Array.isArray(msg.args)) {
          this._killChild("invalid port_call message from subject");
          return emptyViolationResponse("crash", {
            ambientViolations: [...refereeAmbient],
            renderedPortCalls: sharedRenderedCalls,
            crashMessage: "Subject sent invalid port_call frame",
          });
        }
        const methodFn = entry.fake.fakeObj[msg.method];
        if (typeof methodFn !== "function") {
          this._killChild(`unknown port method ${msg.param}.${msg.method}`);
          return emptyViolationResponse("crash", {
            ambientViolations: [...refereeAmbient],
            renderedPortCalls: sharedRenderedCalls,
            crashMessage: `Subject invoked unknown port method ${msg.param}.${msg.method}`,
          });
        }

        let decodedArgs;
        try {
          decodedArgs = msg.args.map((a) => decodeWire(a, { untrusted: true }));
        } catch (err) {
          if (err instanceof WireProtocolError) {
            this._killChild(`invalid port_call argument wire encoding: ${err.message}`);
            return emptyViolationResponse("crash", {
              ambientViolations: [...refereeAmbient],
              renderedPortCalls: sharedRenderedCalls,
              crashMessage: `Protocol error in port call args: ${err.message}`,
            });
          }
          // WireLimitError on port call arg -> treat as V_SHAPE
          decodedArgs = msg.args.map(() => undefined);
        }

        let retJs;
        try {
          retJs = methodFn(...decodedArgs);
        } catch (err) {
          if (err instanceof WritEvalError) {
            // Model port body hit contract evaluation error -> surface E_EVAL
            this._killChild("eval error in model port");
            return emptyViolationResponse("return", {
              evalError: { message: err.message, span: err.span, line: err.line },
            });
          }
          this._killChild(`port fake error: ${err?.message || String(err)}`);
          return emptyViolationResponse("crash", {
            crashMessage: `Port execution failed: ${err?.message || String(err)}`,
          });
        }

        try {
          this._sendFrame({ t: "port_ret", value: encodeWire(retJs) });
        } catch (err) {
          this._killChild(`failed sending port_ret: ${err.message}`);
          return emptyViolationResponse("crash", {
            crashMessage: `Subject channel closed during port_ret: ${err.message}`,
          });
        }
        continue;
      }

      if (msg.t === "call_ret") {
        finalMsg = msg;
        break;
      }

      // Any unexpected frame type is a protocol violation -> kill subject & fail.
      this._killChild(`unexpected frame type '${msg.t}' from subject`);
      return emptyViolationResponse("crash", {
        ambientViolations: [...refereeAmbient],
        renderedPortCalls: sharedRenderedCalls,
        crashMessage: `Subject sent unexpected protocol frame '${msg.t}'`,
      });
    }

    // Collect referee-owned port snapshots (subject cannot touch these!).
    const portViews = {};
    const observedSourceReturns = {};
    let nonAuditSinkCalled = false;
    let nonAuditStateChanged = false;
    const undeclaredEffects = [];
    let portBadArg = null;

    for (const [pName, { fake }] of Object.entries(portFakes)) {
      const snap = fake.getSnapshot();
      portViews[pName] = snap.portView;
      observedSourceReturns[pName] = snap.observedSourceReturns;
      if (snap.nonAuditSinkCalled) nonAuditSinkCalled = true;
      if (snap.stateChanged) nonAuditStateChanged = true;
      if (snap.undeclaredEffectCalled) undeclaredEffects.push(pName);
      if (snap.badArgViolation && !portBadArg) portBadArg = snap.badArgViolation;
    }

    // Merge ambient violations from both immediate notifications and call_ret.
    const ambientViolations = [...refereeAmbient];
    if (Array.isArray(finalMsg.ambient)) {
      for (const s of finalMsg.ambient) {
        if (typeof s === "string" && s.length <= 256 && ambientViolations.length < 64) {
          ambientViolations.push(s);
        }
      }
    }

    const stdoutStr =
      (typeof finalMsg.stdout === "string" ? finalMsg.stdout.slice(0, MAX_STDOUT_BYTES) : "") +
      this.callStdoutBuf;

    // Validate argsAfter from subject and check V_INPUT_MUTATED in the REFEREE.
    if (!Array.isArray(finalMsg.argsAfter) || finalMsg.argsAfter.length !== nonPortArgs.length) {
      this._killChild("missing or invalid argsAfter in call_ret");
      return emptyViolationResponse("crash", {
        ambientViolations,
        stdout: stdoutStr,
        portViews,
        renderedPortCalls: sharedRenderedCalls,
        observedSourceReturns,
        nonAuditSinkCalled,
        nonAuditStateChanged,
        undeclaredEffects,
        crashMessage: "Subject returned invalid post-call argument snapshot",
      });
    }

    const decodedArgsAfter = [];
    for (let i = 0; i < finalMsg.argsAfter.length; i++) {
      try {
        decodedArgsAfter.push(decodeWire(finalMsg.argsAfter[i], { untrusted: true }));
      } catch (err) {
        if (err instanceof WireProtocolError) {
          this._killChild(`malformed argsAfter[${i}]: ${err.message}`);
          return emptyViolationResponse("crash", {
            ambientViolations,
            stdout: stdoutStr,
            portViews,
            renderedPortCalls: sharedRenderedCalls,
            observedSourceReturns,
            crashMessage: `Subject returned malformed argsAfter[${i}]: ${err.message}`,
          });
        }
        // WireLimitError on a mutated argument -> definitely mutated!
        decodedArgsAfter.push(Symbol("wire_limit_mutated"));
      }
    }

    const mutatedParams = [];
    for (const entry of nonMutSnapshots) {
      if (!jsMatchesSnapshot(decodedArgsAfter[entry.argIdx], entry.snap)) {
        mutatedParams.push(entry.name);
      }
    }

    const response = emptyViolationResponse("return", {
      ambientViolations,
      ambientBlocked: finalMsg.outcome === "ambient_blocked",
      stdout: stdoutStr,
      portViews,
      renderedPortCalls: sharedRenderedCalls,
      observedSourceReturns,
      nonAuditSinkCalled,
      nonAuditStateChanged,
      undeclaredEffects,
      portBadArg,
      mutatedParams,
    });

    if (finalMsg.outcome === "ambient_blocked") {
      response.outcome = "ambient_blocked";
      return response;
    }

    if (finalMsg.outcome === "missing") {
      response.outcome = "crash";
      response.crashMessage = typeof finalMsg.message === "string" ? finalMsg.message : "missing export";
      return response;
    }

    if (finalMsg.outcome === "throw") {
      const thrown = finalMsg.thrown;
      if (!thrown || typeof thrown !== "object") {
        this._killChild("invalid thrown payload in call_ret");
        response.outcome = "crash";
        response.crashMessage = "Subject sent malformed throw payload";
        return response;
      }
      const crashMsg = typeof thrown.message === "string" ? thrown.message : "error";
      const code = typeof thrown.code === "string" ? thrown.code : null;
      const isDeclaredRaise = code !== null && (fnDecl.raises || []).some((r) => r.variant.name === code);

      if (isDeclaredRaise) {
        // Reconstruct a plain object with the thrown error's fields for type-directed extraction.
        const errObj = { code };
        if (Array.isArray(thrown.fields)) {
          for (const pair of thrown.fields) {
            if (!Array.isArray(pair) || pair.length !== 2 || typeof pair[0] !== "string") {
              this._killChild("malformed error fields in call_ret");
              response.outcome = "crash";
              response.crashMessage = "Subject sent malformed error fields";
              return response;
            }
            try {
              errObj[pair[0]] = decodeWire(pair[1], { untrusted: true });
            } catch (err) {
              response.outcome = "raise_shape_error";
              response.shapeError = `error.${pair[0]}: ${err.message}`;
              response.crashMessage = crashMsg;
              return response;
            }
          }
        }
        try {
          const extracted = extractErrorVariant(errObj, code, this.ir, this.naming, evalCtxBase);
          if (!extracted.ok) {
            response.outcome = "raise_shape_error";
            response.shapeError = extracted.reason;
            response.crashMessage = crashMsg;
          } else {
            response.outcome = "declared_raise";
            response.raisedVariant = extracted.value;
          }
        } catch (err) {
          if (err instanceof WritEvalError) {
            response.evalError = { message: err.message, span: err.span, line: err.line };
          } else {
            response.outcome = "crash";
            response.crashMessage = err?.message || crashMsg;
          }
        }
      } else if (code !== null && this.ir.variants && Object.prototype.hasOwnProperty.call(this.ir.variants, code)) {
        response.outcome = "undeclared_raise";
        response.undeclaredRaiseCode = code;
        response.crashMessage = crashMsg;
      } else {
        response.outcome = "crash";
        response.crashMessage = crashMsg;
      }
      return response;
    }

    if (finalMsg.outcome !== "return") {
      this._killChild(`unknown call_ret outcome '${finalMsg.outcome}'`);
      response.outcome = "crash";
      response.crashMessage = `Subject returned unknown outcome '${finalMsg.outcome}'`;
      return response;
    }

    // Normal return: decode wire result with strict limits and validate type-directed in the REFEREE.
    let rawResult;
    try {
      rawResult = decodeWire(finalMsg.result, { untrusted: true });
    } catch (err) {
      if (err instanceof WireProtocolError) {
        this._killChild(`malformed return value wire encoding: ${err.message}`);
        response.outcome = "crash";
        response.crashMessage = `Subject returned malformed wire value: ${err.message}`;
        return response;
      }
      // WireLimitError (e.g. cyclic object, excessive depth/nodes/string size) -> V_SHAPE!
      response.shapeError = `result: ${err.message}`;
      response.rawResultRendered = `<${err.reason || "oversized"}>`;
      return response;
    }

    try {
      const checked = jsToWritChecked(rawResult, fnDecl.ret, this.ir, this.naming, evalCtxBase, "result");
      if (!checked.ok) {
        response.shapeError = checked.reason;
        response.rawResultRendered = renderRawJsValue(rawResult);
      } else {
        response.writResult = checked.value;
      }

      if (!response.shapeError) {
        for (const mp of mutParams) {
          const mRes = jsToWritChecked(
            decodedArgsAfter[mp.argIdx],
            mp.ty,
            this.ir,
            this.naming,
            evalCtxBase,
            mp.name
          );
          if (!mRes.ok) {
            response.shapeError = mRes.reason;
            response.rawResultRendered = renderRawJsValue(rawResult);
            break;
          }
          response.postMutArgs[mp.name] = mRes.value;
        }
      }
    } catch (err) {
      if (err instanceof WritEvalError) {
        response.evalError = { message: err.message, span: err.span, line: err.line };
      } else {
        response.outcome = "crash";
        response.crashMessage = err?.message || String(err);
      }
    }

    return response;
  }

  async close() {
    const c = this.child;
    if (!c) return;
    this.deadReason = "closed";
    try {
      this._sendFrame({ t: "shutdown" });
    } catch {
      // Ignore
    }
    this.child = null;
    this.buf = Buffer.alloc(0);
    this.frameQueue = [];
    this._failWaiter(new Error("runner closed"));
    await new Promise((resolve) => {
      let settled = false;
      const done = () => {
        if (!settled) {
          settled = true;
          clearTimeout(killTimer);
          resolve();
        }
      };
      const killTimer = setTimeout(() => {
        try {
          c.kill("SIGKILL");
        } catch {
          // Ignore
        }
        done();
      }, 200);
      c.once("exit", done);
      try {
        c.stdio[3]?.end();
      } catch {
        // Ignore
      }
    });
  }
}
