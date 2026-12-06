const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vscode = require("vscode");
const {
  LanguageClient,
  TransportKind,
} = require("vscode-languageclient/node");
const {
  CODE_LENS_COMMAND,
  DOWNLOAD_URL,
  resolveExecutable,
  serverSettings,
} = require("./config");

// vscode-languageclient appends --stdio for TransportKind.stdio.
// Passing it again makes php-ls exit before initialization.
const REVEAL_OUTPUT_ON_ERROR = 3;

let client;
let output;
let status;
let storagePath;
let bundledPath;
let queue = Promise.resolve();

function enqueue(task) {
  const run = queue.then(task, task);
  queue = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

function configuredValues() {
  const configuration = vscode.workspace.getConfiguration("phpLs");
  return {
    indexVendor: configuration.get("indexVendor"),
    exclude: configuration.get("exclude"),
    extensions: configuration.get("extensions"),
    maxIndexFiles: configuration.get("maxIndexFiles"),
    maxFileSize: configuration.get("maxFileSize"),
    phpVersion: configuration.get("phpVersion"),
    shortOpenTag: configuration.get("shortOpenTag"),
    formattingLayout: configuration.get("formattingLayout"),
    formattingEmbedded: configuration.get("formattingEmbedded"),
    diagnostics: configuration.get("diagnostics"),
    inlayHints: configuration.get("inlayHints"),
    builtins: configuration.get("builtins"),
    documentRoot: configuration.get("documentRoot"),
    codeLens: configuration.get("codeLens") === true,
    serverPath: configuration.get("serverPath"),
  };
}

function executable() {
  const values = configuredValues();
  const legacy = vscode.workspace
    .getConfiguration("phpRs")
    .get("languageServerPath");
  return resolveExecutable({
    explicitPath: values.serverPath,
    legacyPath: typeof legacy === "string" ? legacy : "",
    bundledPath,
    workspaceFolders: (vscode.workspace.workspaceFolders ?? []).map(
      (folder) => folder.uri.fsPath,
    ),
    pathEntries: (process.env.PATH ?? "").split(path.delimiter).filter(Boolean),
    home: os.homedir(),
    exists(candidate) {
      try {
        fs.accessSync(candidate, fs.constants.X_OK);
        return fs.statSync(candidate).isFile();
      } catch {
        return false;
      }
    },
  });
}

function initializationOptions() {
  const values = configuredValues();
  return {
    ...serverSettings(values, values.codeLens),
    storagePath,
  };
}

function refreshStatus(command) {
  const php = vscode.window.activeTextEditor?.document.languageId === "php";
  if (!php) {
    status.hide();
    return;
  }
  const running = client?.isRunning() === true;
  status.text = running ? "$(check) php-ls" : "$(error) php-ls";
  status.backgroundColor = running
    ? undefined
    : new vscode.ThemeColor("statusBarItem.warningBackground");
  status.tooltip = command
    ? `php-rs language server\n${command}`
    : "php-rs language server is not running";
  status.show();
}

async function stopClient() {
  const current = client;
  client = undefined;
  if (!current) {
    return;
  }
  try {
    await current.stop();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    output.info(`Server stop returned: ${message}`);
  }
}

async function startClient() {
  await stopClient();
  const resolved = executable();
  refreshStatus(resolved.command);
  if (!resolved.command) {
    output.error(resolved.error);
    output.info(`Download php-ls: ${DOWNLOAD_URL}`);
    const download = "Download php-ls";
    const open = "Open Settings";
    const choice = await vscode.window.showErrorMessage(
      `${resolved.error}. Download it from ${DOWNLOAD_URL}`,
      download,
      open,
    );
    if (choice === download) {
      await vscode.env.openExternal(vscode.Uri.parse(DOWNLOAD_URL));
    } else if (choice === open) {
      await vscode.commands.executeCommand(
        "workbench.action.openSettings",
        "phpLs.serverPath",
      );
    }
    return;
  }

  fs.mkdirSync(storagePath, { recursive: true });
  output.info(`Starting ${resolved.command}`);
  const folder = vscode.workspace.workspaceFolders?.[0];
  const next = new LanguageClient(
    "phpLs",
    "php-rs Language Server",
    {
      command: resolved.command,
      transport: TransportKind.stdio,
      options: folder ? { cwd: folder.uri.fsPath } : undefined,
    },
    {
      documentSelector: [
        { scheme: "file", language: "php" },
        { scheme: "untitled", language: "php" },
      ],
      initializationOptions: initializationOptions(),
      outputChannel: output,
      revealOutputChannelOn: REVEAL_OUTPUT_ON_ERROR,
      progressOnInitialization: true,
      diagnosticCollectionName: "php-ls",
    },
  );
  client = next;
  try {
    await next.start();
  } catch (error) {
    client = undefined;
    const message = error instanceof Error ? error.message : String(error);
    output.error(message);
    refreshStatus(resolved.command);
    void vscode.window.showErrorMessage(`php-rs: ${message}`);
    return;
  }
  refreshStatus(resolved.command);
}

function sendConfiguration() {
  if (client?.isRunning() !== true) {
    return;
  }
  const values = configuredValues();
  client.sendNotification("workspace/didChangeConfiguration", {
    settings: { phpLs: serverSettings(values, values.codeLens) },
  });
}

function activate(context) {
  output = vscode.window.createOutputChannel("php-rs Language Server", {
    log: true,
  });
  status = vscode.window.createStatusBarItem(
    vscode.StatusBarAlignment.Right,
    100,
  );
  status.name = "php-rs Language Server";
  status.command = "phpLs.showOutput";
  storagePath = (context.storageUri ?? context.globalStorageUri).fsPath;
  bundledPath = context.asAbsolutePath(path.join("bin", "php-ls"));

  context.subscriptions.push(
    output,
    status,
    vscode.commands.registerCommand(CODE_LENS_COMMAND, showLocations),
    vscode.commands.registerCommand("phpLs.restart", () => enqueue(startClient)),
    vscode.commands.registerCommand("phpLs.showOutput", () => output.show(true)),
    vscode.commands.registerCommand("phpLs.clearIndex", () =>
      enqueue(async () => {
        const index = path.join(storagePath, "php-ls-index");
        await fs.promises.rm(index, { recursive: true, force: true });
        output.info(`Removed ${index}`);
        await startClient();
      }),
    ),
    vscode.window.onDidChangeActiveTextEditor(() => {
      refreshStatus(executable().command);
    }),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (
        event.affectsConfiguration("phpLs.serverPath") ||
        event.affectsConfiguration("phpRs.languageServerPath")
      ) {
        enqueue(startClient);
        return;
      }
      if (event.affectsConfiguration("phpLs")) {
        sendConfiguration();
      }
    }),
  );

  return enqueue(startClient);
}

function showLocations(uri, position, locations) {
  const point = (value) => new vscode.Position(value.line, value.character);
  return vscode.commands.executeCommand(
    "editor.action.showReferences",
    vscode.Uri.parse(uri),
    point(position),
    (locations ?? []).map(
      (location) =>
        new vscode.Location(
          vscode.Uri.parse(location.uri),
          new vscode.Range(point(location.range.start), point(location.range.end)),
        ),
    ),
  );
}

function deactivate() {
  return enqueue(stopClient);
}

module.exports = {
  activate,
  deactivate,
};
