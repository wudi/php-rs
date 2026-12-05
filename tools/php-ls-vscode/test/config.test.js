const assert = require("node:assert/strict");
const test = require("node:test");
const {
  CODE_LENS_COMMAND,
  DOWNLOAD_URL,
  expandPath,
  resolveExecutable,
  serverSettings,
} = require("../src/config");

test("uses the public php-rs download page", () => {
  assert.equal(DOWNLOAD_URL, "https://github.com/wudi/php-rs");
});

test("expands a portable server path and removes a trailing transport flag", () => {
  assert.equal(
    expandPath(
      "${workspaceFolder}/target/release/php-ls --stdio",
      "/work/php-rs",
      "/home/dev",
    ),
    "/work/php-rs/target/release/php-ls",
  );
  assert.equal(expandPath("~/bin/php-ls", undefined, "/home/dev"), "/home/dev/bin/php-ls");
});

test("server settings use the server's names and omit disabled commands", () => {
  const settings = serverSettings(
    {
      indexVendor: false,
      exclude: ["vendor"],
      maxIndexFiles: 10,
      documentRoot: "  public  ",
      diagnostics: { undefinedFunction: true, typeErrors: "yes" },
      inlayHints: { returnTypes: true, parameterNames: false },
    },
    false,
  );

  assert.equal(settings.indexVendor, false);
  assert.deepEqual(settings.exclude, ["vendor"]);
  assert.equal(settings.maxIndexFiles, 10);
  assert.equal(settings.maxFileSize, 2097152);
  assert.equal(settings.documentRoot, "public");
  assert.equal(settings.diagnostics.undefinedFunction, true);
  assert.equal(settings.diagnostics.typeErrors, false);
  assert.equal(settings.inlayHints.parameterNames, false);
  assert.equal(settings.inlayHints.closureParameterTypes, true);
  assert.equal(settings.inlayHints.returnTypes, true);
  assert.equal(settings.codeLensCommand, undefined);
});

test("code lens uses the editor command only when enabled", () => {
  assert.equal(serverSettings({}, true).codeLensCommand, CODE_LENS_COMMAND);
});

test("an explicit missing server path is reported without searching elsewhere", () => {
  const seen = [];
  const result = resolveExecutable({
    explicitPath: "/missing/php-ls",
    legacyPath: "/legacy/php-ls",
    workspaceFolders: ["/work"],
    pathEntries: ["/usr/bin"],
    home: "/home/dev",
    exists(candidate) {
      seen.push(candidate);
      return candidate === "/usr/bin/php-ls";
    },
  });

  assert.deepEqual(result, {
    error: "php-rs: language server not found at /missing/php-ls",
  });
  assert.deepEqual(seen, ["/missing/php-ls"]);
});

test("resolution falls back from the workspace binary to PATH", () => {
  const result = resolveExecutable({
    explicitPath: "",
    legacyPath: "",
    workspaceFolders: ["/work/framework"],
    pathEntries: ["/opt/bin"],
    home: "/home/dev",
    exists: (candidate) => candidate === "/opt/bin/php-ls",
  });

  assert.deepEqual(result, { command: "/opt/bin/php-ls" });
});
