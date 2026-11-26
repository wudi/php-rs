namespace Composer\DependencyResolver\Operation {
    use Composer\Package\AliasPackage;
    use Composer\Package\PackageInterface;

    interface OperationInterface
    {
        public function getOperationType();
        public function show(bool $lock);
        public function __toString();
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
                . $this->package->getFullPrettyVersion() . '</comment>)';
        }

        public function __toString(): string { return $this->show(false); }
    }

    class UninstallOperation implements OperationInterface
    {
        public function __construct(private PackageInterface $package) {}
        public function getPackage(): PackageInterface { return $this->package; }
        public function getOperationType(): string { return 'uninstall'; }

        public function show($lock): string
        {
            return 'Removing <info>' . $this->package->getPrettyName() . '</info> (<comment>'
                . $this->package->getFullPrettyVersion() . '</comment>)';
        }

        public function __toString(): string { return $this->show(false); }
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
                . $this->initial->getFullPrettyVersion() . '</comment> => <comment>'
                . $this->target->getFullPrettyVersion() . '</comment>)';
        }

        public function __toString(): string { return $this->show(false); }
    }

    class MarkAliasInstalledOperation implements OperationInterface
    {
        public function __construct(private AliasPackage $package) {}
        public function getPackage(): AliasPackage { return $this->package; }
        public function getOperationType(): string { return 'markAliasInstalled'; }
        public function show($lock): string
        {
            return 'Marking <info>' . $this->package->getPrettyName() . '</info> (<comment>'
                . $this->package->getPrettyVersion() . '</comment>) as installed, alias of '
                . $this->package->getAliasOf()->getPrettyVersion();
        }
        public function __toString(): string { return $this->show(false); }
    }

    class MarkAliasUninstalledOperation implements OperationInterface
    {
        public function __construct(private AliasPackage $package) {}
        public function getPackage(): AliasPackage { return $this->package; }
        public function getOperationType(): string { return 'markAliasUninstalled'; }
        public function show($lock): string
        {
            return 'Marking <info>' . $this->package->getPrettyName() . '</info> (<comment>'
                . $this->package->getPrettyVersion() . '</comment>) as uninstalled, alias of '
                . $this->package->getAliasOf()->getPrettyVersion();
        }
        public function __toString(): string { return $this->show(false); }
    }
}

namespace Composer\DependencyResolver {
    class Request
    {
        private array $requires = [];
        public function __construct(array $requires = []) { $this->requires = $requires; }
        public function getRequires(): array { return $this->requires; }
    }

    class Transaction
    {
        protected array $resultPackageMap = [];
        private array $operations = [];

        public function __construct(
            private array $presentPackages,
            private array $resultPackages,
            ?array $operations = null,
        ) {
            foreach ($resultPackages as $pkg) {
                if (is_array($pkg) && isset($pkg['package'])) {
                    $this->resultPackageMap[$pkg['package']->getName()] = $pkg;
                } elseif ($pkg instanceof \Composer\Package\PackageInterface) {
                    $this->resultPackageMap[$pkg->getName()] = ['package' => $pkg, 'alias' => null];
                }
            }
            if ($operations !== null) {
                $this->operations = $operations;
            } else {
                $presentByName = [];
                foreach ($presentPackages as $p) {
                    if ($p instanceof \Composer\Package\PackageInterface) {
                        $presentByName[$p->getName()] = $p;
                    }
                }
                foreach ($this->resultPackageMap as $name => $entry) {
                    $target = $entry['package'];
                    if (!isset($presentByName[$name])) {
                        $this->operations[] = new Operation\InstallOperation($target);
                    } elseif ($presentByName[$name]->getVersion() !== $target->getVersion()) {
                        $this->operations[] = new Operation\UpdateOperation($presentByName[$name], $target);
                    }
                }
                foreach ($presentByName as $name => $present) {
                    if (!isset($this->resultPackageMap[$name])) {
                        $this->operations[] = new Operation\UninstallOperation($present);
                    }
                }
            }
        }

        public function getOperations(): array { return $this->operations; }
        public function getPresentPackages(): array { return $this->presentPackages; }
        public function getResultPackages(): array
        {
            return array_values(array_map(static fn($e) => $e['package'], $this->resultPackageMap));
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
    use Composer\Package\AliasPackage;
    use Composer\Package\PackageInterface;

    class InstalledFilesystemRepository extends InstalledArrayRepository
    {
        private array $byKey = [];

        public function __construct(array $packages = [])
        {
            parent::__construct([]);
            foreach ($packages as $package) {
                $this->addPackage($package);
            }
        }

        private function keyOf(PackageInterface $package): string
        {
            if ($package instanceof AliasPackage) {
                return 'alias:' . $package->getName() . ':' . $package->getVersion();
            }
            return 'pkg:' . $package->getName();
        }

        public function addPackage(PackageInterface $package): void
        {
            $this->byKey[$this->keyOf($package)] = $package;
            $this->packages = array_values($this->byKey);
        }

        public function removePackage(PackageInterface $package): void
        {
            unset($this->byKey[$this->keyOf($package)]);
            $this->packages = array_values($this->byKey);
        }

        public function hasPackage(PackageInterface $package): bool
        {
            $key = $this->keyOf($package);
            if (!isset($this->byKey[$key])) {
                return false;
            }
            return $this->byKey[$key]->getVersion() === $package->getVersion();
        }

        public function getPackages(): array { return array_values($this->byKey); }
        public function count(): int { return count($this->byKey); }
    }
}

namespace PhpRs\Composer {
    use Composer\DependencyResolver\Operation\InstallOperation;
    use Composer\DependencyResolver\Operation\MarkAliasInstalledOperation;
    use Composer\DependencyResolver\Operation\MarkAliasUninstalledOperation;
    use Composer\DependencyResolver\Operation\UninstallOperation;
    use Composer\DependencyResolver\Operation\UpdateOperation;
    use Composer\Installer\PackageEvent;
    use Composer\Package\CompleteAliasPackage;
    use Composer\Package\CompletePackage;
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
                static fn ($package) => CompletePackage::fromData($package),
                $data['installed'],
            ));
            ScriptCallbacks::composer()->getRepositoryManager()->setLocalRepository(self::$repository);
            self::$reinstallBoundary = $data['reinstall_boundary'];
            self::$operations = [];
            foreach ($data['operations'] as $entry) {
                $package = CompletePackage::fromData($entry['package']);
                self::$operations[] = match ($entry['kind']) {
                    'install' => new InstallOperation($package),
                    'uninstall' => new UninstallOperation($package),
                    'update' => new UpdateOperation(CompletePackage::fromData($entry['initial']), $package),
                    'markAliasInstalled' => new MarkAliasInstalledOperation(
                        new CompleteAliasPackage($package, $entry['alias_normalized'], $entry['alias'])
                    ),
                    'markAliasUninstalled' => new MarkAliasUninstalledOperation(
                        new CompleteAliasPackage($package, $entry['alias_normalized'], $entry['alias'])
                    ),
                };
            }
            $composer = ScriptCallbacks::composer();
            $dispatcher = $composer->getEventDispatcher();
            if ($dispatcher->hasListeners(\Composer\Installer\InstallerEvents::PRE_OPERATIONS_EXEC)) {
                $present = self::$repository->getPackages();
                $resultMap = [];
                foreach ($present as $p) {
                    $resultMap[$p->getName()] = ['package' => $p, 'alias' => null];
                }
                foreach (self::$operations as $op) {
                    if ($op instanceof InstallOperation) {
                        $resultMap[$op->getPackage()->getName()] = ['package' => $op->getPackage(), 'alias' => null];
                    } elseif ($op instanceof UpdateOperation) {
                        $resultMap[$op->getTargetPackage()->getName()] = ['package' => $op->getTargetPackage(), 'alias' => null];
                    } elseif ($op instanceof UninstallOperation) {
                        unset($resultMap[$op->getPackage()->getName()]);
                    }
                }
                $tx = new \Composer\DependencyResolver\Transaction($present, array_values($resultMap), self::$operations);
                $event = new \Composer\Installer\InstallerEvent(
                    \Composer\Installer\InstallerEvents::PRE_OPERATIONS_EXEC,
                    $composer,
                    ScriptCallbacks::io(),
                    true,
                    true,
                    $tx,
                );
                $dispatcher->dispatch(\Composer\Installer\InstallerEvents::PRE_OPERATIONS_EXEC, $event);
            }
        }

        public static function apply(int $index): void
        {
            $operation = self::$operations[$index];
            if ($operation instanceof UpdateOperation) {
                self::$repository->addPackage($operation->getTargetPackage());
            } elseif ($operation instanceof InstallOperation || $operation instanceof MarkAliasInstalledOperation) {
                self::$repository->addPackage($operation->getPackage());
            } elseif ($operation instanceof UninstallOperation || $operation instanceof MarkAliasUninstalledOperation) {
                self::$repository->removePackage($operation->getPackage());
            }
        }

        public static function repository(): InstalledFilesystemRepository
        {
            return self::$repository ??= new InstalledFilesystemRepository([]);
        }

        public static function event(int $index, string $name, bool $dev, bool $quiet): PackageEvent
        {
            $composer = ScriptCallbacks::composer();
            $operations = self::$operations;
            if (self::$reinstallBoundary !== null) {
                $operations = $index < self::$reinstallBoundary
                    ? array_slice($operations, 0, self::$reinstallBoundary)
                    : array_slice($operations, self::$reinstallBoundary);
            }
            return new PackageEvent($name, $composer, ScriptCallbacks::io($quiet), $dev,
                self::$repository, $operations, self::$operations[$index]);
        }
    }
}
