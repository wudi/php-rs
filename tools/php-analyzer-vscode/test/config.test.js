const assert = require("node:assert/strict");
const test = require("node:test");
const {
  CODE_LENS_COMMAND,
  DOWNLOAD_URL,
  expandPath,
  resolveExecutable,
  serverSettings,
} = require("../src/config");

test("forwards the project PHP release", () => {
  assert.equal(serverSettings({ phpVersion: " 7.4.33 " }).phpVersion, "7.4.33");
  assert.equal(serverSettings({}).phpVersion, "8.5");
});

test("uses the Drupal index defaults and honors a workspace override", () => {
  const { contributes } = require("../package.json");
  const settings = contributes.configuration.properties["phpAnalyzer.extensions"];
  assert.deepEqual(serverSettings({}).extensions, settings.default);
  assert.ok(settings.default.includes("module"));
  assert.ok(settings.default.includes("install"));
  assert.deepEqual(serverSettings({ extensions: ["php"] }).extensions, ["php"]);
});

test("uses the public php-rs download page", () => {
  assert.equal(DOWNLOAD_URL, "https://github.com/wudi/php-rs/releases");
});

test("expands a portable server path and removes a trailing transport flag", () => {
  assert.equal(
    expandPath(
      "${workspaceFolder}/target/release/php-analyzer --stdio",
      "/work/php-rs",
      "/home/dev",
    ),
    "/work/php-rs/target/release/php-analyzer",
  );
  assert.equal(expandPath("~/bin/php-analyzer", undefined, "/home/dev"), "/home/dev/bin/php-analyzer");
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
    explicitPath: "/missing/php-analyzer",
    workspaceFolders: ["/work"],
    pathEntries: ["/usr/bin"],
    home: "/home/dev",
    exists(candidate) {
      seen.push(candidate);
      return candidate === "/usr/bin/php-analyzer";
    },
  });

  assert.deepEqual(result, {
    error: "php-analyzer: language server not found at /missing/php-analyzer",
  });
  assert.deepEqual(seen, ["/missing/php-analyzer"]);
});

test("resolution falls back from the workspace binary to PATH", () => {
  const result = resolveExecutable({
    explicitPath: "",
    workspaceFolders: ["/work/framework"],
    pathEntries: ["/opt/bin"],
    home: "/home/dev",
    exists: (candidate) => candidate === "/opt/bin/php-analyzer",
  });

  assert.deepEqual(result, { command: "/opt/bin/php-analyzer" });
});

test("a packaged binary takes precedence over workspace and PATH discovery", () => {
  const options = {
    bundledPath: "/extensions/php-rs/bin/php-analyzer",
    workspaceFolders: ["/work/framework"],
    pathEntries: ["/opt/bin"],
    home: "/home/dev",
    exists: () => true,
  };
  assert.deepEqual(resolveExecutable(options), { command: options.bundledPath });
  assert.deepEqual(resolveExecutable({ ...options, explicitPath: "/custom/php-analyzer" }), {
    command: "/custom/php-analyzer",
  });
});
