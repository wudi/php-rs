import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { chromium, firefox, webkit } from "playwright";

const [directory, ...requested] = process.argv.slice(2);
if (!directory) throw new Error("Usage: node tests/wasi/browser.mjs PACKAGE_DIRECTORY [ENGINE...]");
const engines = { chromium, firefox, webkit };
const names = requested.length ? requested : Object.keys(engines);
for (const name of names) assert(Object.hasOwn(engines, name), `Unknown browser engine: ${name}`);

const root = resolve(directory);
const contentTypes = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".wasm": "application/wasm",
};
let wasmResponse;
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  const path = resolve(root, decodeURIComponent(pathname.slice("/package/".length)));
  if (!pathname.startsWith("/package/") || !path.startsWith(root + sep)) {
    response.writeHead(404).end();
    return;
  }
  if (extname(path) === ".wasm" && wasmResponse) {
    response.writeHead(wasmResponse.status, { "Cache-Control": "no-store" }).end(wasmResponse.body);
    return;
  }
  try {
    const content = await readFile(path);
    response.writeHead(200, {
      "Content-Type": contentTypes[extname(path)] || "application/octet-stream",
      "Cache-Control": "no-store",
    }).end(content);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((resolve, reject) => {
  server.once("error", reject);
  server.listen(0, "127.0.0.1", resolve);
});
try {
  for (const name of names) {
    const browser = await engines[name].launch();
    try {
      const page = await browser.newPage();
      await page.goto(`http://127.0.0.1:${server.address().port}/package/index.html`);
      await page.getByRole("button", { name: "Run PHP" }).click();
      await page.waitForFunction(() => document.querySelector("output").value === "Exit code 0");
      assert.equal(await page.locator("#stdout").textContent(), '{"sum":6}\n');

      const results = await page.evaluate(async () => {
        const { runPhp } = await import("./php-rs.mjs");
        const decoder = new TextDecoder();
        async function text(options) {
          const { exitCode, stdout, stderr } = await runPhp(options);
          return [exitCode, decoder.decode(stdout), decoder.decode(stderr)];
        }
        async function error(options) {
          try {
            await runPhp(options);
          } catch (failure) {
            return failure.message;
          }
          return "";
        }
        const file = await text({
          args: ["app/main.php", "hello"],
          files: {
            "app/main.php": `<?php
              require __DIR__ . '/lib/value.php';
              file_put_contents(__DIR__ . '/value.txt', $argv[1] . $suffix);
              echo file_get_contents(__DIR__ . '/value.txt');`,
            "app/lib/value.php": "<?php $suffix = '!';",
          },
        });
        const isolated = await text({ args: ["-r", 'var_dump(file_exists("app/value.txt"));'] });
        const binary = await runPhp({
          args: ["-r", 'echo stream_get_contents(STDIN); fwrite(STDERR, "\\xfe"); exit(7);'],
          stdin: new Uint8Array([0, 255, 128]),
        });
        const fatal = await text({ args: ["-r", 'throw new Exception("browser failure");'] });
        const highExit = await text({ args: ["-r", "exit(126);"] });
        const invalid = await Promise.all(["/a", "a//b", "./a", "../a"].map(path =>
          error({ files: { [path]: "" } })
        ));
        const conflicts = await Promise.all([
          error({ files: { "a": "", "a/b": "" } }),
          error({ files: { "a/b": "", "a": "" } }),
        ]);
        const timeout = await error({ args: ["-r", "while (true) {}"], timeoutMs: 1_000 });
        const recovered = await text({ args: ["-r", 'echo "ready";'] });
        return {
          file, isolated, binary: [binary.exitCode, [...binary.stdout], [...binary.stderr]],
          fatal, highExit, invalid, conflicts, timeout, recovered,
        };
      });

      assert.deepEqual(results.file, [0, "hello!", ""]);
      assert.deepEqual(results.isolated, [0, "bool(false)\n", ""]);
      assert.deepEqual(results.binary, [7, [0, 255, 128], [254]]);
      assert.equal(results.fatal[0], 1);
      assert.match(results.fatal[1], /Uncaught Exception: browser failure/);
      assert.equal(results.fatal[2], "");
      assert.deepEqual(results.highExit, [1, "", ""]);
      for (const error of results.invalid) assert.match(error, /Invalid file path/);
      for (const error of results.conflicts) assert.match(error, /Conflicting file path/);
      assert.match(results.timeout, /timed out after 1000 ms/);
      assert.deepEqual(results.recovered, [0, "ready", ""]);

      wasmResponse = { status: 404 };
      const loadError = await page.evaluate(async () => {
        const { runPhp } = await import("./php-rs.mjs");
        return runPhp().then(() => "", error => error.message);
      });
      assert.match(loadError, /Could not load php-rs-wasi.wasm \(HTTP 404\)/);
      // A minimal module whose _start instruction traps.
      wasmResponse = { status: 200, body: Buffer.from(
        "0061736d01000000010401600000030201000503010001071302065f73746172740000066d656d6f727902000a05010300000b",
        "hex",
      ) };
      const trap = await page.evaluate(async () => {
        const { runPhp } = await import("./php-rs.mjs");
        return runPhp().then(() => "", error => error.message);
      });
      assert.match(trap, /unreachable/i);
      console.log(`PASS ${name} ${browser.version()}`);
    } finally {
      wasmResponse = undefined;
      await browser.close();
    }
  }
} finally {
  await new Promise(resolve => server.close(resolve));
}
