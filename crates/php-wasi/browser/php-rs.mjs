/**
 * Run one php-rs command in a dedicated Worker.
 * @param {{args?: string[], stdin?: string | Uint8Array,
 *          files?: Record<string, string | Uint8Array>, timeoutMs?: number}} [options]
 * @returns {Promise<{exitCode: number, stdout: Uint8Array, stderr: Uint8Array}>}
 */
export async function runPhp({ args = [], stdin = "", files = {}, timeoutMs = 15_000 } = {}) {
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 2_147_483_647) {
    throw new RangeError("timeoutMs must be an integer from 1 to 2147483647");
  }
  if (!Array.isArray(args) || [...args].some(arg => typeof arg !== "string" || arg.includes("\0"))) {
    throw new TypeError("args must be an array of strings without NUL bytes");
  }
  if (files === null || typeof files !== "object" || Array.isArray(files)) {
    throw new TypeError("files must be an object keyed by relative paths");
  }

  const worker = new Worker(new URL("./worker.mjs", import.meta.url), { type: "module" });
  let timer;
  try {
    return await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(new Error(`PHP run timed out after ${timeoutMs} ms`)), timeoutMs);
      worker.onmessage = ({ data }) => {
        if (data.error !== undefined) {
          reject(new Error(data.error));
        } else {
          resolve(data.result);
        }
      };
      worker.onerror = event => {
        event.preventDefault();
        reject(new Error(event.message || "Could not start the php-rs Worker"));
      };
      worker.onmessageerror = () => reject(new Error("Could not read the php-rs Worker result"));
      worker.postMessage({ args, stdin, files });
    });
  } finally {
    clearTimeout(timer);
    worker.terminate();
  }
}
