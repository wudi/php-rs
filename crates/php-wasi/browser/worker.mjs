import { ConsoleStdout, Directory, File, OpenFile, PreopenDirectory, WASI } from "./wasi-shim/index.js";

const encoder = new TextEncoder();

function bytes(value) {
  if (typeof value === "string") return encoder.encode(value);
  if (value instanceof Uint8Array) return value;
  throw new TypeError("stdin and file contents must be strings or Uint8Array values");
}

function mountFiles(files) {
  const root = new Map();
  const directories = [];
  for (const [path, contents] of Object.entries(files)) {
    const parts = path.split("/");
    if (path.includes("\0") || parts.some(part => part === "" || part === "." || part === "..")) {
      throw new Error(`Invalid file path: ${path}`);
    }

    let entries = root;
    const name = parts.pop();
    for (const part of parts) {
      if (!entries.has(part)) {
        entries.set(part, new Map());
        directories.push([entries, part]);
      }
      const directory = entries.get(part);
      if (!(directory instanceof Map)) throw new Error(`Conflicting file path: ${path}`);
      entries = directory;
    }
    if (entries.has(name)) throw new Error(`Conflicting file path: ${path}`);
    entries.set(name, new File(bytes(contents)));
  }
  // The shim links each child directory to its parent at construction.
  for (const [parent, name] of directories.reverse()) {
    parent.set(name, new Directory(parent.get(name)));
  }
  return new PreopenDirectory(".", root);
}

function captureStream() {
  const chunks = [];
  let length = 0;
  return {
    fd: new ConsoleStdout(chunk => {
      chunks.push(chunk.slice());
      length += chunk.length;
    }),
    collect() {
      const stream = new Uint8Array(length);
      let offset = 0;
      for (const chunk of chunks) {
        stream.set(chunk, offset);
        offset += chunk.length;
      }
      return stream;
    },
  };
}

self.onmessage = async ({ data: { args, stdin, files } }) => {
  try {
    const out = captureStream();
    const err = captureStream();
    const wasi = new WASI(["php-rs-wasi", ...args], [], [
      new OpenFile(new File(bytes(stdin))),
      out.fd,
      err.fd,
      mountFiles(files),
    ]);
    const response = await fetch(new URL("./php-rs-wasi.wasm", import.meta.url));
    if (!response.ok) throw new Error(`Could not load php-rs-wasi.wasm (HTTP ${response.status})`);

    const { instance } = await WebAssembly.instantiate(await response.arrayBuffer(), {
      wasi_snapshot_preview1: wasi.wasiImport,
    });
    const exitCode = wasi.start(instance);
    const stdout = out.collect();
    const stderr = err.collect();
    self.postMessage({ result: { exitCode, stdout, stderr } }, [stdout.buffer, stderr.buffer]);
  } catch (error) {
    self.postMessage({ error: String(error?.message ?? error) });
  }
};
