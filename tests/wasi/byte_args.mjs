import { readFileSync } from "node:fs";
import { WASI } from "node:wasi";

// Wasmtime's CLI accepts UTF-8 arguments. Supply raw WASI arguments here
// while letting Node handle the remaining WASI Preview 1 imports.
const [modulePath, ...encodedArgs] = process.argv.slice(2);
const args = [Buffer.from("php-rs-wasi"), ...encodedArgs.map((arg) => Buffer.from(arg, "hex"))];
const wasi = new WASI({
  version: "preview1",
  preopens: { ".": process.cwd() },
  returnOnExit: true,
});
const imports = wasi.getImportObject();
let memory;

imports.wasi_snapshot_preview1.args_sizes_get = (argc, size) => {
  const data = new DataView(memory.buffer);
  data.setUint32(argc, args.length, true);
  data.setUint32(size, args.reduce((total, arg) => total + arg.length + 1, 0), true);
  return 0;
};
imports.wasi_snapshot_preview1.args_get = (argv, start) => {
  const data = new DataView(memory.buffer);
  const bytes = new Uint8Array(memory.buffer);
  let offset = start;
  for (const [index, arg] of args.entries()) {
    data.setUint32(argv + index * 4, offset, true);
    bytes.set(arg, offset);
    offset += arg.length;
    bytes[offset++] = 0;
  }
  return 0;
};

const module = await WebAssembly.compile(readFileSync(modulePath));
const instance = await WebAssembly.instantiate(module, imports);
memory = instance.exports.memory;
process.exitCode = wasi.start(instance);
