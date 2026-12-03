async function runPhp(module, shim, { args = [], stdin = "" }) {
  const { ConsoleStdout, File, OpenFile, WASI } = shim;
  const streams = [[], []];
  const decoders = streams.map(() => new TextDecoder("utf-8", { ignoreBOM: true }));
  const fds = [
    new OpenFile(new File(new TextEncoder().encode(stdin))),
    ...streams.map((stream, i) => new ConsoleStdout(bytes => {
      stream.push(decoders[i].decode(bytes, { stream: true }));
    })),
  ];
  const wasi = new WASI(["php-rs-wasi", ...args], [], fds);
  const instance = await WebAssembly.instantiate(module, {
    wasi_snapshot_preview1: wasi.wasiImport,
  });
  const exitCode = wasi.start(instance);
  const [stdout, stderr] = streams.map((stream, i) => {
    stream.push(decoders[i].decode());
    return stream.join("");
  });
  return { exitCode, stdout, stderr };
}

self.onmessage = async ({ data: commands }) => {
  try {
    const [response, shim] = await Promise.all([
      fetch("../../target/wasm32-wasip1/release/php-rs-wasi.wasm"),
      import("../../target/wasi-browser/node_modules/@bjorn3/browser_wasi_shim/dist/index.js")
        .catch(() => {
          throw new Error("Cannot load the WASI shim. Run the npm install command in the README.");
        }),
    ]);
    if (!response.ok) {
      throw new Error(`Cannot load php-rs-wasi.wasm (HTTP ${response.status}). Build it with scripts/build_wasi.sh.`);
    }
    const module = await WebAssembly.compile(await response.arrayBuffer());
    const results = [];
    for (const command of commands) {
      results.push(await runPhp(module, shim, command));
    }
    self.postMessage({ results });
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
