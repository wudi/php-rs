namespace Composer\DependencyResolver\Operation {
    use Composer\Package\PackageInterface;

    interface OperationInterface
    {
        public function getOperationType(): string;
        public function show($lock): string;
    }

    class InstallOperation implements OperationInterface
    {
        public function __construct(private PackageInterface $package) {}
        public function getPackage(): PackageInterface { return $this->package; }
        public function getOperationType(): string { return 'install'; }

        public function show($lock): string
        {
            $action = $lock ? 'Locking' : 'Installing';
            return $action . ' <info>' . $this->package->getPrettyName() . '</info> (<comment>'
                . $this->package->getPrettyVersion() . '</comment>)';
        }
    }

    class UninstallOperation implements OperationInterface
    {
        public function __construct(private PackageInterface $package) {}
        public function getPackage(): PackageInterface { return $this->package; }
        public function getOperationType(): string { return 'uninstall'; }

        public function show($lock): string
        {
            return 'Removing <info>' . $this->package->getPrettyName() . '</info> (<comment>'
                . $this->package->getPrettyVersion() . '</comment>)';
        }
    }

    class UpdateOperation implements OperationInterface
    {
        public function __construct(private PackageInterface $initial, private PackageInterface $target) {}
        public function getInitialPackage(): PackageInterface { return $this->initial; }
        public function getTargetPackage(): PackageInterface { return $this->target; }
        public function getOperationType(): string { return 'update'; }

        public function show($lock): string
        {
            $action = version_compare($this->initial->getVersion(), $this->target->getVersion(), '>')
                ? 'Downgrading' : 'Upgrading';
            return $action . ' <info>' . $this->target->getPrettyName() . '</info> (<comment>'
                . $this->initial->getPrettyVersion() . '</comment> => <comment>'
                . $this->target->getPrettyVersion() . '</comment>)';
        }
    }
}

namespace Composer\Installer {
    use Composer\Composer;
    use Composer\DependencyResolver\Operation\OperationInterface;
    use Composer\EventDispatcher\Event;
    use Composer\IO\IOInterface;
    use Composer\Repository\RepositoryInterface;

    final class PackageEvents
    {
        public const PRE_PACKAGE_INSTALL = 'pre-package-install';
        public const POST_PACKAGE_INSTALL = 'post-package-install';
        public const PRE_PACKAGE_UPDATE = 'pre-package-update';
        public const POST_PACKAGE_UPDATE = 'post-package-update';
        public const PRE_PACKAGE_UNINSTALL = 'pre-package-uninstall';
        public const POST_PACKAGE_UNINSTALL = 'post-package-uninstall';
    }

    class PackageEvent extends Event
    {
        public function __construct(
            string $eventName,
            private Composer $composer,
            private IOInterface $io,
            private bool $devMode,
            private RepositoryInterface $localRepo,
            private array $operations,
            private OperationInterface $operation,
        ) {
            parent::__construct($eventName);
        }

        public function getComposer(): Composer { return $this->composer; }
        public function getIO(): IOInterface { return $this->io; }
        public function isDevMode(): bool { return $this->devMode; }
        public function getLocalRepo(): RepositoryInterface { return $this->localRepo; }
        public function getOperations(): array { return $this->operations; }
        public function getOperation(): OperationInterface { return $this->operation; }
    }
}

namespace Composer\Repository {
    use Composer\Package\PackageInterface;

    class InstalledFilesystemRepository implements RepositoryInterface
    {
        private array $packages = [];

        public function __construct(array $packages)
        {
            foreach ($packages as $package) {
                $this->addPackage($package);
            }
        }

        public function addPackage(PackageInterface $package): void
        {
            $this->packages[$package->getName()] = $package;
        }

        public function removePackage(PackageInterface $package): void
        {
            unset($this->packages[$package->getName()]);
        }

        public function getPackages(): array { return array_values($this->packages); }
        public function count(): int { return count($this->packages); }
    }
}

namespace PhpRs\Composer {
    use Composer\DependencyResolver\Operation\InstallOperation;
    use Composer\DependencyResolver\Operation\UninstallOperation;
    use Composer\DependencyResolver\Operation\UpdateOperation;
    use Composer\Installer\PackageEvent;
    use Composer\Package\Package;
    use Composer\Repository\InstalledFilesystemRepository;

    final class PackageCallbacks
    {
        private static array $operations = [];
        private static ?int $reinstallBoundary = null;
        private static ?InstalledFilesystemRepository $repository = null;

        public static function begin(string $json): void
        {
            $data = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
            self::$repository = new InstalledFilesystemRepository(array_map(
                static fn ($package) => Package::fromData($package),
                $data['installed'],
            ));
            self::$reinstallBoundary = $data['reinstall_boundary'];
            self::$operations = [];
            foreach ($data['operations'] as $entry) {
                $package = Package::fromData($entry['package']);
                self::$operations[] = match ($entry['kind']) {
                    'install' => new InstallOperation($package),
                    'uninstall' => new UninstallOperation($package),
                    'update' => new UpdateOperation(Package::fromData($entry['initial']), $package),
                };
            }
        }

        public static function apply(int $index): void
        {
            $operation = self::$operations[$index];
            if ($operation instanceof UpdateOperation) {
                self::$repository->addPackage($operation->getTargetPackage());
            } elseif ($operation instanceof InstallOperation) {
                self::$repository->addPackage($operation->getPackage());
            } else {
                self::$repository->removePackage($operation->getPackage());
            }
        }

        public static function dispatch(int $index, string $name, bool $dev, bool $quiet): int
        {
            $composer = ScriptCallbacks::composer();
            [$before, $after] = $composer->getEventDispatcher()->splitListeners($name);
            $operations = self::$operations;
            if (self::$reinstallBoundary !== null) {
                $operations = $index < self::$reinstallBoundary
                    ? array_slice($operations, 0, self::$reinstallBoundary)
                    : array_slice($operations, self::$reinstallBoundary);
            }
            $event = new PackageEvent($name, $composer, new ScriptIO($quiet), $dev,
                self::$repository, $operations, self::$operations[$index]);
            return ScriptCallbacks::listeners($event, array_merge($before, $after));
        }
    }
}
