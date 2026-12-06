const path = require("node:path");

const CODE_LENS_COMMAND = "phpLs.showLocations";
const DOWNLOAD_URL = "https://github.com/wudi/php-rs/releases";

const DIAGNOSTIC_KEYS = [
  "undefinedClass",
  "undefinedFunction",
  "undefinedMember",
  "undefinedVariable",
  "undefinedProperty",
  "undefinedConstant",
  "undefinedClassConstant",
  "typeErrors",
  "returnTypes",
  "phpdocTypes",
  "deprecatedSymbols",
  "unreachableCode",
];

const DEFAULTS = {
  indexVendor: true,
  exclude: [".git", "node_modules"],
  extensions: ["php", "inc", "phtml", "module", "install", "profile", "theme", "engine"],
  maxIndexFiles: 20000,
  maxFileSize: 2097152,
  phpVersion: "8.5",
  shortOpenTag: true,
  formattingLayout: false,
  formattingEmbedded: false,
  builtins: true,
};

function expandPath(value, workspaceFolder, home) {
  let result = String(value ?? "").trim();
  if (result.endsWith(" --stdio")) {
    result = result.slice(0, -" --stdio".length).trim();
  }
  if (result === "~") {
    result = home;
  } else if (result.startsWith("~/")) {
    result = path.join(home, result.slice(2));
  }
  if (workspaceFolder) {
    result = result.replaceAll("${workspaceFolder}", workspaceFolder);
  }
  return result;
}

function stringList(value, fallback) {
  return Array.isArray(value) && value.every((item) => typeof item === "string")
    ? value
    : fallback;
}

function positiveInteger(value, fallback) {
  return Number.isSafeInteger(value) && value > 0 ? value : fallback;
}

function diagnostics(value) {
  const source = value && typeof value === "object" ? value : {};
  return Object.fromEntries(
    DIAGNOSTIC_KEYS.map((key) => [key, source[key] === true]),
  );
}

function inlayHints(value) {
  const source = value && typeof value === "object" ? value : {};
  return {
    parameterNames: source.parameterNames !== false,
    closureParameterTypes: source.closureParameterTypes !== false,
    returnTypes: source.returnTypes === true,
  };
}

function serverSettings(values, codeLensEnabled) {
  const settings = {
    indexVendor: values.indexVendor !== false,
    exclude: stringList(values.exclude, DEFAULTS.exclude),
    extensions: stringList(values.extensions, DEFAULTS.extensions),
    maxIndexFiles: positiveInteger(values.maxIndexFiles, DEFAULTS.maxIndexFiles),
    maxFileSize: positiveInteger(values.maxFileSize, DEFAULTS.maxFileSize),
    phpVersion: typeof values.phpVersion === "string"
      ? values.phpVersion.trim() || DEFAULTS.phpVersion
      : DEFAULTS.phpVersion,
    shortOpenTag: values.shortOpenTag !== false,
    formattingLayout: values.formattingLayout === true,
    formattingEmbedded: values.formattingEmbedded === true,
    diagnostics: diagnostics(values.diagnostics),
    inlayHints: inlayHints(values.inlayHints),
    builtins: values.builtins !== false,
  };
  if (typeof values.documentRoot === "string" && values.documentRoot.trim()) {
    settings.documentRoot = values.documentRoot.trim();
  }
  if (codeLensEnabled) {
    settings.codeLensCommand = CODE_LENS_COMMAND;
  }
  return settings;
}

function resolveExecutable({
  explicitPath,
  legacyPath,
  bundledPath,
  workspaceFolders,
  pathEntries,
  home,
  exists,
}) {
  const folder = workspaceFolders[0];
  const explicit = expandPath(explicitPath, folder, home);
  if (explicit) {
    return exists(explicit)
      ? { command: explicit }
      : { error: `php-rs: language server not found at ${explicit}` };
  }

  const legacy = expandPath(legacyPath, folder, home);
  if (legacy) {
    return exists(legacy)
      ? { command: legacy }
      : { error: `php-rs: language server not found at ${legacy}` };
  }

  if (bundledPath && exists(bundledPath)) {
    return { command: bundledPath };
  }

  for (const root of workspaceFolders) {
    const candidate = path.join(root, "target", "release", "php-ls");
    if (exists(candidate)) {
      return { command: candidate };
    }
  }

  for (const directory of pathEntries) {
    const candidate = path.join(directory, "php-ls");
    if (exists(candidate)) {
      return { command: candidate };
    }
  }

  return {
    error:
      "php-rs: cannot find php-ls. Set phpLs.serverPath to the executable.",
  };
}

module.exports = {
  CODE_LENS_COMMAND,
  DEFAULTS,
  DOWNLOAD_URL,
  expandPath,
  resolveExecutable,
  serverSettings,
};
