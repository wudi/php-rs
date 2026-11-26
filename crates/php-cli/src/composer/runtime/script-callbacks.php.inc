namespace Composer\Script {
    final class ScriptEvents
    {
        public const PRE_INSTALL_CMD = 'pre-install-cmd';
        public const POST_INSTALL_CMD = 'post-install-cmd';
        public const PRE_UPDATE_CMD = 'pre-update-cmd';
        public const POST_UPDATE_CMD = 'post-update-cmd';
        public const PRE_STATUS_CMD = 'pre-status-cmd';
        public const POST_STATUS_CMD = 'post-status-cmd';
        public const PRE_AUTOLOAD_DUMP = 'pre-autoload-dump';
        public const POST_AUTOLOAD_DUMP = 'post-autoload-dump';
        public const POST_ROOT_PACKAGE_INSTALL = 'post-root-package-install';
        public const POST_CREATE_PROJECT_CMD = 'post-create-project-cmd';
        public const PRE_ARCHIVE_CMD = 'pre-archive-cmd';
        public const POST_ARCHIVE_CMD = 'post-archive-cmd';
    }

    class Event extends \Composer\EventDispatcher\Event
    {
        public function __construct(
            string $name,
            array $args,
            array $flags,
            private bool $dev,
            private \Composer\IO\IOInterface $io,
            private ?\Composer\EventDispatcher\Event $origin = null,
        ) {
            parent::__construct($name, $args, $flags);
        }

        public function isDevMode(): bool { return $this->dev; }
        public function getIO(): \Composer\IO\IOInterface { return $this->io; }
        public function getOriginatingEvent(): ?\Composer\EventDispatcher\Event { return $this->origin; }

        public function getComposer(): \Composer\Composer
        {
            return \PhpRs\Composer\ScriptCallbacks::composer();
        }
    }
}

namespace PhpRs\Composer {
    use Composer\Package\CompletePackage;
    use Composer\Plugin\Capability\CommandProvider;
    use Composer\Plugin\PluginEvents;
    use Composer\Plugin\PostFileDownloadEvent;
    use Composer\Plugin\PreFileDownloadEvent;
    use Symfony\Component\Console\Application;
    use Symfony\Component\Console\Command\Command;
    use Symfony\Component\Console\Input\ArgvInput;
    use Symfony\Component\Console\Input\StringInput;
    use Symfony\Component\Console\Output\ConsoleOutput;

    final class ScriptIO extends \Composer\IO\BaseIO
    {
        private bool $interactive = false;
        private int $verbosity = self::NORMAL;

        public function __construct(private bool $quiet, bool $interactive = false, int $verbosity = self::NORMAL)
        {
            $this->interactive = $interactive;
            $this->verbosity = $quiet ? self::QUIET : $verbosity;
        }

        public static function stripTags(string $text): string
        {
            return (string) preg_replace('#</?(?:info|comment|question|error|warning|fg=[^>]+|bg=[^>]+|options=[^>]+)?>#', '', $text);
        }

        public function isInteractive(): bool { return $this->interactive; }
        public function isVerbose(): bool { return $this->verbosity >= self::VERBOSE; }
        public function isVeryVerbose(): bool { return $this->verbosity >= self::VERY_VERBOSE; }
        public function isDebug(): bool { return $this->verbosity >= self::DEBUG; }
        public function isDecorated(): bool { return false; }

        public function write($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= $this->verbosity) {
                foreach ((array) $messages as $message) {
                    echo self::stripTags((string) $message), $newline ? "\n" : '';
                }
            }
        }

        public function writeError($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= $this->verbosity) {
                $stderr = fopen('php://stderr', 'wb');
                if ($stderr) {
                    foreach ((array) $messages as $message) {
                        fwrite($stderr, self::stripTags((string) $message) . ($newline ? "\n" : ''));
                    }
                    fclose($stderr);
                }
            }
        }

        public function writeRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= $this->verbosity) {
                foreach ((array) $messages as $message) {
                    echo (string) $message, $newline ? "\n" : '';
                }
            }
        }

        public function writeErrorRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= $this->verbosity) {
                $stderr = fopen('php://stderr', 'wb');
                if ($stderr) {
                    foreach ((array) $messages as $message) {
                        fwrite($stderr, (string) $message . ($newline ? "\n" : ''));
                    }
                    fclose($stderr);
                }
            }
        }

        public function overwrite($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL): void
        {
            $this->write($messages, $newline, $verbosity);
        }

        public function overwriteError($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL): void
        {
            $this->writeError($messages, $newline, $verbosity);
        }

        public function ask(string $question, $default = null)
        {
            if (!$this->interactive) {
                return $default;
            }
            $this->writeError($question, false);
            $line = fgets(STDIN);
            if ($line === false) {
                return $default;
            }
            $trimmed = trim($line);
            return $trimmed === '' ? $default : $trimmed;
        }

        public function askConfirmation(string $question, bool $default = true): bool
        {
            $answer = $this->ask($question, $default ? 'y' : 'n');
            return is_string($answer) ? (bool) preg_match('/^y/i', $answer) : (bool) $answer;
        }

        public function askAndValidate(string $question, callable $validator, ?int $attempts = null, $default = null)
        {
            $tries = 0;
            while ($attempts === null || $tries < $attempts) {
                $tries++;
                try {
                    return $validator($this->ask($question, $default));
                } catch (\Throwable $e) {
                    $this->writeError($e->getMessage());
                    if (!$this->interactive) {
                        throw $e;
                    }
                }
            }
            throw new \RuntimeException('Aborted after too many invalid attempts.');
        }

        public function askAndHideAnswer(string $question)
        {
            return $this->ask($question);
        }

        public function select(string $question, array $choices, $default, $attempts = false, string $errorMessage = 'Value "%s" is invalid', bool $multiselect = false)
        {
            return $this->ask($question, $default);
        }
    }

    final class ScriptCallbacks
    {
        private static ?\Composer\Autoload\ClassLoader $loader = null;
        private static array $events = [];
        private static array $afterScripts = [];
        private static ?\Composer\Composer $composer = null;
        private static ?ScriptIO $io = null;
        private static array $downloadManagerActions = [];

        public static function composer(): \Composer\Composer
        {
            return self::$composer ??= new \Composer\Composer();
        }

        public static function io(?bool $quiet = null): ScriptIO
        {
            if ($quiet !== null) {
                self::$io = new ScriptIO($quiet);
            }
            return self::$io ??= new ScriptIO(false);
        }

        public static function recordDownloadManagerAction(string $action, string $package, string $targetDir): void
        {
            self::$downloadManagerActions[] = ['action' => $action, 'package' => $package, 'target' => $targetDir];
        }

        public static function plugins(string $operation, string $json, bool $quiet): ?string
        {
            try {
                if ($operation === 'activate') {
                    (new \Composer\Installer())->invoke(static function () use ($json, $quiet): void {
                        ScriptPlugins::activate($json, $quiet);
                    });
                } else {
                    foreach (json_decode($json, true, 512, JSON_THROW_ON_ERROR) as [$name, $uninstall]) {
                        ScriptPlugins::remove($name, $uninstall, $quiet);
                    }
                }
            } catch (\Throwable $exception) {
                return $exception->getMessage();
            }
            return null;
        }

        public static function findClassFile(string $class)
        {
            return self::$loader?->findFile($class);
        }

        public static function load(string $vendor, string $json): void
        {
            if (self::$loader !== null) {
                self::$loader->unregister();
            }
            $map = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
            $loader = new \Composer\Autoload\ClassLoader($vendor);
            foreach ($map['psr0'] as $prefix => $paths) {
                $loader->add($prefix, $paths);
            }
            foreach ($map['psr4'] as $prefix => $paths) {
                $loader->addPsr4($prefix, $paths);
            }
            $loader->addClassMap($map['classes']);
            $loader->register(true);
            self::$loader = $loader;
        }

        public static function finish(int $id): void
        {
            unset(self::$events[$id], self::$afterScripts[$id]);
        }

        public static function hasPackageListeners(): bool
        {
            $dispatcher = self::composer()->getEventDispatcher();
            foreach (['install', 'update', 'uninstall'] as $operation) {
                if ($dispatcher->hasListeners('pre-package-' . $operation)
                    || $dispatcher->hasListeners('post-package-' . $operation)) {
                    return true;
                }
            }
            return false;
        }

        public static function hasDownloadListeners(): bool
        {
            $dispatcher = self::composer()->getEventDispatcher();
            return $dispatcher->hasListeners(PluginEvents::PRE_FILE_DOWNLOAD)
                || $dispatcher->hasListeners(PluginEvents::POST_FILE_DOWNLOAD);
        }

        public static function preFileDownload(string $json): string
        {
            try {
                $data = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
                $type = $data['type'];
                $context = $type === 'package' && is_array($data['context'])
                    ? CompletePackage::fromData($data['context'])
                    : $data['context'];
                $http = self::composer()->getLoop()->getHttpDownloader();
                $event = new PreFileDownloadEvent(
                    PluginEvents::PRE_FILE_DOWNLOAD,
                    $http,
                    $data['url'],
                    $type,
                    $context,
                );
                if (!empty($data['transport_options']) && is_array($data['transport_options'])) {
                    $event->setTransportOptions($data['transport_options']);
                }
                self::composer()->getEventDispatcher()->dispatch(PluginEvents::PRE_FILE_DOWNLOAD, $event);
                $transportOptions = $event->getTransportOptions();
                if ($context instanceof CompletePackage) {
                    $pkgOpts = $context->getTransportOptions();
                    if ($pkgOpts !== []) {
                        $transportOptions = array_replace_recursive($pkgOpts, $transportOptions);
                    }
                }
                return json_encode([
                    'ok' => true,
                    'url' => $event->getProcessedUrl(),
                    'cache_key' => $event->getCustomCacheKey(),
                    'transport_options' => $transportOptions,
                ], JSON_THROW_ON_ERROR);
            } catch (\Throwable $e) {
                return json_encode(['ok' => false, 'error' => $e->getMessage()], JSON_THROW_ON_ERROR);
            }
        }

        public static function postFileDownload(string $json): string
        {
            try {
                $data = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
                $type = $data['type'];
                $context = $type === 'package' && is_array($data['context'])
                    ? CompletePackage::fromData($data['context'])
                    : $data['context'];
                $event = new PostFileDownloadEvent(
                    PluginEvents::POST_FILE_DOWNLOAD,
                    $data['file_name'] ?? null,
                    $data['checksum'] ?? null,
                    $data['url'],
                    $type,
                    $context,
                );
                self::composer()->getEventDispatcher()->dispatch(PluginEvents::POST_FILE_DOWNLOAD, $event);
                return json_encode(['ok' => true], JSON_THROW_ON_ERROR);
            } catch (\Throwable $e) {
                return json_encode(['ok' => false, 'error' => $e->getMessage()], JSON_THROW_ON_ERROR);
            }
        }

        public static function hasCustomInstallers(): bool
        {
            return self::composer()->getInstallationManager()->hasCustomInstallers();
        }

        public static function resolveInstallPath(string $packageJson): string
        {
            try {
                $data = json_decode($packageJson, true, 512, JSON_THROW_ON_ERROR);
                $package = CompletePackage::fromData($data);
                $mgr = self::composer()->getInstallationManager();
                $custom = $mgr->getCustomInstaller($package->getType());
                if ($custom === null) {
                    return json_encode(['ok' => true, 'custom' => false, 'path' => null], JSON_THROW_ON_ERROR);
                }
                $path = $custom->getInstallPath($package);
                return json_encode([
                    'ok' => true,
                    'custom' => true,
                    'path' => $path,
                ], JSON_THROW_ON_ERROR);
            } catch (\Throwable $e) {
                return json_encode(['ok' => false, 'error' => $e->getMessage()], JSON_THROW_ON_ERROR);
            }
        }

        public static function customInstallOp(string $op, string $json): string
        {
            try {
                $data = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
                $mgr = self::composer()->getInstallationManager();
                $repo = self::composer()->getRepositoryManager()->getLocalRepository();
                self::$downloadManagerActions = [];
                if ($op === 'update') {
                    $initial = CompletePackage::fromData($data['initial']);
                    $target = CompletePackage::fromData($data['target']);
                    $custom = $mgr->getCustomInstaller($target->getType());
                    if ($custom !== null) {
                        $custom->update($repo, $initial, $target);
                    }
                } elseif ($op === 'install') {
                    $package = CompletePackage::fromData($data['package']);
                    $custom = $mgr->getCustomInstaller($package->getType());
                    if ($custom !== null) {
                        $custom->install($repo, $package);
                    }
                } elseif ($op === 'uninstall') {
                    $package = CompletePackage::fromData($data['package']);
                    $custom = $mgr->getCustomInstaller($package->getType());
                    if ($custom !== null) {
                        $custom->uninstall($repo, $package);
                    }
                }
                return json_encode(['ok' => true, 'actions' => self::$downloadManagerActions], JSON_THROW_ON_ERROR);
            } catch (\Throwable $e) {
                return json_encode(['ok' => false, 'error' => $e->getMessage()], JSON_THROW_ON_ERROR);
            }
        }

        public static function discoverPluginCommands(): string
        {
            try {
                $mgr = self::composer()->getPluginManager();
                $providers = $mgr->getPluginCapabilities(CommandProvider::class);
                $commands = [];
                foreach ($providers as $provider) {
                    foreach ($provider->getCommands() as $cmd) {
                        if ($cmd instanceof Command && $cmd->getName() !== null) {
                            $commands[] = [
                                'name' => $cmd->getName(),
                                'description' => $cmd->getDescription(),
                                'aliases' => $cmd->getAliases(),
                                'hidden' => $cmd->isHidden(),
                            ];
                        }
                    }
                }
                return json_encode(['ok' => true, 'commands' => $commands], JSON_THROW_ON_ERROR);
            } catch (\Throwable $e) {
                return json_encode(['ok' => false, 'error' => $e->getMessage()], JSON_THROW_ON_ERROR);
            }
        }

        public static function runPluginCommand(string $name, string $argsJson): int
        {
            $args = json_decode($argsJson, true, 512, JSON_THROW_ON_ERROR);
            $mgr = self::composer()->getPluginManager();
            $providers = $mgr->getPluginCapabilities(CommandProvider::class);
            $app = new \Composer\Console\Application();
            $target = null;
            foreach ($providers as $provider) {
                foreach ($provider->getCommands() as $cmd) {
                    if ($cmd instanceof Command && $cmd->getName() !== null) {
                        $app->add($cmd);
                        if ($cmd->getName() === $name || in_array($name, $cmd->getAliases(), true)) {
                            $target = $cmd;
                        }
                    }
                }
            }
            if ($target === null) {
                return 127;
            }
            array_unshift($args, 'composer');
            $input = new ArgvInput($args);
            $output = new ConsoleOutput();
            return $target->run($input, $output);
        }

        public static function runCommandClass(string $className, string $json): int
        {
            $context = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
            [, $event] = self::event($context);
            $io = $event->getIO();
            $name = $event->getName();
            if (!class_exists($className) || !is_a($className, Command::class, true)) {
                return 254;
            }
            $reserved = str_replace('-', '_', strtoupper($name));
            if (defined('Composer\\Script\\ScriptEvents::' . $reserved)) {
                $io->writeError("You cannot bind $name to a Command class, use a non-reserved name");
                return 0;
            }
            try {
                $app = new Application();
                $app->setCatchExceptions(false);
                $app->setCatchErrors(false);
                $app->setAutoExit(false);
                $cmd = new $className($name);
                $app->addCommand($cmd);
                $app->setDefaultCommand((string) $cmd->getName(), true);
                $flags = $event->getFlags();
                $inputStr = $flags['script-alias-input'] ?? implode(' ', array_map('escapeshellarg', $event->getArguments()));
                $code = $app->run(new StringInput($inputStr), new ConsoleOutput());
                return $code === 0 ? 0 : 4;
            } catch (\Throwable $e) {
                $io->writeError("Script $className handling the $name event terminated with an exception");
                $io->writeError($e->getMessage());
                return 4;
            }
        }

        public static function beginPackageOperations(string $json): void
        {
            PackageCallbacks::begin($json);
        }

        public static function applyPackageOperation(int $index): void
        {
            PackageCallbacks::apply($index);
        }

        public static function hasListeners(string $name): bool
        {
            return self::composer()->getEventDispatcher()->hasListeners($name);
        }

        public static function beginListeners(string $json): int
        {
            $context = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
            [$id, $event] = self::event($context);
            [$before, $after] = self::composer()->getEventDispatcher()->splitListeners($event->getName());
            self::$afterScripts[$id] = $after;
            return self::listeners($event, $before);
        }

        public static function endListeners(int $id): int
        {
            return self::listeners(self::$events[$id], self::$afterScripts[$id]);
        }

        public static function listeners(\Composer\EventDispatcher\Event $event, array $listeners): int
        {
            $failed = false;
            foreach ($listeners as $listener) {
                try {
                    if ($listener($event) === false) {
                        $failed = true;
                    }
                } catch (\Throwable $exception) {
                    $event->getIO()->writeError($exception->getMessage());
                    return 4;
                }
                if ($event->isPropagationStopped()) {
                    break;
                }
            }
            return ($failed ? 1 : 0) | ($event->isPropagationStopped() ? 2 : 0);
        }

        private static function event(array $context): array
        {
            $origin = null;
            foreach ($context['events'] as $item) {
                $id = $item['id'];
                $event = self::$events[$id] ??= isset($item['operation'])
                    ? PackageCallbacks::event($item['operation'], $item['name'], $context['dev'], $context['quiet'])
                    : new \Composer\Script\Event(
                        $item['name'],
                        $item['arguments'],
                        $item['flags'],
                        $context['dev'],
                        self::io($context['quiet']),
                        $origin,
                    );
                $origin ??= $event;
            }
            return [$id, $event];
        }

        public static function run(string $handler, string $json): int
        {
            $context = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
            [, $event] = self::event($context);
            $io = $event->getIO();
            $name = $event->getName();
            [$class] = explode('::', $handler, 2);
            if (!class_exists($class)) {
                $io->writeError("Class $class is not autoloadable, can not call $name script");
                return 0;
            }
            if (!is_callable($handler)) {
                $io->writeError("Method $handler is not callable, can not call $name script");
                return 0;
            }
            if ($context['echo']) {
                $io->writeError("> $handler");
            }
            try {
                $failed = $handler($event) === false;
            } catch (\Throwable $exception) {
                $io->writeError("Script $handler handling the $name event terminated with an exception");
                $io->writeError($exception->getMessage());
                return 4;
            }
            return ($failed ? 1 : 0) | ($event->isPropagationStopped() ? 2 : 0);
        }
    }
}
