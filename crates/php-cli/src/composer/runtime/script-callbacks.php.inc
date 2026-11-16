namespace Composer\EventDispatcher {
    class Event
    {
        private bool $stopped = false;

        public function __construct(
            protected string $name,
            protected array $args = [],
            protected array $flags = [],
        ) {}

        public function getName(): string { return $this->name; }
        public function getArguments(): array { return $this->args; }
        public function getFlags(): array { return $this->flags; }
        public function stopPropagation(): void { $this->stopped = true; }
        public function isPropagationStopped(): bool { return $this->stopped; }
    }
}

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
            private \PhpRs\Composer\ScriptIO $io,
            private ?\Composer\EventDispatcher\Event $origin = null,
        ) {
            parent::__construct($name, $args, $flags);
        }

        public function isDevMode(): bool { return $this->dev; }
        public function getIO(): \PhpRs\Composer\ScriptIO { return $this->io; }
        public function getOriginatingEvent(): ?\Composer\EventDispatcher\Event { return $this->origin; }

        public function getComposer(): \Composer\Composer
        {
            return \PhpRs\Composer\ScriptCallbacks::composer();
        }
    }
}

namespace PhpRs\Composer {
    final class ScriptIO implements \Composer\IO\IOInterface
    {
        public function __construct(private bool $quiet) {}
        public function isInteractive(): bool { return false; }
        public function isVerbose(): bool { return false; }
        public function isVeryVerbose(): bool { return false; }
        public function isDebug(): bool { return false; }
        public function isDecorated(): bool { return false; }

        public function write($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= self::NORMAL) {
                foreach ((array) $messages as $message) {
                    echo $message, $newline ? "\n" : '';
                }
            }
        }

        public function writeError($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            if (!$this->quiet && $verbosity <= self::NORMAL) {
                $stderr = fopen('php://stderr', 'wb');
                foreach ((array) $messages as $message) {
                    fwrite($stderr, $message . ($newline ? "\n" : ''));
                }
                fclose($stderr);
            }
        }
    }

    final class ScriptCallbacks
    {
        private static ?\Composer\Autoload\ClassLoader $loader = null;
        private static array $events = [];
        private static array $afterScripts = [];
        private static ?\Composer\Composer $composer = null;

        public static function composer(): \Composer\Composer
        {
            return self::$composer ??= new \Composer\Composer();
        }


        public static function plugins(string $operation, string $json, bool $quiet): ?string
        {
            try {
                if ($operation === 'activate') {
                    ScriptPlugins::activate($json, $quiet);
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
            $loader->register();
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
                        new ScriptIO($context['quiet']),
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
