// Synchronous main-thread bridge to the persistent implementation worker thread.
// Enforces hard per-call timeouts (including synchronous infinite loops) via
// SharedArrayBuffer + Atomics.wait + worker.terminate().

import { MessageChannel, Worker, receiveMessageOnPort } from "node:worker_threads";

const WORKER_URL = new URL("./worker.mjs", import.meta.url);

export class WorkerRunner {
  constructor({ implPath, ir, naming, timeoutMs }) {
    this.implPath = implPath;
    this.ir = ir;
    this.naming = naming;
    this.timeoutMs = timeoutMs;
    this.worker = null;
    this.sab = null;
    this.ctrl = null;
    this.replyPort1 = null;
    this.missingExports = {};
    this.importError = null;
  }

  start() {
    if (this.worker) return { ok: true, missingExports: this.missingExports };

    const sab = new SharedArrayBuffer(4);
    const ctrl = new Int32Array(sab);
    const { port1, port2 } = new MessageChannel();

    const worker = new Worker(WORKER_URL, {
      workerData: {
        implPath: this.implPath,
        ir: this.ir,
        naming: this.naming,
        sab,
        replyPort: port2,
      },
      transferList: [port2],
    });

    const bootTimeout = Math.max(10_000, this.timeoutMs * 4);
    Atomics.store(ctrl, 0, 0);
    const waitRes = Atomics.wait(ctrl, 0, 0, bootTimeout);
    if (waitRes === "timed-out" && Atomics.load(ctrl, 0) !== 1) {
      worker.terminate();
      port1.close();
      this.importError = {
        code: "E_IMPORT",
        message: `Timed out importing ${this.implPath} after ${bootTimeout}ms`,
        detail: null,
      };
      return { ok: false, error: this.importError };
    }

    const msg = receiveMessageOnPort(port1);
    if (!msg || !msg.message) {
      worker.terminate();
      port1.close();
      this.importError = {
        code: "E_IMPORT",
        message: `Worker exited without reply while importing ${this.implPath}`,
        detail: null,
      };
      return { ok: false, error: this.importError };
    }

    if (!msg.message.ready) {
      worker.terminate();
      port1.close();
      this.importError = msg.message.error;
      return { ok: false, error: this.importError };
    }

    this.worker = worker;
    this.sab = sab;
    this.ctrl = ctrl;
    this.replyPort1 = port1;
    this.missingExports = msg.message.missingExports || {};
    return { ok: true, missingExports: this.missingExports };
  }

  call(fnName, nonPortArgs, portConfigs) {
    if (!this.worker) {
      const boot = this.start();
      if (!boot.ok) {
        return { timedOut: false, importError: boot.error };
      }
    }

    Atomics.store(this.ctrl, 0, 0);
    this.worker.postMessage({ fnName, nonPortArgs, portConfigs });
    const waitRes = Atomics.wait(this.ctrl, 0, 0, this.timeoutMs);

    if (Atomics.load(this.ctrl, 0) !== 1) {
      // Timed out (including synchronous infinite loops). Terminate hung worker.
      const hungWorker = this.worker;
      const oldPort = this.replyPort1;
      this.worker = null;
      this.sab = null;
      this.ctrl = null;
      this.replyPort1 = null;
      try {
        oldPort?.close();
      } catch {
        // Ignore
      }
      hungWorker?.terminate();
      return {
        timedOut: true,
        waitRes,
        ambientViolations: [],
        stdout: "",
        renderedPortCalls: [],
        portViews: {},
        observedSourceReturns: {},
      };
    }

    const msg = receiveMessageOnPort(this.replyPort1);
    if (!msg || !msg.message) {
      return { timedOut: true, ambientViolations: [], stdout: "", renderedPortCalls: [], portViews: {} };
    }
    return msg.message;
  }

  async close() {
    const w = this.worker;
    const p = this.replyPort1;
    this.worker = null;
    this.sab = null;
    this.ctrl = null;
    this.replyPort1 = null;
    try {
      p?.close();
    } catch {
      // Ignore
    }
    if (w) {
      await w.terminate();
    }
  }
}
