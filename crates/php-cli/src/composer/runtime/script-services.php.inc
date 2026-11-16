namespace Composer {
    class Composer
    {
        public const VERSION = '2.11.2';
        public const RUNTIME_API_VERSION = '2.2.2';

        private ?Config $config = null;
        private ?\Composer\Package\RootPackage $package = null;
        private ?\Composer\Package\Locker $locker = null;
        private ?\Composer\EventDispatcher\EventDispatcher $dispatcher = null;

        public function getEventDispatcher(): \Composer\EventDispatcher\EventDispatcher
        {
            return $this->dispatcher ??= new \Composer\EventDispatcher\EventDispatcher();
        }

        public static function getVersion(): string { return self::VERSION; }

        public function getConfig(): Config
        {
            return $this->config ??= new Config();
        }

        public function getPackage(): \Composer\Package\RootPackageInterface
        {
            return $this->package ??= \Composer\Package\RootPackage::fromData(
                \phprs_composer_query('project'),
            );
        }

        public function getLocker(): \Composer\Package\Locker
        {
            return $this->locker ??= new \Composer\Package\Locker();
        }
    }

    class Config
    {
        public const RELATIVE_PATHS = 1;

        public function get(string $key, int $flags = 0)
        {
            return \phprs_composer_query('config', 'get', $key, (bool) ($flags & self::RELATIVE_PATHS));
        }

        public function has(string $key): bool
        {
            return \phprs_composer_query('config', 'has', $key);
        }

        public function getRepositories(): array
        {
            return \phprs_composer_query('config', 'repositories');
        }

        public function raw(): array
        {
            return \phprs_composer_query('config', 'raw');
        }

        public function all(int $flags = 0): array
        {
            return \phprs_composer_query('config', 'all', '', (bool) ($flags & self::RELATIVE_PATHS));
        }
    }
}

namespace Composer\Package {
    interface PackageInterface
    {
        public function getName(): string;
        public function getPrettyName(): string;
        public function getVersion(): string;
        public function getPrettyVersion(): string;
        public function getType(): string;
        public function getExtra(): array;
        public function getRequires(): array;
        public function getDevRequires(): array;
        public function getAutoload(): array;
    }

    interface RootPackageInterface extends PackageInterface
    {
        public function getConfig(): array;
        public function getMinimumStability(): string;
        public function getPreferStable(): bool;
    }

    class Package implements PackageInterface
    {
        protected array $data = [];

        public function __construct(
            private string $prettyName,
            private string $version,
            private string $prettyVersion,
        ) {}

        public static function fromData(array $data): static
        {
            $version = $data['version'] ?? '1.0.0+no-version-set';
            $package = new static(
                $data['name'] ?? '__root__',
                $data['version_normalized'] ?? \phprs_composer_query('version', $version) ?? $version,
                $version,
            );
            $package->data = $data;
            return $package;
        }

        public function getName(): string { return strtolower($this->prettyName); }
        public function getPrettyName(): string { return $this->prettyName; }
        public function getVersion(): string { return $this->version; }
        public function getPrettyVersion(): string { return $this->prettyVersion; }
        public function getType(): string { return $this->data['type'] ?? 'library'; }
        public function getDescription(): ?string { return $this->data['description'] ?? null; }
        public function getExtra(): array { return $this->data['extra'] ?? []; }
        public function getAutoload(): array { return $this->data['autoload'] ?? []; }
        public function getDevAutoload(): array { return $this->data['autoload-dev'] ?? []; }
        public function getBinaries(): array { return $this->data['bin'] ?? []; }
        public function getScripts(): array { return $this->data['scripts'] ?? []; }
        public function getKeywords(): array { return $this->data['keywords'] ?? []; }
        public function getLicense(): array { return (array) ($this->data['license'] ?? []); }
        public function getAuthors(): array { return $this->data['authors'] ?? []; }
        public function getHomepage(): ?string { return $this->data['homepage'] ?? null; }
        public function getSourceType(): ?string { return $this->data['source']['type'] ?? null; }
        public function getSourceUrl(): ?string { return $this->data['source']['url'] ?? null; }
        public function getSourceReference(): ?string { return $this->data['source']['reference'] ?? null; }
        public function getDistType(): ?string { return $this->data['dist']['type'] ?? null; }
        public function getDistUrl(): ?string { return $this->data['dist']['url'] ?? null; }
        public function getDistReference(): ?string { return $this->data['dist']['reference'] ?? null; }
        public function getSuggests(): array { return $this->data['suggest'] ?? []; }
        public function isDev(): bool { return str_ends_with($this->version, '-dev'); }
        public function getUniqueName(): string { return $this->getName() . '-' . $this->version; }
        public function getPrettyString(): string { return $this->prettyName . ' ' . $this->prettyVersion; }

        public function getRequires(): array { return $this->links('require', 'requires'); }
        public function getDevRequires(): array { return $this->links('require-dev', 'requires (for development)'); }
        public function getConflicts(): array { return $this->links('conflict', 'conflicts'); }
        public function getProvides(): array { return $this->links('provide', 'provides'); }
        public function getReplaces(): array { return $this->links('replace', 'replaces'); }

        private function links(string $section, string $description): array
        {
            return Link::fromMap($this->getName(), $description, $this->data[$section] ?? []);
        }
    }

    class RootPackage extends Package implements RootPackageInterface
    {
        public function getConfig(): array { return $this->data['config'] ?? []; }
        public function getMinimumStability(): string { return $this->data['minimum-stability'] ?? 'stable'; }
        public function getPreferStable(): bool { return (bool) ($this->data['prefer-stable'] ?? false); }
        public function getRepositories(): array { return $this->data['repositories'] ?? []; }
    }

    class Link
    {
        private function __construct(
            private string $source,
            private string $target,
            private string $description,
            private string $constraint,
        ) {}

        public static function fromMap(string $source, string $description, array $constraints): array
        {
            $links = [];
            foreach ($constraints as $target => $constraint) {
                $target = strtolower($target);
                $links[$target] = new self($source, $target, $description, $constraint);
            }
            return $links;
        }

        public function getSource(): string { return $this->source; }
        public function getTarget(): string { return $this->target; }
        public function getDescription(): string { return $this->description; }
        public function getPrettyConstraint(): string { return $this->constraint; }
    }

    class Locker
    {
        public function isLocked(): bool { return \phprs_composer_query('lock', 'locked'); }
        public function isFresh(): bool { return \phprs_composer_query('lock', 'fresh'); }

        public function getLockData(): array
        {
            $data = \phprs_composer_query('lock', 'data');
            if ($data === null) {
                throw new \LogicException('No lockfile found. Unable to read locked packages');
            }
            return $data;
        }

        private function field(string $key)
        {
            if (!\phprs_composer_query('lock', 'exists')) {
                throw new \LogicException('No lockfile found. Unable to read locked packages');
            }
            return \phprs_composer_query('lock', 'field', $key);
        }

        public function getMinimumStability(): string { return $this->field('minimum-stability') ?? 'stable'; }
        public function getStabilityFlags(): array { return $this->field('stability-flags') ?? []; }
        public function getPreferStable(): ?bool { return $this->field('prefer-stable') ?? null; }
        public function getPreferLowest(): ?bool { return $this->field('prefer-lowest') ?? null; }
        public function getPlatformOverrides(): array { return $this->field('platform-overrides') ?? []; }
        public function getAliases(): array { return $this->field('aliases') ?? []; }
        public function getPluginApi() { return $this->field('plugin-api-version') ?? '1.1.0'; }

        public function getDevPackageNames(): array
        {
            $names = [];
            foreach ($this->field('packages-dev') ?? [] as $package) {
                $names[] = strtolower($package['name']);
            }
            return $names;
        }

        public function getPlatformRequirements(bool $withDevReqs = false): array
        {
            $requirements = Link::fromMap('__root__', 'requires', $this->field('platform') ?? []);
            if ($withDevReqs) {
                $requirements = array_merge(
                    $requirements,
                    Link::fromMap('__root__', 'requires', $this->field('platform-dev') ?? []),
                );
            }
            return $requirements;
        }

        public function getLockedRepository(bool $withDevReqs = false): \Composer\Repository\LockArrayRepository
        {
            $data = $this->getLockData();
            $packages = $data['packages'];
            if ($withDevReqs) {
                if (!isset($data['packages-dev'])) {
                    throw new \RuntimeException('The lock file does not contain require-dev information, run install with the --no-dev option or delete it and run composer update to generate a new lock file.');
                }
                $packages = array_merge($packages, $data['packages-dev']);
            }
            return new \Composer\Repository\LockArrayRepository(array_map(
                static fn (array $package) => Package::fromData($package),
                $packages,
            ));
        }
    }
}

namespace Composer\Repository {
    interface RepositoryInterface extends \Countable
    {
        public function getPackages(): array;
    }

    class LockArrayRepository implements RepositoryInterface
    {
        public function __construct(private array $packages = []) {}
        public function getPackages(): array { return $this->packages; }
        public function count(): int { return count($this->packages); }
    }
}
