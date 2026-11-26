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

namespace Composer\IO {
    interface IOInterface
    {
        public const QUIET = 1;
        public const NORMAL = 2;
        public const VERBOSE = 4;
        public const VERY_VERBOSE = 8;
        public const DEBUG = 16;

        public function isInteractive();
        public function isVerbose();
        public function isVeryVerbose();
        public function isDebug();
        public function isDecorated();
        public function write($messages, bool $newline = true, int $verbosity = self::NORMAL);
        public function writeError($messages, bool $newline = true, int $verbosity = self::NORMAL);
        public function writeRaw($messages, bool $newline = true, int $verbosity = self::NORMAL);
        public function writeErrorRaw($messages, bool $newline = true, int $verbosity = self::NORMAL);
        public function overwrite($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL);
        public function overwriteError($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL);
        public function ask(string $question, $default = null);
        public function askConfirmation(string $question, bool $default = true);
        public function askAndValidate(string $question, callable $validator, ?int $attempts = null, $default = null);
        public function askAndHideAnswer(string $question);
        public function select(string $question, array $choices, $default, $attempts = false, string $errorMessage = 'Value "%s" is invalid', bool $multiselect = false);
        public function getAuthentications();
        public function hasAuthentication(string $repositoryName);
        public function getAuthentication(string $repositoryName);
        public function setAuthentication(string $repositoryName, string $username, ?string $password = null);
        public function loadConfiguration(\Composer\Config $config);
        public function emergency($message, array $context = []): void;
        public function alert($message, array $context = []): void;
        public function critical($message, array $context = []): void;
        public function error($message, array $context = []): void;
        public function warning($message, array $context = []): void;
        public function notice($message, array $context = []): void;
        public function info($message, array $context = []): void;
        public function debug($message, array $context = []): void;
        public function log($level, $message, array $context = []): void;
    }

    abstract class BaseIO implements IOInterface
    {
        protected array $authentications = [];

        public function getAuthentications(): array { return $this->authentications; }
        public function hasAuthentication(string $repositoryName): bool { return isset($this->authentications[$repositoryName]); }
        public function getAuthentication(string $repositoryName): array
        {
            return $this->authentications[$repositoryName] ?? ['username' => null, 'password' => null];
        }
        public function setAuthentication(string $repositoryName, string $username, ?string $password = null): void
        {
            $this->authentications[$repositoryName] = ['username' => $username, 'password' => $password];
            \phprs_composer_query('auth', 'set', json_encode([
                'repo' => $repositoryName,
                'username' => $username,
                'password' => $password,
            ]));
        }
        public function loadConfiguration(\Composer\Config $config): void {}
        public function emergency($message, array $context = []): void { $this->writeError('<error>' . $message . '</error>'); }
        public function alert($message, array $context = []): void { $this->writeError('<error>' . $message . '</error>'); }
        public function critical($message, array $context = []): void { $this->writeError('<error>' . $message . '</error>'); }
        public function error($message, array $context = []): void { $this->writeError('<error>' . $message . '</error>'); }
        public function warning($message, array $context = []): void { $this->writeError('<warning>' . $message . '</warning>'); }
        public function notice($message, array $context = []): void { $this->writeError('<info>' . $message . '</info>', true, self::VERBOSE); }
        public function info($message, array $context = []): void { $this->writeError('<info>' . $message . '</info>', true, self::VERY_VERBOSE); }
        public function debug($message, array $context = []): void { $this->writeError((string) $message, true, self::DEBUG); }
        public function log($level, $message, array $context = []): void { $this->writeError((string) $message); }
    }

    class NullIO extends BaseIO
    {
        public function isInteractive(): bool { return false; }
        public function isVerbose(): bool { return false; }
        public function isVeryVerbose(): bool { return false; }
        public function isDebug(): bool { return false; }
        public function isDecorated(): bool { return false; }
        public function write($messages, bool $newline = true, int $verbosity = self::NORMAL): void {}
        public function writeError($messages, bool $newline = true, int $verbosity = self::NORMAL): void {}
        public function writeRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void {}
        public function writeErrorRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void {}
        public function overwrite($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL): void {}
        public function overwriteError($messages, bool $newline = true, ?int $size = null, int $verbosity = self::NORMAL): void {}
        public function ask(string $question, $default = null) { return $default; }
        public function askConfirmation(string $question, bool $default = true): bool { return $default; }
        public function askAndValidate(string $question, callable $validator, ?int $attempts = null, $default = null) { return $validator($default); }
        public function askAndHideAnswer(string $question) { return null; }
        public function select(string $question, array $choices, $default, $attempts = false, string $errorMessage = 'Value "%s" is invalid', bool $multiselect = false) { return $default; }
    }

    class BufferIO extends NullIO
    {
        private string $output = '';

        public function write($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            foreach ((array) $messages as $message) {
                $this->output .= $message . ($newline ? "\n" : '');
            }
        }
        public function writeError($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            $this->write($messages, $newline, $verbosity);
        }
        public function writeRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            $this->write($messages, $newline, $verbosity);
        }
        public function writeErrorRaw($messages, bool $newline = true, int $verbosity = self::NORMAL): void
        {
            $this->write($messages, $newline, $verbosity);
        }
        public function getOutput(): string { return $this->output; }
    }
}

namespace Composer\Downloader {
    use Composer\Package\PackageInterface;

    class TransportException extends \RuntimeException
    {
        private ?int $statusCode = null;
        private ?array $headers = null;
        private ?string $response = null;

        public function getStatusCode(): ?int { return $this->statusCode; }
        public function setStatusCode(int $code): void { $this->statusCode = $code; }
        public function getHeaders(): ?array { return $this->headers; }
        public function setHeaders(array $headers): void { $this->headers = $headers; }
        public function getResponse(): ?string { return $this->response; }
        public function setResponse(string $response): void { $this->response = $response; }
    }

    class DownloadManager
    {
        public function __construct(private \Composer\PartialComposer $composer) {}

        public function download(PackageInterface $package, string $targetDir, ?PackageInterface $prevPackage = null, bool $output = true)
        {
            return null;
        }

        public function prepare(string $type, PackageInterface $package, string $targetDir, ?PackageInterface $prevPackage = null)
        {
            return null;
        }

        public function install(PackageInterface $package, string $targetDir)
        {
            \PhpRs\Composer\ScriptCallbacks::recordDownloadManagerAction('install', $package->getName(), $targetDir);
            return null;
        }

        public function update(PackageInterface $initial, PackageInterface $target, string $targetDir)
        {
            \PhpRs\Composer\ScriptCallbacks::recordDownloadManagerAction('update', $target->getName(), $targetDir);
            return null;
        }

        public function remove(PackageInterface $package, string $targetDir)
        {
            (new \Composer\Util\Filesystem())->removeDirectory($targetDir);
            return null;
        }

        public function cleanup(string $type, PackageInterface $package, string $targetDir, ?PackageInterface $prevPackage = null)
        {
            return null;
        }
    }
}

namespace Composer\Installer {
    use Composer\Composer;
    use Composer\IO\IOInterface;
    use Composer\Package\AliasPackage;
    use Composer\Package\PackageInterface;
    use Composer\PartialComposer;
    use Composer\Repository\InstalledRepositoryInterface;
    use Composer\Util\Filesystem;

    interface InstallerInterface
    {
        public function supports(string $packageType);
        public function isInstalled(InstalledRepositoryInterface $repo, PackageInterface $package);
        public function download(PackageInterface $package, ?PackageInterface $prevPackage = null);
        public function prepare(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null);
        public function install(InstalledRepositoryInterface $repo, PackageInterface $package);
        public function update(InstalledRepositoryInterface $repo, PackageInterface $initial, PackageInterface $target);
        public function uninstall(InstalledRepositoryInterface $repo, PackageInterface $package);
        public function cleanup(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null);
        public function getInstallPath(PackageInterface $package);
    }

    interface BinaryPresenceInterface
    {
        public function ensureBinariesPresence(PackageInterface $package);
    }

    final class InstallerEvents
    {
        public const PRE_OPERATIONS_EXEC = 'pre-operations-exec';
    }

    class InstallerEvent extends \Composer\EventDispatcher\Event
    {
        public function __construct(
            string $eventName,
            private Composer $composer,
            private IOInterface $io,
            private bool $devMode,
            private bool $executeOperations,
            private \Composer\DependencyResolver\Transaction $transaction,
        ) {
            parent::__construct($eventName);
        }

        public function getComposer(): Composer { return $this->composer; }
        public function getIO(): IOInterface { return $this->io; }
        public function isDevMode(): bool { return $this->devMode; }
        public function isExecutingOperations(): bool { return $this->executeOperations; }
        public function getTransaction(): \Composer\DependencyResolver\Transaction { return $this->transaction; }
    }

    class LibraryInstaller implements InstallerInterface, BinaryPresenceInterface
    {
        protected PartialComposer $composer;
        protected string $vendorDir;
        protected ?\Composer\Downloader\DownloadManager $downloadManager;
        protected IOInterface $io;
        protected ?string $type;
        protected Filesystem $filesystem;

        public function __construct(IOInterface $io, PartialComposer $composer, ?string $type = 'library', ?Filesystem $filesystem = null)
        {
            $this->composer = $composer;
            $this->downloadManager = $composer->getDownloadManager();
            $this->io = $io;
            $this->type = $type;
            $this->filesystem = $filesystem ?? new Filesystem();
            $this->vendorDir = rtrim((string) $composer->getConfig()->get('vendor-dir'), '/');
        }

        public function supports(string $packageType)
        {
            return $packageType === $this->type || null === $this->type;
        }

        public function isInstalled(InstalledRepositoryInterface $repo, PackageInterface $package)
        {
            if (!$repo->hasPackage($package)) {
                return false;
            }
            $installPath = $this->getInstallPath($package);
            return is_readable($installPath) || (is_link($installPath) && realpath($installPath) !== false);
        }

        public function download(PackageInterface $package, ?PackageInterface $prevPackage = null)
        {
            return null;
        }

        public function prepare(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null)
        {
            return null;
        }

        public function cleanup(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null)
        {
            return null;
        }

        public function install(InstalledRepositoryInterface $repo, PackageInterface $package)
        {
            $this->installCode($package);
            if (!$repo->hasPackage($package)) {
                $repo->addPackage(clone $package);
            }
            return null;
        }

        public function update(InstalledRepositoryInterface $repo, PackageInterface $initial, PackageInterface $target)
        {
            $this->updateCode($initial, $target);
            $repo->removePackage($initial);
            if (!$repo->hasPackage($target)) {
                $repo->addPackage(clone $target);
            }
            return null;
        }

        public function uninstall(InstalledRepositoryInterface $repo, PackageInterface $package)
        {
            $this->removeCode($package);
            $repo->removePackage($package);
            return null;
        }

        public function getInstallPath(PackageInterface $package)
        {
            $basePath = ($this->vendorDir !== '' ? $this->vendorDir . '/' : '') . $package->getPrettyName();
            $targetDir = $package->getTargetDir();
            return $basePath . ($targetDir ? '/' . $targetDir : '');
        }

        public function ensureBinariesPresence(PackageInterface $package) {}

        protected function getPackageBasePath(PackageInterface $package): string
        {
            $installPath = $this->getInstallPath($package);
            $targetDir = $package->getTargetDir();
            if ($targetDir) {
                return (string) preg_replace('{/*' . str_replace('/', '/+', preg_quote($targetDir, '{')) . '/?$}', '', $installPath);
            }
            return $installPath;
        }

        protected function installCode(PackageInterface $package)
        {
            return $this->downloadManager?->install($package, $this->getInstallPath($package));
        }

        protected function updateCode(PackageInterface $initial, PackageInterface $target)
        {
            return $this->downloadManager?->update($initial, $target, $this->getInstallPath($target));
        }

        protected function removeCode(PackageInterface $package)
        {
            return $this->downloadManager?->remove($package, $this->getPackageBasePath($package));
        }

        protected function initializeVendorDir(): void
        {
            $this->filesystem->ensureDirectoryExists($this->vendorDir);
            $real = realpath($this->vendorDir);
            if ($real !== false) {
                $this->vendorDir = $real;
            }
        }
    }

    class MetapackageInstaller implements InstallerInterface
    {
        public function supports(string $packageType) { return $packageType === 'metapackage'; }
        public function isInstalled(InstalledRepositoryInterface $repo, PackageInterface $package) { return $repo->hasPackage($package); }
        public function download(PackageInterface $package, ?PackageInterface $prevPackage = null) { return null; }
        public function prepare(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null) { return null; }
        public function install(InstalledRepositoryInterface $repo, PackageInterface $package) { if (!$repo->hasPackage($package)) { $repo->addPackage(clone $package); } return null; }
        public function update(InstalledRepositoryInterface $repo, PackageInterface $initial, PackageInterface $target) { $repo->removePackage($initial); if (!$repo->hasPackage($target)) { $repo->addPackage(clone $target); } return null; }
        public function uninstall(InstalledRepositoryInterface $repo, PackageInterface $package) { $repo->removePackage($package); return null; }
        public function cleanup(string $type, PackageInterface $package, ?PackageInterface $prevPackage = null) { return null; }
        public function getInstallPath(PackageInterface $package) { return null; }
    }

    class NoopInstaller extends MetapackageInstaller
    {
        public function supports(string $packageType) { return true; }
    }

    class PluginInstaller extends LibraryInstaller
    {
        public function __construct(IOInterface $io, PartialComposer $composer, ?Filesystem $filesystem = null)
        {
            parent::__construct($io, $composer, 'composer-plugin', $filesystem);
        }

        public function supports(string $packageType)
        {
            return $packageType === 'composer-plugin' || $packageType === 'composer-installer';
        }
    }

    class InstallationManager
    {
        private array $installers = [];
        private array $customInstallers = [];
        private array $cache = [];

        public function __construct(private PartialComposer $composer)
        {
            $io = \PhpRs\Composer\ScriptCallbacks::io();
            $this->installers[] = new MetapackageInstaller();
            $this->installers[] = new PluginInstaller($io, $composer);
            $this->installers[] = new LibraryInstaller($io, $composer, null);
        }

        public function addInstaller(InstallerInterface $installer): void
        {
            array_unshift($this->installers, $installer);
            array_unshift($this->customInstallers, $installer);
            $this->cache = [];
        }

        public function removeInstaller(InstallerInterface $installer): void
        {
            if (false !== ($key = array_search($installer, $this->installers, true))) {
                array_splice($this->installers, $key, 1);
                $this->cache = [];
            }
            if (false !== ($key = array_search($installer, $this->customInstallers, true))) {
                array_splice($this->customInstallers, $key, 1);
            }
        }

        public function hasCustomInstallers(): bool
        {
            return !empty($this->customInstallers);
        }

        public function getCustomInstaller(string $type): ?InstallerInterface
        {
            $type = strtolower($type);
            foreach ($this->customInstallers as $installer) {
                if ($installer->supports($type)) {
                    return $installer;
                }
            }
            return null;
        }

        public function getInstaller(string $type): InstallerInterface
        {
            $type = strtolower($type);
            if (isset($this->cache[$type])) {
                return $this->cache[$type];
            }
            foreach ($this->installers as $installer) {
                if ($installer->supports($type)) {
                    return $this->cache[$type] = $installer;
                }
            }
            throw new \InvalidArgumentException('Unknown installer type: ' . $type);
        }

        public function getInstallPath(PackageInterface $package): ?string
        {
            return $this->getInstaller($package->getType())->getInstallPath($package);
        }

        public function isPackageInstalled(InstalledRepositoryInterface $repo, PackageInterface $package): bool
        {
            if ($package instanceof AliasPackage) {
                return $repo->hasPackage($package) && $this->isPackageInstalled($repo, $package->getAliasOf());
            }
            return (bool) $this->getInstaller($package->getType())->isInstalled($repo, $package);
        }

        public function ensureBinariesPresence(PackageInterface $package): void
        {
            try {
                $installer = $this->getInstaller($package->getType());
            } catch (\InvalidArgumentException) {
                return;
            }
            if ($installer instanceof BinaryPresenceInterface) {
                $installer->ensureBinariesPresence($package);
            }
        }

        public function disablePlugins(): void {}
        public function reset(): void {}
    }
}

namespace Composer\Plugin\Capability {
    interface Capability {}

    interface CommandProvider extends Capability
    {
        public function getCommands();
    }
}

namespace Composer\Plugin {
    use Composer\Composer;
    use Composer\EventDispatcher\Event;
    use Composer\IO\IOInterface;
    use Composer\Package\PackageInterface;
    use Composer\Plugin\Capability\Capability;
    use Composer\Util\HttpDownloader;
    use Symfony\Component\Console\Input\InputInterface;
    use Symfony\Component\Console\Output\OutputInterface;

    interface PluginInterface
    {
        public const PLUGIN_API_VERSION = '2.11.0';

        public function activate(Composer $composer, IOInterface $io);
        public function deactivate(Composer $composer, IOInterface $io);
        public function uninstall(Composer $composer, IOInterface $io);
    }

    interface Capable
    {
        public function getCapabilities();
    }

    class PluginEvents
    {
        public const INIT = 'init';
        public const COMMAND = 'command';
        public const PRE_FILE_DOWNLOAD = 'pre-file-download';
        public const POST_FILE_DOWNLOAD = 'post-file-download';
        public const PRE_COMMAND_RUN = 'pre-command-run';
        public const PRE_POOL_CREATE = 'pre-pool-create';
    }

    class PreFileDownloadEvent extends Event
    {
        private ?string $customCacheKey = null;
        private array $transportOptions = [];

        public function __construct(
            string $name,
            private HttpDownloader $httpDownloader,
            private string $processedUrl,
            private string $type,
            private $context = null,
        ) {
            parent::__construct($name);
        }

        public function getHttpDownloader(): HttpDownloader { return $this->httpDownloader; }
        public function getProcessedUrl(): string { return $this->processedUrl; }
        public function setProcessedUrl(string $processedUrl): void { $this->processedUrl = $processedUrl; }
        public function getCustomCacheKey(): ?string { return $this->customCacheKey; }
        public function setCustomCacheKey(?string $customCacheKey): void { $this->customCacheKey = $customCacheKey; }
        public function getType(): string { return $this->type; }
        public function getContext() { return $this->context; }
        public function getTransportOptions(): array { return $this->transportOptions; }
        public function setTransportOptions(array $options): void { $this->transportOptions = $options; }
    }

    class PostFileDownloadEvent extends Event
    {
        public function __construct(
            string $name,
            private ?string $fileName,
            private ?string $checksum,
            private string $url,
            private string $type,
            private $context = null,
        ) {
            parent::__construct($name);
        }

        public function getFileName(): ?string { return $this->fileName; }
        public function getChecksum(): ?string { return $this->checksum; }
        public function getUrl(): string { return $this->url; }
        public function getContext() { return $this->context; }
        public function getPackage(): ?PackageInterface
        {
            return $this->context instanceof PackageInterface ? $this->context : null;
        }
        public function getType(): string { return $this->type; }
    }

    class CommandEvent extends Event
    {
        public function __construct(
            string $name,
            private string $commandName,
            private InputInterface $input,
            private OutputInterface $output,
            array $args = [],
            array $flags = [],
        ) {
            parent::__construct($name, $args, $flags);
        }

        public function getInput(): InputInterface { return $this->input; }
        public function getOutput(): OutputInterface { return $this->output; }
        public function getCommandName(): string { return $this->commandName; }
    }

    class PreCommandRunEvent extends Event
    {
        public function __construct(
            string $name,
            private InputInterface $input,
            private string $command,
        ) {
            parent::__construct($name);
        }

        public function getInput(): InputInterface { return $this->input; }
        public function getCommand(): string { return $this->command; }
    }

    class PrePoolCreateEvent extends Event
    {
        public function __construct(
            string $name,
            private array $repositories,
            private \Composer\DependencyResolver\Request $request,
            private array $acceptableStabilities,
            private array $stabilityFlags,
            private array $rootAliases,
            private array $rootReferences,
            private array $packages,
            private array $unacceptableFixedPackages,
        ) {
            parent::__construct($name);
        }

        public function getRepositories(): array { return $this->repositories; }
        public function getRequest(): \Composer\DependencyResolver\Request { return $this->request; }
        public function getAcceptableStabilities(): array { return $this->acceptableStabilities; }
        public function getStabilityFlags(): array { return $this->stabilityFlags; }
        public function getRootAliases(): array { return $this->rootAliases; }
        public function getRootReferences(): array { return $this->rootReferences; }
        public function getPackages(): array { return $this->packages; }
        public function getUnacceptableFixedPackages(): array { return $this->unacceptableFixedPackages; }
        public function setPackages(array $packages): void { $this->packages = $packages; }
        public function setUnacceptableFixedPackages(array $packages): void { $this->unacceptableFixedPackages = $packages; }
    }

    class PluginManager
    {
        public function __construct(private \Composer\PartialComposer $composer) {}

        public function getPlugins(): array
        {
            return \PhpRs\Composer\ScriptPlugins::allPlugins();
        }

        public function getRegisteredPlugins(): array
        {
            return \PhpRs\Composer\ScriptPlugins::registeredNames();
        }

        public function getPluginCapability(PluginInterface $plugin, string $capabilityClassName, array $ctorArgs = []): ?Capability
        {
            if (!$plugin instanceof Capable) {
                return null;
            }
            $capabilities = (array) $plugin->getCapabilities();
            if (!array_key_exists($capabilityClassName, $capabilities)) {
                return null;
            }
            $class = $capabilities[$capabilityClassName];
            if (!is_string($class) || trim($class) === '') {
                throw new \UnexpectedValueException('Plugin ' . get_class($plugin) . ' provided invalid capability class name(s), got ' . var_export($class, true));
            }
            $class = trim($class);
            if (!class_exists($class)) {
                throw new \RuntimeException("Cannot instantiate Capability, as class $class from plugin " . get_class($plugin) . ' does not exist.');
            }
            if (!is_a($class, Capability::class, true) || !is_a($class, $capabilityClassName, true)) {
                throw new \RuntimeException("Class $class must implement both Composer\\Plugin\\Capability\\Capability and $capabilityClassName.");
            }
            $ctorArgs['plugin'] = $plugin;
            $ctorArgs['composer'] ??= $this->composer;
            $ctorArgs['io'] ??= \PhpRs\Composer\ScriptCallbacks::io();
            return new $class($ctorArgs);
        }

        public function getPluginCapabilities(string $capabilityClassName, array $ctorArgs = []): array
        {
            $result = [];
            foreach ($this->getPlugins() as $plugin) {
                $cap = $this->getPluginCapability($plugin, $capabilityClassName, $ctorArgs);
                if ($cap !== null) {
                    $result[] = $cap;
                }
            }
            return $result;
        }
    }
}

namespace Composer\EventDispatcher {
    interface EventSubscriberInterface
    {
        public static function getSubscribedEvents();
    }

    class EventDispatcher
    {
        private array $listeners = [];

        public function addListener(string $eventName, $listener, int $priority = 0): void
        {
            $this->listeners[$eventName][$priority][] = $listener;
        }

        public function addSubscriber(EventSubscriberInterface $subscriber): void
        {
            foreach ($subscriber->getSubscribedEvents() as $event => $listeners) {
                if (is_string($listeners)) {
                    $this->addListener($event, [$subscriber, $listeners]);
                } elseif (isset($listeners[0]) && is_string($listeners[0])) {
                    $this->addListener($event, [$subscriber, $listeners[0]], $listeners[1] ?? 0);
                } else {
                    foreach ($listeners as $listener) {
                        $this->addListener($event, [$subscriber, $listener[0]], $listener[1] ?? 0);
                    }
                }
            }
        }

        public function removeListener($listener): void
        {
            foreach ($this->listeners as $event => $priorities) {
                foreach ($priorities as $priority => $callbacks) {
                    $remaining = array_filter($callbacks, static function ($callback) use ($listener) {
                        return $callback !== $listener
                            && !(is_object($listener) && is_array($callback) && $callback[0] === $listener);
                    });
                    if ($remaining) {
                        $this->listeners[$event][$priority] = $remaining;
                    } else {
                        unset($this->listeners[$event][$priority]);
                    }
                }
            }
        }

        public function hasListeners(string $name): bool
        {
            return !empty($this->listeners[$name]);
        }

        public function dispatch(?string $eventName, ?Event $event = null): int
        {
            if ($event === null) {
                if ($eventName === null) {
                    throw new \InvalidArgumentException('Event name is required when event object is null.');
                }
                $event = new Event($eventName);
            }
            [$before, $after] = $this->splitListeners($event->getName());
            $return = 0;
            foreach (array_merge($before, $after) as $listener) {
                if ($listener($event) === false) {
                    $return = 1;
                }
                if ($event->isPropagationStopped()) {
                    break;
                }
            }
            return $return;
        }

        public function dispatchScript(string $eventName, bool $devMode = false, array $additionalArgs = [], array $flags = []): int
        {
            $event = new \Composer\Script\Event(
                $eventName,
                $additionalArgs,
                $flags,
                $devMode,
                \PhpRs\Composer\ScriptCallbacks::io(),
            );
            return $this->dispatch($eventName, $event);
        }

        public function splitListeners(string $name): array
        {
            $priorities = $this->listeners[$name] ?? [];
            krsort($priorities, SORT_NUMERIC);
            $before = $after = [];
            foreach ($priorities as $priority => $callbacks) {
                if ($priority >= 0) {
                    $before = array_merge($before, $callbacks);
                } else {
                    $after = array_merge($after, $callbacks);
                }
            }
            return [$before, $after];
        }
    }
}

namespace PhpRs\Composer {
    use Composer\Installer\InstallerInterface;
    use Composer\Plugin\PluginEvents;
    use Composer\Plugin\PluginInterface;

    final class ScriptPlugins
    {
        private static array $active = [];
        private static int $classCounter = 0;

        public static function allPlugins(): array
        {
            $list = [];
            foreach (self::$active as $items) {
                foreach ($items as $item) {
                    if ($item instanceof PluginInterface) {
                        $list[] = $item;
                    }
                }
            }
            return $list;
        }

        public static function registeredNames(): array
        {
            return array_keys(self::$active);
        }

        public static function activate(string $json, bool $quiet): void
        {
            $composer = ScriptCallbacks::composer();
            $io = ScriptCallbacks::io($quiet);
            foreach (json_decode($json, true, 512, JSON_THROW_ON_ERROR) as $entry) {
                $name = $entry['name'];
                $legacyInstaller = (bool) ($entry['legacy_installer'] ?? false);
                if (isset(self::$active[$name])) {
                    continue;
                }
                $plugins = [];
                foreach ($entry['classes'] as $class) {
                    $class = self::loadClass($class);
                    if (!class_exists($class)) {
                        throw new \UnexpectedValueException("Plugin $name could not be initialized, class not found: $class");
                    }
                    if ($legacyInstaller) {
                        if (!is_a($class, InstallerInterface::class, true)) {
                            throw new \RuntimeException("Could not activate plugin \"$name\" as \"$class\" does not implement Composer\\Installer\\InstallerInterface");
                        }
                        $io->writeError("Loading \"$name\" which is a legacy composer-installer built for Composer 1.x, it is likely to cause issues as you are running Composer 2.x.");
                        $installer = new $class($io, $composer);
                        $composer->getInstallationManager()->addInstaller($installer);
                        $plugins[] = $installer;
                    } else {
                        $plugin = new $class();
                        if (!$plugin instanceof PluginInterface) {
                            throw new \RuntimeException("Could not activate plugin \"$name\" as \"$class\" does not implement Composer\\Plugin\\PluginInterface");
                        }
                        $plugin->activate($composer, $io);
                        if ($plugin instanceof \Composer\EventDispatcher\EventSubscriberInterface) {
                            $composer->getEventDispatcher()->addSubscriber($plugin);
                        }
                        $plugins[] = $plugin;
                    }
                }
                self::$active[$name] = $plugins;
            }
            if ($composer->getEventDispatcher()->hasListeners(PluginEvents::INIT)) {
                $composer->getEventDispatcher()->dispatch(PluginEvents::INIT);
            }
        }

        private static function loadClass(string $class): string
        {
            $class = ltrim($class, '\\');
            if (!class_exists($class, false)) {
                return $class;
            }
            $path = ScriptCallbacks::findClassFile($class);
            if (!$path || ($code = file_get_contents($path)) === false) {
                throw new \RuntimeException("Could not reload Composer plugin class $class");
            }
            $separator = strrpos($class, '\\');
            $short = $separator === false ? $class : substr($class, $separator + 1);
            $suffix = '_composer_tmp' . self::$classCounter++;
            $pattern = '~\bclass\s+' . preg_quote($short, '~') . '(?=\s|\{)~i';
            $code = preg_replace($pattern, 'class ' . $short . $suffix, $code, 1, $count);
            if ($count !== 1) {
                throw new \RuntimeException("Could not reload Composer plugin class $class");
            }
            $code = strtr($code, [
                '__FILE__' => var_export($path, true),
                '__DIR__' => var_export(dirname($path), true),
                '__CLASS__' => var_export($class, true),
            ]);
            eval(preg_replace('~^\s*<\?(php)?~i', '', $code, 1));
            return $class . $suffix;
        }

        public static function remove(string $name, bool $uninstall, bool $quiet): void
        {
            $composer = ScriptCallbacks::composer();
            $io = ScriptCallbacks::io($quiet);
            foreach (self::$active[$name] ?? [] as $plugin) {
                if ($plugin instanceof InstallerInterface) {
                    $composer->getInstallationManager()->removeInstaller($plugin);
                } else {
                    $plugin->deactivate($composer, $io);
                    $composer->getEventDispatcher()->removeListener($plugin);
                    if ($uninstall) {
                        $plugin->uninstall($composer, $io);
                    }
                }
            }
            unset(self::$active[$name]);
        }
    }
}
