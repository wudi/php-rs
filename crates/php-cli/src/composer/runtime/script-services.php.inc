namespace Composer\Semver\Constraint {
    class Bound
    {
        private static ?self $zero = null;
        private static ?self $positiveInfinity = null;

        public function __construct(private ?string $version, private bool $inclusive) {}

        public static function zero(): self
        {
            return self::$zero ??= new self('0.0.0.0-dev', true);
        }

        public static function positiveInfinity(): self
        {
            return self::$positiveInfinity ??= new self(null, false);
        }

        public function getVersion(): ?string { return $this->version; }
        public function isInclusive(): bool { return $this->inclusive; }
        public function isZero(): bool { return $this->version === '0.0.0.0-dev' && $this->inclusive; }
        public function isPositiveInfinity(): bool { return $this->version === null && !$this->inclusive; }

        public function compareTo(self $other, string $operator): bool
        {
            if ($this->isPositiveInfinity()) {
                return $other->isPositiveInfinity() ? str_contains($operator, '=') : str_starts_with($operator, '>');
            }
            if ($other->isPositiveInfinity()) {
                return str_starts_with($operator, '<');
            }
            $cmp = version_compare((string) $this->version, (string) $other->version);
            if ($cmp === 0) {
                $cmp = ((int) $this->inclusive) <=> ((int) $other->inclusive);
            }
            return match ($operator) {
                '<' => $cmp < 0,
                '<=' => $cmp <= 0,
                '>' => $cmp > 0,
                '>=' => $cmp >= 0,
                '==', '=' => $cmp === 0,
                '!=', '<>' => $cmp !== 0,
                default => false,
            };
        }

        public function __toString(): string
        {
            if ($this->isPositiveInfinity()) {
                return 'positive infinity';
            }
            return ($this->inclusive ? '[' : '(') . $this->version . ($this->inclusive ? ']' : ')');
        }
    }

    interface ConstraintInterface
    {
        public function matches(ConstraintInterface $provider): bool;
        public function setPrettyString(?string $prettyString): void;
        public function getPrettyString(): string;
        public function getLowerBound(): Bound;
        public function getUpperBound(): Bound;
        public function __toString(): string;
    }

    class Constraint implements ConstraintInterface
    {
        private string $operator;
        private string $version;
        private ?string $prettyString = null;

        public function __construct(string $operator, string $version)
        {
            $this->operator = $operator === '=' ? '==' : $operator;
            $this->version = $version;
        }

        public function getOperator(): string { return $this->operator; }
        public function getVersion(): string { return $this->version; }

        public function setPrettyString(?string $prettyString): void
        {
            $this->prettyString = $prettyString;
        }

        public function getPrettyString(): string
        {
            return $this->prettyString ?? $this->__toString();
        }

        public function getLowerBound(): Bound
        {
            return match ($this->operator) {
                '==', '>=' => new Bound($this->version, true),
                '>' => new Bound($this->version, false),
                default => Bound::zero(),
            };
        }

        public function getUpperBound(): Bound
        {
            return match ($this->operator) {
                '==', '<=' => new Bound($this->version, true),
                '<' => new Bound($this->version, false),
                default => Bound::positiveInfinity(),
            };
        }

        public function matches(ConstraintInterface $provider): bool
        {
            if ($provider instanceof MatchNoneConstraint) {
                return false;
            }
            if ($provider instanceof MatchAllConstraint) {
                return true;
            }
            return (bool) \phprs_composer_query('constraint', 'matches', json_encode([
                'left' => $this->toExpr(),
                'right' => $provider instanceof self ? $provider->toExpr() : (string) $provider,
            ]));
        }

        public function toExpr(): string
        {
            return $this->operator . ' ' . $this->version;
        }

        public function __toString(): string
        {
            return $this->operator . ' ' . $this->version;
        }
    }

    class MatchAllConstraint implements ConstraintInterface
    {
        private ?string $prettyString = null;
        public function matches(ConstraintInterface $provider): bool { return !($provider instanceof MatchNoneConstraint); }
        public function setPrettyString(?string $prettyString): void { $this->prettyString = $prettyString; }
        public function getPrettyString(): string { return $this->prettyString ?? '*'; }
        public function getLowerBound(): Bound { return Bound::zero(); }
        public function getUpperBound(): Bound { return Bound::positiveInfinity(); }
        public function __toString(): string { return '*'; }
    }

    class MatchNoneConstraint implements ConstraintInterface
    {
        private ?string $prettyString = null;
        public function matches(ConstraintInterface $provider): bool { return false; }
        public function setPrettyString(?string $prettyString): void { $this->prettyString = $prettyString; }
        public function getPrettyString(): string { return $this->prettyString ?? '[]'; }
        public function getLowerBound(): Bound { return Bound::zero(); }
        public function getUpperBound(): Bound { return Bound::zero(); }
        public function __toString(): string { return '[]'; }
    }

    class MultiConstraint implements ConstraintInterface
    {
        private array $constraints;
        private bool $conjunctive;
        private ?string $prettyString = null;

        public function __construct(array $constraints, bool $conjunctive = true)
        {
            $this->constraints = array_values($constraints);
            $this->conjunctive = $conjunctive;
        }

        public function getConstraints(): array { return $this->constraints; }
        public function isConjunctive(): bool { return $this->conjunctive; }
        public function isDisjunctive(): bool { return !$this->conjunctive; }
        public function setPrettyString(?string $prettyString): void { $this->prettyString = $prettyString; }
        public function getPrettyString(): string { return $this->prettyString ?? $this->__toString(); }

        public function getLowerBound(): Bound
        {
            if ($this->constraints === []) {
                return Bound::zero();
            }
            $result = null;
            foreach ($this->constraints as $c) {
                $b = $c->getLowerBound();
                if ($result === null) {
                    $result = $b;
                } elseif ($this->conjunctive ? $b->compareTo($result, '>') : $b->compareTo($result, '<')) {
                    $result = $b;
                }
            }
            return $result ?? Bound::zero();
        }

        public function getUpperBound(): Bound
        {
            if ($this->constraints === []) {
                return Bound::positiveInfinity();
            }
            $result = null;
            foreach ($this->constraints as $c) {
                $b = $c->getUpperBound();
                if ($result === null) {
                    $result = $b;
                } elseif ($this->conjunctive ? $b->compareTo($result, '<') : $b->compareTo($result, '>')) {
                    $result = $b;
                }
            }
            return $result ?? Bound::positiveInfinity();
        }

        public function matches(ConstraintInterface $provider): bool
        {
            if ($provider instanceof MatchNoneConstraint) {
                return false;
            }
            if ($this->conjunctive) {
                foreach ($this->constraints as $c) {
                    if (!$c->matches($provider)) {
                        return false;
                    }
                }
                return true;
            }
            foreach ($this->constraints as $c) {
                if ($c->matches($provider)) {
                    return true;
                }
            }
            return false;
        }

        public function __toString(): string
        {
            $sep = $this->conjunctive ? ' ' : ' || ';
            return '[' . implode($sep, array_map('strval', $this->constraints)) . ']';
        }
    }

    final class RawConstraint implements ConstraintInterface
    {
        private ?array $cachedBounds = null;

        public function __construct(private string $expression, private ?string $pretty = null) {}

        private function bounds(): array
        {
            return $this->cachedBounds ??= (array) \phprs_composer_query('constraint', 'bounds', json_encode([
                'constraint' => $this->expression,
            ]));
        }

        public function getLowerBound(): Bound
        {
            $b = $this->bounds()['lower'] ?? null;
            return is_array($b) ? new Bound($b['version'], (bool) $b['inclusive']) : Bound::zero();
        }

        public function getUpperBound(): Bound
        {
            $b = $this->bounds()['upper'] ?? null;
            return is_array($b) ? new Bound($b['version'], (bool) $b['inclusive']) : Bound::positiveInfinity();
        }

        public function matches(ConstraintInterface $provider): bool
        {
            if ($provider instanceof MatchNoneConstraint) {
                return false;
            }
            if ($provider instanceof MatchAllConstraint) {
                return true;
            }
            $other = $provider instanceof self ? $provider->expression : (string) $provider;
            return (bool) \phprs_composer_query('constraint', 'matches', json_encode([
                'left' => $this->expression,
                'right' => $other,
            ]));
        }

        public function setPrettyString(?string $prettyString): void { $this->pretty = $prettyString; }
        public function getPrettyString(): string { return $this->pretty ?? $this->expression; }
        public function __toString(): string
        {
            return (string) \phprs_composer_query('constraint', 'display', json_encode([
                'constraint' => $this->expression,
            ]));
        }
    }
}

namespace Composer\Semver {
    use Composer\Semver\Constraint\Constraint;
    use Composer\Semver\Constraint\ConstraintInterface;
    use Composer\Semver\Constraint\MatchAllConstraint;
    use Composer\Semver\Constraint\RawConstraint;

    class Intervals
    {
        public static function compactConstraint(ConstraintInterface $constraint): ConstraintInterface
        {
            return $constraint;
        }

        public static function haveIntersections(ConstraintInterface $a, ConstraintInterface $b): bool
        {
            return $a->matches($b);
        }
    }

    class VersionParser
    {
        public const DEFAULT_BRANCH_ALIAS = '9999999-dev';

        public function normalize(string $version, ?string $fullVersion = null): string
        {
            $normalized = \phprs_composer_query('version', $version);
            if ($normalized === null) {
                throw new \UnexpectedValueException('Invalid version string "' . ($fullVersion ?? $version) . '"');
            }
            return $normalized;
        }

        public function normalizeBranch(string $name): string
        {
            $name = trim($name);
            if (in_array($name, ['master', 'trunk', 'default'], true)) {
                return self::DEFAULT_BRANCH_ALIAS;
            }
            return 'dev-' . $name;
        }

        public function parseConstraints(string $constraints): ConstraintInterface
        {
            $trimmed = trim($constraints);
            if ($trimmed === '*' || $trimmed === '') {
                $c = new MatchAllConstraint();
                $c->setPrettyString($constraints);
                return $c;
            }
            $c = new RawConstraint($trimmed, $constraints);
            return $c;
        }

        public static function parseStability(string $version): string
        {
            $version = strtolower($version);
            if (str_starts_with($version, 'dev-') || str_ends_with($version, '-dev')) {
                return 'dev';
            }
            if (preg_match('/-(alpha|a)\d*$/', $version)) { return 'alpha'; }
            if (preg_match('/-(beta|b)\d*$/', $version)) { return 'beta'; }
            if (preg_match('/-rc\d*$/', $version)) { return 'RC'; }
            return 'stable';
        }
    }

    class Comparator
    {
        public static function compare(string $v1, string $operator, string $v2): bool
        {
            $parser = new VersionParser();
            $n1 = $parser->normalize($v1);
            $n2 = $parser->normalize($v2);
            return version_compare($n1, $n2, $operator);
        }

        public static function greaterThan(string $v1, string $v2): bool { return self::compare($v1, '>', $v2); }
        public static function greaterThanOrEqualTo(string $v1, string $v2): bool { return self::compare($v1, '>=', $v2); }
        public static function lessThan(string $v1, string $v2): bool { return self::compare($v1, '<', $v2); }
        public static function lessThanOrEqualTo(string $v1, string $v2): bool { return self::compare($v1, '<=', $v2); }
        public static function equalTo(string $v1, string $v2): bool { return self::compare($v1, '==', $v2); }
        public static function notEqualTo(string $v1, string $v2): bool { return self::compare($v1, '!=', $v2); }
    }

    class Semver
    {
        public static function satisfies(string $version, string $constraints): bool
        {
            $parser = new VersionParser();
            $provider = new Constraint('==', $parser->normalize($version));
            return $parser->parseConstraints($constraints)->matches($provider);
        }

        public static function satisfiedBy(array $versions, string $constraints): array
        {
            return array_values(array_filter($versions, static fn ($v) => self::satisfies($v, $constraints)));
        }

        public static function sort(array $versions): array
        {
            usort($versions, static fn ($a, $b) => Comparator::equalTo($a, $b) ? 0 : (Comparator::lessThan($a, $b) ? -1 : 1));
            return $versions;
        }

        public static function rsort(array $versions): array
        {
            return array_reverse(self::sort($versions));
        }
    }
}

namespace Composer\Package\Version {
    class VersionParser extends \Composer\Semver\VersionParser {}
}

namespace Composer\Util\Http {
    class Response
    {
        public function __construct(
            private array $request,
            private int $statusCode,
            private array $headers,
            private ?string $body,
        ) {}

        public function getStatusCode(): int { return $this->statusCode; }
        public function getStatusMessage(): ?string { return null; }
        public function getHeaders(): array { return $this->headers; }
        public function getHeader(string $name): ?string
        {
            $prefix = strtolower($name) . ':';
            foreach ($this->headers as $line) {
                if (str_starts_with(strtolower($line), $prefix)) {
                    return trim(substr($line, strlen($prefix)));
                }
            }
            return null;
        }
        public function getBody(): ?string { return $this->body; }
        public function decodeJson()
        {
            return json_decode((string) $this->body, true, 512, JSON_THROW_ON_ERROR);
        }
        public function collect(): void {}
        public function getRequest(): array { return $this->request; }
    }
}

namespace Composer\Util {
    use Composer\Util\Http\Response;

    class HttpDownloader
    {
        private array $options = [];

        public function __construct(array $options = [])
        {
            $this->options = $options;
        }

        public function getOptions(): array { return $this->options; }

        public function setOptions(array $options): void
        {
            $this->options = array_replace_recursive($this->options, $options);
        }

        public function get(string $url, array $options = []): Response
        {
            $merged = array_replace_recursive($this->options, $options);
            $res = \phprs_composer_query('http', 'get', json_encode(['url' => $url, 'options' => $merged]));
            return new Response(['url' => $url, 'options' => $merged], (int) $res['status'], $res['headers'], $res['body']);
        }

        public function copy(string $url, string $to, array $options = []): Response
        {
            $merged = array_replace_recursive($this->options, $options);
            $res = \phprs_composer_query('http', 'copy', json_encode(['url' => $url, 'copyTo' => $to, 'options' => $merged]));
            return new Response(['url' => $url, 'copyTo' => $to, 'options' => $merged], (int) $res['status'], $res['headers'], $res['body']);
        }

        public function add(string $url, array $options = [])
        {
            try {
                $response = $this->get($url, $options);
                return new \PhpRs\Composer\SyncPromise(true, $response);
            } catch (\Throwable $e) {
                return new \PhpRs\Composer\SyncPromise(false, $e);
            }
        }

        public function addCopy(string $url, string $to, array $options = [])
        {
            try {
                $response = $this->copy($url, $to, $options);
                return new \PhpRs\Composer\SyncPromise(true, $response);
            } catch (\Throwable $e) {
                return new \PhpRs\Composer\SyncPromise(false, $e);
            }
        }

        public function wait(?int $index = null): void {}
    }

    class Filesystem
    {
        private ?ProcessExecutor $processExecutor;

        public function __construct(?ProcessExecutor $executor = null)
        {
            $this->processExecutor = $executor;
        }

        public function ensureDirectoryExists(string $directory): void
        {
            if (!is_dir($directory) && !@mkdir($directory, 0777, true) && !is_dir($directory)) {
                throw new \RuntimeException("Could not create directory $directory");
            }
        }

        public function remove(string $file): bool
        {
            if (is_dir($file) && !is_link($file)) {
                return $this->removeDirectory($file);
            }
            return $this->unlink($file);
        }

        public function removeDirectory(string $directory): bool
        {
            if (!is_dir($directory) && !is_link($directory)) {
                return true;
            }
            if (is_link($directory)) {
                return @unlink($directory);
            }
            $it = new \RecursiveIteratorIterator(
                new \RecursiveDirectoryIterator($directory, \FilesystemIterator::SKIP_DOTS),
                \RecursiveIteratorIterator::CHILD_FIRST
            );
            foreach ($it as $item) {
                if ($item->isDir() && !$item->isLink()) {
                    @rmdir($item->getPathname());
                } else {
                    @unlink($item->getPathname());
                }
            }
            return @rmdir($directory);
        }

        public function removeDirectoryPhp(string $directory): bool { return $this->removeDirectory($directory); }

        public function emptyDirectory(string $dir, bool $ensureDirectoryExists = true): void
        {
            if (is_dir($dir)) {
                foreach (new \FilesystemIterator($dir, \FilesystemIterator::SKIP_DOTS) as $item) {
                    $this->remove($item->getPathname());
                }
            } elseif ($ensureDirectoryExists) {
                $this->ensureDirectoryExists($dir);
            }
        }

        public function unlink(string $path): bool
        {
            return !file_exists($path) && !is_link($path) ? true : @unlink($path);
        }

        public function rename(string $source, string $target): void
        {
            $this->ensureDirectoryExists(dirname($target));
            if (!@rename($source, $target)) {
                $this->copy($source, $target);
                $this->remove($source);
            }
        }

        public function copy(string $source, string $target): bool
        {
            if (!is_dir($source)) {
                $this->ensureDirectoryExists(dirname($target));
                return copy($source, $target);
            }
            $this->ensureDirectoryExists($target);
            $it = new \RecursiveIteratorIterator(
                new \RecursiveDirectoryIterator($source, \FilesystemIterator::SKIP_DOTS),
                \RecursiveIteratorIterator::SELF_FIRST
            );
            foreach ($it as $item) {
                $dest = $target . DIRECTORY_SEPARATOR . $it->getSubPathName();
                if ($item->isDir()) {
                    $this->ensureDirectoryExists($dest);
                } else {
                    copy($item->getPathname(), $dest);
                }
            }
            return true;
        }

        public function isDirEmpty(string $dir): bool
        {
            if (!is_dir($dir)) {
                return true;
            }
            foreach (scandir($dir) as $entry) {
                if ($entry !== '.' && $entry !== '..') {
                    return false;
                }
            }
            return true;
        }

        public function isAbsolutePath(string $path): bool
        {
            return str_starts_with($path, '/') || str_starts_with($path, '\\') || (bool) preg_match('{^[a-zA-Z]:[/\\\\]}', $path);
        }

        public function normalizePath(string $path): string
        {
            $path = str_replace('\\', '/', $path);
            $prefix = '';
            $absolute = '';
            if (str_starts_with($path, '//') && strlen($path) > 2) {
                $absolute = '//';
                $path = substr($path, 2);
            }
            if (str_contains($path, ':') && preg_match('{^([0-9a-z]{2,}+:(?://(?:[a-z]:)?)?|[a-z]:)}i', $path, $m)) {
                $prefix = $m[1];
                $path = substr($path, strlen($prefix));
            }
            if (str_starts_with($path, '/')) {
                $absolute = '/';
                $path = substr($path, 1);
            }
            $parts = [];
            $up = false;
            foreach (explode('/', $path) as $chunk) {
                if ($chunk === '..' && ($absolute !== '' || $up)) {
                    array_pop($parts);
                    $up = !($parts === [] || end($parts) === '..');
                } elseif ($chunk !== '.' && $chunk !== '') {
                    $parts[] = $chunk;
                    $up = $chunk !== '..';
                }
            }
            return $prefix . $absolute . implode('/', $parts);
        }

        public function findShortestPath(string $from, string $to, bool $directories = false, bool $preferRelative = false): string
        {
            if (!$this->isAbsolutePath($from) || !$this->isAbsolutePath($to)) {
                throw new \InvalidArgumentException(sprintf('$from (%s) and $to (%s) must be absolute paths.', $from, $to));
            }
            $from = $this->normalizePath($from);
            $to = $this->normalizePath($to);
            if ($directories) {
                $from = rtrim($from, '/') . '/dummy_file';
            }
            if (dirname($from) === dirname($to)) {
                return './' . basename($to);
            }
            $commonPath = $to;
            while (strpos($from . '/', $commonPath . '/') !== 0 && $commonPath !== '/' && !preg_match('{^[A-Z]:/?$}i', $commonPath)) {
                $commonPath = strtr(dirname($commonPath), '\\', '/');
            }
            if (strpos($from, $commonPath) !== 0) {
                return $to;
            }
            $commonPath = rtrim($commonPath, '/') . '/';
            $sourcePathDepth = substr_count((string) substr($from, strlen($commonPath)), '/');
            $commonPathCode = str_repeat('../', $sourcePathDepth);
            if (!$preferRelative && $commonPath === '/' && $sourcePathDepth > 1) {
                return $to;
            }
            $result = $commonPathCode . substr($to, strlen($commonPath));
            return $result === '' ? './' : $result;
        }

        public function findShortestPathCode(string $from, string $to, bool $directories = false, bool $staticCode = false, bool $preferRelative = false): string
        {
            if (!$this->isAbsolutePath($from) || !$this->isAbsolutePath($to)) {
                throw new \InvalidArgumentException(sprintf('$from (%s) and $to (%s) must be absolute paths.', $from, $to));
            }
            $from = $this->normalizePath($from);
            $to = $this->normalizePath($to);
            if ($from === $to) {
                return $directories ? '__DIR__' : '__FILE__';
            }
            $commonPath = $to;
            while (strpos($from . '/', $commonPath . '/') !== 0 && $commonPath !== '/' && !preg_match('{^[A-Z]:/?$}i', $commonPath) && $commonPath !== '.') {
                $commonPath = strtr(dirname($commonPath), '\\', '/');
            }
            if (strpos($from, $commonPath) !== 0 || $commonPath === '.') {
                return var_export($to, true);
            }
            $commonPath = rtrim($commonPath, '/') . '/';
            if (str_starts_with($to, $from . '/')) {
                return '__DIR__ . ' . var_export((string) substr($to, strlen($from)), true);
            }
            $sourcePathDepth = substr_count((string) substr($from, strlen($commonPath)), '/') + (int) $directories;
            if (!$preferRelative && $commonPath === '/' && $sourcePathDepth > 1) {
                return var_export($to, true);
            }
            $commonPathCode = $staticCode
                ? "__DIR__ . '" . str_repeat('/..', $sourcePathDepth) . "'"
                : str_repeat('dirname(', $sourcePathDepth) . '__DIR__' . str_repeat(')', $sourcePathDepth);
            $relTarget = (string) substr($to, strlen($commonPath));
            return $commonPathCode . ($relTarget !== '' ? '.' . var_export('/' . $relTarget, true) : '');
        }

        public function rmdir(string $path): bool
        {
            return @rmdir($path);
        }

        public function copyThenRemove(string $source, string $target): void
        {
            $this->copy($source, $target);
            $this->remove($source);
        }

        public function size(string $path): int
        {
            if (!file_exists($path)) {
                throw new \RuntimeException("$path does not exist.");
            }
            if (!is_dir($path)) {
                return (int) filesize($path);
            }
            $total = 0;
            $it = new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($path, \FilesystemIterator::SKIP_DOTS));
            foreach ($it as $file) {
                if ($file->isFile()) {
                    $total += $file->getSize();
                }
            }
            return $total;
        }

        public function relativeSymlink(string $target, string $link): bool
        {
            $this->ensureDirectoryExists(dirname($link));
            $rel = $this->findShortestPath($link, $target, false, true);
            return @symlink($rel, $link);
        }

        public function isSymlinkedDirectory(string $directory): bool
        {
            return is_dir($directory) && is_link(rtrim($directory, '/\\'));
        }

        public function filePutContentsIfModified(string $path, string $content)
        {
            $current = @file_get_contents($path);
            if ($current === $content) {
                return 0;
            }
            return self::safeFilePutContents($path, $content);
        }

        public static function safeFilePutContents(string $path, string $content)
        {
            $dir = dirname($path);
            if (!is_dir($dir)) {
                @mkdir($dir, 0777, true);
            }
            return file_put_contents($path, $content);
        }

        public function safeCopy(string $source, string $target): void
        {
            $this->ensureDirectoryExists(dirname($target));
            copy($source, $target);
        }

        public static function isLocalPath(string $path): bool
        {
            return (bool) preg_match('{^(file://|/|/?[a-z]:[\\\\/]|\.\.[\\\\/]|[a-z0-9_.-]+[\\\\/])}i', $path);
        }

        public static function getPlatformPath(string $path): string
        {
            return DIRECTORY_SEPARATOR === '\\' ? str_replace('/', '\\', $path) : $path;
        }

        public static function isReadable(string $path): bool { return is_readable($path); }
        public static function trimTrailingSlash(string $path): string
        {
            $trimmed = rtrim($path, '/\\');
            return $trimmed === '' ? $path : $trimmed;
        }
        public function isJunction(string $junction): bool { return false; }
        public function junction(string $target, string $junction): void { $this->relativeSymlink($target, $junction); }
        public function removeJunction(string $junction): bool { return $this->remove($junction); }
    }

    class Platform
    {
        public static function isWindows(): bool { return DIRECTORY_SEPARATOR === '\\'; }
        public static function getEnv(string $name) { return getenv($name); }
        public static function putEnv(string $name, string $value): void { putenv($name . '=' . $value); }
        public static function clearEnv(string $name): void { putenv($name); }
        public static function getCwd(bool $allowEmpty = false): string { return getcwd() ?: ''; }
    }

    class ProcessExecutor
    {
        private static int $timeout = 300;
        private string $errorOutput = '';
        private $io;

        public function __construct($io = null)
        {
            $this->io = $io;
        }

        public static function getTimeout(): int { return self::$timeout; }
        public static function setTimeout(int $timeout): void { self::$timeout = $timeout; }

        public static function escape(?string $argument): string
        {
            if ($argument === null || $argument === '') {
                return '""';
            }
            return escapeshellarg($argument);
        }

        public function execute($command, &$output = null, ?string $cwd = null): int
        {
            $cmd = is_array($command) ? implode(' ', array_map([self::class, 'escape'], $command)) : (string) $command;
            $descriptors = [1 => ['pipe', 'w'], 2 => ['pipe', 'w']];
            $proc = proc_open($cmd, $descriptors, $pipes, $cwd);
            if (!is_resource($proc)) {
                $this->errorOutput = 'Failed to start process';
                return 1;
            }
            $out = (string) stream_get_contents($pipes[1]);
            $err = (string) stream_get_contents($pipes[2]);
            fclose($pipes[1]);
            fclose($pipes[2]);
            $this->errorOutput = $err;
            if (is_callable($output)) {
                if ($out !== '') {
                    $output('out', $out);
                }
                if ($err !== '') {
                    $output('err', $err);
                }
            } elseif (func_num_args() >= 2) {
                $output = $out;
            }
            return proc_close($proc);
        }

        public function executeTty($command, ?string $cwd = null): int
        {
            $out = '';
            return $this->execute($command, $out, $cwd);
        }

        public function getErrorOutput(): string
        {
            return $this->errorOutput;
        }

        public function splitLines(?string $output): array
        {
            $output = trim((string) $output);
            return $output === '' ? [] : (preg_split('{\r?\n}', $output) ?: []);
        }
    }

    class Loop
    {
        public function __construct(private HttpDownloader $httpDownloader) {}
        public function getHttpDownloader(): HttpDownloader { return $this->httpDownloader; }
        public function getProcessExecutor(): ProcessExecutor { return new ProcessExecutor(); }
        public function wait(array $promises, ?\Closure $progress = null): void {}
    }
}

namespace Composer\Config {
    interface ConfigSourceInterface
    {
        public function addRepository(string $name, $config, bool $append = true): void;
        public function removeRepository(string $name): void;
        public function addConfigSetting(string $name, $value): void;
        public function removeConfigSetting(string $name): void;
        public function addProperty(string $name, $value): void;
        public function removeProperty(string $name): void;
        public function addLink(string $type, string $name, string $value): void;
        public function removeLink(string $type, string $name): void;
        public function getName(): string;
    }

    class JsonConfigSource implements ConfigSourceInterface
    {
        public function __construct(private string $path) {}
        public function getName(): string { return $this->path; }

        public function addRepository(string $name, $config, bool $append = true): void
        {
            \phprs_composer_query('config-edit', 'add-property', json_encode(['name' => 'repositories', 'value' => [$name => $config]]));
        }

        public function removeRepository(string $name): void {}

        public function addConfigSetting(string $name, $value): void
        {
            \phprs_composer_query('config-edit', 'add-config-setting', json_encode(['name' => $name, 'value' => $value]));
        }

        public function removeConfigSetting(string $name): void
        {
            \phprs_composer_query('config-edit', 'remove-config-setting', json_encode(['name' => $name]));
        }

        public function addProperty(string $name, $value): void
        {
            \phprs_composer_query('config-edit', 'add-property', json_encode(['name' => $name, 'value' => $value]));
        }

        public function removeProperty(string $name): void
        {
            \phprs_composer_query('config-edit', 'remove-property', json_encode(['name' => $name]));
        }

        public function addLink(string $type, string $name, string $value): void
        {
            \phprs_composer_query('config-edit', 'add-link', json_encode(['type' => $type, 'name' => $name, 'value' => $value]));
        }

        public function removeLink(string $type, string $name): void
        {
            \phprs_composer_query('config-edit', 'remove-link', json_encode(['type' => $type, 'name' => $name]));
        }
    }
}

namespace Composer {
    class PartialComposer
    {
        public const VERSION = '2.11.2';
        public const RUNTIME_API_VERSION = '2.2.2';

        protected ?Config $config = null;
        protected ?\Composer\Package\RootPackageInterface $package = null;
        protected ?\Composer\Package\Locker $locker = null;
        protected ?\Composer\EventDispatcher\EventDispatcher $dispatcher = null;
        protected ?\Composer\Installer\InstallationManager $installationManager = null;
        protected ?\Composer\Plugin\PluginManager $pluginManager = null;
        protected ?\Composer\Downloader\DownloadManager $downloadManager = null;
        protected ?\Composer\Repository\RepositoryManager $repositoryManager = null;
        protected ?\Composer\Util\Loop $loop = null;

        public function getEventDispatcher(): \Composer\EventDispatcher\EventDispatcher
        {
            return $this->dispatcher ??= new \Composer\EventDispatcher\EventDispatcher();
        }

        public static function getVersion(): string { return self::VERSION; }

        public function getConfig(): Config
        {
            return $this->config ??= new Config();
        }

        public function setConfig(Config $config): void { $this->config = $config; }

        public function getPackage(): \Composer\Package\RootPackageInterface
        {
            return $this->package ??= \Composer\Package\RootPackage::fromData(
                \phprs_composer_query('project'),
            );
        }

        public function setPackage(\Composer\Package\RootPackageInterface $package): void { $this->package = $package; }

        public function getLocker(): \Composer\Package\Locker
        {
            return $this->locker ??= new \Composer\Package\Locker();
        }

        public function getInstallationManager(): \Composer\Installer\InstallationManager
        {
            return $this->installationManager ??= new \Composer\Installer\InstallationManager($this);
        }

        public function getPluginManager(): \Composer\Plugin\PluginManager
        {
            return $this->pluginManager ??= new \Composer\Plugin\PluginManager($this);
        }

        public function getDownloadManager(): \Composer\Downloader\DownloadManager
        {
            return $this->downloadManager ??= new \Composer\Downloader\DownloadManager($this);
        }

        public function getRepositoryManager(): \Composer\Repository\RepositoryManager
        {
            return $this->repositoryManager ??= new \Composer\Repository\RepositoryManager();
        }

        public function getLoop(): \Composer\Util\Loop
        {
            return $this->loop ??= new \Composer\Util\Loop(new \Composer\Util\HttpDownloader());
        }

        public function getAutoloadGenerator(): \Composer\Autoload\AutoloadGenerator
        {
            return new \Composer\Autoload\AutoloadGenerator();
        }
    }

    class Composer extends PartialComposer {}

    class Config
    {
        public const RELATIVE_PATHS = 1;
        public const SOURCE_UNKNOWN = 'unknown';
        public const SOURCE_COMMAND = 'command';

        private array $overrides = [];
        private ?\Composer\Config\ConfigSourceInterface $configSource = null;

        public function get(string $key, int $flags = 0)
        {
            if (array_key_exists($key, $this->overrides)) {
                return $this->overrides[$key];
            }
            return \phprs_composer_query('config', 'get', $key, (bool) ($flags & self::RELATIVE_PATHS));
        }

        public function has(string $key): bool
        {
            return array_key_exists($key, $this->overrides) || \phprs_composer_query('config', 'has', $key);
        }

        public function merge(array $config, string $source = self::SOURCE_UNKNOWN): void
        {
            if (isset($config['config']) && is_array($config['config'])) {
                foreach ($config['config'] as $k => $v) {
                    if (is_array($v) && isset($this->overrides[$k]) && is_array($this->overrides[$k])) {
                        $this->overrides[$k] = array_merge($this->overrides[$k], $v);
                    } else {
                        $this->overrides[$k] = $v;
                    }
                }
            }
        }

        public function getConfigSource(): \Composer\Config\ConfigSourceInterface
        {
            return $this->configSource ??= new \Composer\Config\JsonConfigSource(
                (string) \phprs_composer_query('manifest-path')
            );
        }

        public function setConfigSource(\Composer\Config\ConfigSourceInterface $source): void
        {
            $this->configSource = $source;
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
            return array_merge(
                \phprs_composer_query('config', 'all', '', (bool) ($flags & self::RELATIVE_PATHS)),
                $this->overrides,
            );
        }
    }
}

namespace Composer\Package {
    use Composer\Semver\Constraint\ConstraintInterface;
    use Composer\Semver\VersionParser;

    interface PackageInterface
    {
        public function getName(): string;
        public function getPrettyName(): string;
        public function getVersion(): string;
        public function getPrettyVersion(): string;
        public function getFullPrettyVersion(bool $truncate = true): string;
        public function getType(): string;
        public function getTargetDir(): ?string;
        public function getExtra(): array;
        public function getRequires(): array;
        public function getDevRequires(): array;
        public function getConflicts(): array;
        public function getProvides(): array;
        public function getReplaces(): array;
        public function getAutoload(): array;
        public function getDevAutoload(): array;
        public function getBinaries(): array;
        public function getInstallationSource(): ?string;
        public function getSourceType(): ?string;
        public function getSourceUrl(): ?string;
        public function getSourceReference(): ?string;
        public function getDistType(): ?string;
        public function getDistUrl(): ?string;
        public function getDistUrls(): array;
        public function getDistReference(): ?string;
        public function getDistSha1Checksum(): ?string;
        public function getTransportOptions(): array;
        public function isDev(): bool;
        public function getUniqueName(): string;
        public function getPrettyString(): string;
        public function getRepository(): ?\Composer\Repository\RepositoryInterface;
        public function setRepository(\Composer\Repository\RepositoryInterface $repository): void;
        public function __toString(): string;
    }

    interface CompletePackageInterface extends PackageInterface
    {
        public function getDescription(): ?string;
        public function getHomepage(): ?string;
        public function getKeywords(): array;
        public function getLicense(): array;
        public function getAuthors(): array;
        public function getSupport(): array;
        public function getFunding(): array;
        public function getScripts(): array;
        public function getSuggests(): array;
        public function isAbandoned(): bool;
        public function getReplacementPackage(): ?string;
    }

    interface RootPackageInterface extends CompletePackageInterface
    {
        public function getConfig(): array;
        public function getMinimumStability(): string;
        public function getPreferStable(): bool;
        public function getRepositories(): array;
        public function getAliases(): array;
        public function getStabilityFlags(): array;
        public function getReferences(): array;
    }

    abstract class BasePackage implements PackageInterface
    {
        public static array $supportedLinkTypes = [
            'require' => ['description' => 'requires', 'method' => 'requires'],
            'conflict' => ['description' => 'conflicts', 'method' => 'conflicts'],
            'provide' => ['description' => 'provides', 'method' => 'provides'],
            'replace' => ['description' => 'replaces', 'method' => 'replaces'],
            'require-dev' => ['description' => 'requires (for development)', 'method' => 'devRequires'],
        ];
    }

    class Package extends BasePackage implements CompletePackageInterface
    {
        protected array $data = [];
        protected ?string $installationSource = null;
        protected ?\Composer\Repository\RepositoryInterface $repository = null;

        public function __construct(
            protected string $prettyName,
            protected string $version,
            protected string $prettyVersion,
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
            $package->installationSource = $data['installation-source'] ?? null;
            return $package;
        }

        public function rawData(): array { return $this->data; }

        public function getName(): string { return strtolower($this->prettyName); }
        public function getPrettyName(): string { return $this->prettyName; }
        public function getVersion(): string { return $this->version; }
        public function getPrettyVersion(): string { return $this->prettyVersion; }
        public function getFullPrettyVersion(bool $truncate = true): string
        {
            if (!$this->isDev()) {
                return $this->prettyVersion;
            }
            $ref = $this->getSourceReference() ?? $this->getDistReference();
            if ($ref !== null && $ref !== '') {
                $short = ($truncate && strlen($ref) === 40) ? substr($ref, 0, 7) : $ref;
                return $this->prettyVersion . ' ' . $short;
            }
            return $this->prettyVersion;
        }
        public function getType(): string { return $this->data['type'] ?? 'library'; }
        public function setType(string $type): void { $this->data['type'] = $type; }
        public function getTargetDir(): ?string { return $this->data['target-dir'] ?? null; }
        public function setTargetDir(?string $targetDir): void { $this->data['target-dir'] = $targetDir; }
        public function getDescription(): ?string { return $this->data['description'] ?? null; }
        public function setDescription(?string $description): void { $this->data['description'] = $description; }
        public function getExtra(): array { return $this->data['extra'] ?? []; }
        public function setExtra(array $extra): void { $this->data['extra'] = $extra; }
        public function getAutoload(): array { return $this->data['autoload'] ?? []; }
        public function setAutoload(array $autoload): void { $this->data['autoload'] = $autoload; }
        public function getDevAutoload(): array { return $this->data['autoload-dev'] ?? []; }
        public function setDevAutoload(array $autoload): void { $this->data['autoload-dev'] = $autoload; }
        public function getBinaries(): array { return (array) ($this->data['bin'] ?? []); }
        public function setBinaries(array $binaries): void { $this->data['bin'] = $binaries; }
        public function getScripts(): array { return $this->data['scripts'] ?? []; }
        public function setScripts(array $scripts): void { $this->data['scripts'] = $scripts; }
        public function getKeywords(): array { return $this->data['keywords'] ?? []; }
        public function getLicense(): array { return (array) ($this->data['license'] ?? []); }
        public function getAuthors(): array { return $this->data['authors'] ?? []; }
        public function getHomepage(): ?string { return $this->data['homepage'] ?? null; }
        public function getSupport(): array { return $this->data['support'] ?? []; }
        public function getFunding(): array { return $this->data['funding'] ?? []; }
        public function getIncludePaths(): array { return $this->data['include-path'] ?? []; }
        public function getNotificationUrl(): ?string { return $this->data['notification-url'] ?? null; }
        public function setNotificationUrl(?string $url): void { $this->data['notification-url'] = $url; }
        public function getInstallationSource(): ?string { return $this->installationSource; }
        public function setInstallationSource(?string $source): void { $this->installationSource = $source; }
        public function getSourceType(): ?string { return $this->data['source']['type'] ?? null; }
        public function getSourceUrl(): ?string { return $this->data['source']['url'] ?? null; }
        public function getSourceReference(): ?string { return $this->data['source']['reference'] ?? null; }
        public function getSourceMirrors(): ?array { return $this->data['source']['mirrors'] ?? null; }
        public function getDistType(): ?string { return $this->data['dist']['type'] ?? null; }
        public function getDistUrl(): ?string { return $this->data['dist']['url'] ?? null; }
        public function getDistReference(): ?string { return $this->data['dist']['reference'] ?? null; }
        public function getDistSha1Checksum(): ?string { return $this->data['dist']['shasum'] ?? null; }
        public function getDistMirrors(): ?array { return $this->data['dist']['mirrors'] ?? null; }
        public function getDistUrls(): array
        {
            $url = $this->getDistUrl();
            $urls = $url !== null ? [$url] : [];
            foreach ($this->getDistMirrors() ?? [] as $mirror) {
                if (isset($mirror['url'])) {
                    if (!empty($mirror['preferred'])) {
                        array_unshift($urls, $mirror['url']);
                    } else {
                        $urls[] = $mirror['url'];
                    }
                }
            }
            return array_values(array_unique($urls));
        }
        public function getTransportOptions(): array { return $this->data['transport-options'] ?? []; }
        public function setTransportOptions(array $options): void { $this->data['transport-options'] = $options; }
        public function getSuggests(): array { return $this->data['suggest'] ?? []; }
        public function getReleaseDate(): ?\DateTimeInterface
        {
            return isset($this->data['time']) ? new \DateTimeImmutable($this->data['time']) : null;
        }
        public function isAbandoned(): bool { return !empty($this->data['abandoned']); }
        public function getReplacementPackage(): ?string
        {
            return is_string($this->data['abandoned'] ?? null) ? $this->data['abandoned'] : null;
        }
        public function isDefaultBranch(): bool { return (bool) ($this->data['default-branch'] ?? false); }
        public function isDev(): bool { return str_ends_with($this->version, '-dev') || str_starts_with($this->version, 'dev-'); }
        public function getUniqueName(): string { return $this->getName() . '-' . $this->version; }
        public function getPrettyString(): string { return $this->prettyName . ' ' . $this->prettyVersion; }
        public function getRepository(): ?\Composer\Repository\RepositoryInterface { return $this->repository; }
        public function setRepository(\Composer\Repository\RepositoryInterface $repository): void { $this->repository = $repository; }
        public function __toString(): string { return $this->getUniqueName(); }

        public function getRequires(): array { return $this->links('require', 'requires'); }
        public function getDevRequires(): array { return $this->links('require-dev', 'requires (for development)'); }
        public function getConflicts(): array { return $this->links('conflict', 'conflicts'); }
        public function getProvides(): array { return $this->links('provide', 'provides'); }
        public function getReplaces(): array { return $this->links('replace', 'replaces'); }

        public function setRequires(array $requires): void { $this->setLinks('require', $requires); }
        public function setDevRequires(array $requires): void { $this->setLinks('require-dev', $requires); }
        public function setConflicts(array $conflicts): void { $this->setLinks('conflict', $conflicts); }
        public function setProvides(array $provides): void { $this->setLinks('provide', $provides); }
        public function setReplaces(array $replaces): void { $this->setLinks('replace', $replaces); }

        private function links(string $section, string $description): array
        {
            return Link::fromMap($this->getName(), $description, $this->data[$section] ?? []);
        }

        private function setLinks(string $section, array $links): void
        {
            $map = [];
            foreach ($links as $k => $v) {
                if ($v instanceof Link) {
                    $map[$v->getTarget()] = $v->getPrettyConstraint();
                } else {
                    $map[(string) $k] = (string) $v;
                }
            }
            $this->data[$section] = $map;
        }
    }

    class CompletePackage extends Package {}

    class AliasPackage extends Package
    {
        private bool $rootPackageAlias = false;

        public function __construct(
            private PackageInterface $aliasOf,
            string $version,
            string $prettyVersion,
        ) {
            parent::__construct($aliasOf->getPrettyName(), $version, $prettyVersion);
            if ($aliasOf instanceof Package) {
                $this->data = $aliasOf->rawData();
            }
        }

        public function getAliasOf(): PackageInterface { return $this->aliasOf; }
        public function setRootPackageAlias(bool $value): void { $this->rootPackageAlias = $value; }
        public function isRootPackageAlias(): bool { return $this->rootPackageAlias; }
    }

    class CompleteAliasPackage extends AliasPackage {}

    class RootPackage extends CompletePackage implements RootPackageInterface
    {
        private array $aliases = [];
        private array $stabilityFlags = [];
        private array $references = [];

        public function getConfig(): array { return $this->data['config'] ?? []; }
        public function setConfig(array $config): void { $this->data['config'] = $config; }
        public function getMinimumStability(): string { return $this->data['minimum-stability'] ?? 'stable'; }
        public function setMinimumStability(string $minimumStability): void { $this->data['minimum-stability'] = $minimumStability; }
        public function getPreferStable(): bool { return (bool) ($this->data['prefer-stable'] ?? false); }
        public function setPreferStable(bool $preferStable): void { $this->data['prefer-stable'] = $preferStable; }
        public function getRepositories(): array { return $this->data['repositories'] ?? []; }
        public function setRepositories(array $repositories): void { $this->data['repositories'] = $repositories; }
        public function getAliases(): array { return $this->aliases; }
        public function setAliases(array $aliases): void { $this->aliases = $aliases; }
        public function getStabilityFlags(): array { return $this->stabilityFlags; }
        public function setStabilityFlags(array $stabilityFlags): void { $this->stabilityFlags = $stabilityFlags; }
        public function getReferences(): array { return $this->references; }
        public function setReferences(array $references): void { $this->references = $references; }
    }

    class Link
    {
        public const TYPE_REQUIRE = 'requires';
        public const TYPE_DEV_REQUIRE = 'requires (for development)';
        public const TYPE_PROVIDE = 'provides';
        public const TYPE_CONFLICT = 'conflicts';
        public const TYPE_REPLACE = 'replaces';

        private ?ConstraintInterface $parsedConstraint = null;

        public function __construct(
            private string $source,
            private string $target,
            private string|ConstraintInterface $constraint,
            private string $description = 'requires',
            private ?string $prettyConstraint = null,
        ) {
            if ($constraint instanceof ConstraintInterface) {
                $this->parsedConstraint = $constraint;
                $this->prettyConstraint ??= $constraint->getPrettyString();
            } else {
                $this->prettyConstraint ??= $constraint;
            }
        }

        public static function fromMap(string $source, string $description, array $constraints): array
        {
            $links = [];
            foreach ($constraints as $target => $constraint) {
                $target = strtolower($target);
                $links[$target] = new self($source, $target, (string) $constraint, $description, (string) $constraint);
            }
            return $links;
        }

        public function getSource(): string { return $this->source; }
        public function getTarget(): string { return $this->target; }
        public function getDescription(): string { return $this->description; }
        public function getPrettyConstraint(): string { return (string) $this->prettyConstraint; }
        public function getConstraint(): ConstraintInterface
        {
            return $this->parsedConstraint ??= (new VersionParser())->parseConstraints((string) $this->prettyConstraint);
        }
        public function __toString(): string
        {
            return $this->source . ' ' . $this->description . ' ' . $this->target . ' (' . $this->getPrettyConstraint() . ')';
        }
    }

    class Locker
    {
        private $lockFile;

        public function __construct($io = null, $lockFile = null, $installationManager = null, ?string $composerFileContents = null, $process = null)
        {
            $this->lockFile = $lockFile;
        }

        public static function getContentHash(string $composerFileContents): string
        {
            $content = json_decode($composerFileContents, true);
            if (!is_array($content)) {
                return md5($composerFileContents);
            }
            $relevantKeys = [
                'name', 'version', 'require', 'require-dev', 'conflict', 'replace',
                'provide', 'minimum-stability', 'prefer-stable', 'repositories', 'extra',
            ];
            $relevantContent = [];
            foreach (array_intersect($relevantKeys, array_keys($content)) as $key) {
                $relevantContent[$key] = $content[$key];
            }
            if (isset($content['config']['platform'])) {
                $relevantContent['config']['platform'] = $content['config']['platform'];
            }
            if (isset($content['config']['policy'])) {
                $relevantContent['config']['policy'] = $content['config']['policy'];
            }
            ksort($relevantContent);
            return md5(json_encode($relevantContent));
        }

        public function isLocked(): bool { return \phprs_composer_query('lock', 'locked'); }
        public function isFresh(): bool { return \phprs_composer_query('lock', 'fresh'); }

        public function getLockData(): array
        {
            if ($this->lockFile !== null && method_exists($this->lockFile, 'exists') && $this->lockFile->exists()) {
                return $this->lockFile->read();
            }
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
            $objs = array_map(static fn (array $package) => CompletePackage::fromData($package), $packages);
            $byName = [];
            foreach ($objs as $pkg) {
                $byName[$pkg->getName()] = $pkg;
            }
            foreach ($data['aliases'] ?? [] as $alias) {
                if (isset($byName[$alias['package']])) {
                    $aliasPkg = new CompleteAliasPackage($byName[$alias['package']], $alias['alias_normalized'], $alias['alias']);
                    $aliasPkg->setRootPackageAlias(true);
                    $objs[] = $aliasPkg;
                }
            }
            return new \Composer\Repository\LockArrayRepository($objs);
        }
    }
}

namespace Composer\Repository {
    use Composer\Package\AliasPackage;
    use Composer\Package\PackageInterface;
    use Composer\Semver\Constraint\Constraint;
    use Composer\Semver\Constraint\ConstraintInterface;
    use Composer\Semver\VersionParser;

    interface RepositoryInterface extends \Countable
    {
        public function hasPackage(PackageInterface $package): bool;
        public function findPackage(string $name, $constraint): ?PackageInterface;
        public function findPackages(string $name, $constraint = null): array;
        public function getPackages(): array;
    }

    interface InstalledRepositoryInterface extends RepositoryInterface
    {
        public function getCanonicalPackages(): array;
        public function getDevPackageNames(): array;
        public function setDevPackageNames(array $devPackageNames): void;
        public function isDevPackage(PackageInterface $package): bool;
        public function addPackage(PackageInterface $package): void;
        public function removePackage(PackageInterface $package): void;
        public function write(bool $devMode, \Composer\Installer\InstallationManager $installationManager): void;
    }

    interface WritableRepositoryInterface extends InstalledRepositoryInterface {}

    class ArrayRepository implements RepositoryInterface
    {
        protected array $packages = [];

        public function __construct(array $packages = [])
        {
            foreach ($packages as $package) {
                $this->addPackage($package);
            }
        }

        public function addPackage(PackageInterface $package): void
        {
            $this->packages[] = $package;
        }

        public function removePackage(PackageInterface $package): void
        {
            $id = $package->getUniqueName();
            $this->packages = array_values(array_filter(
                $this->packages,
                static fn (PackageInterface $p) => $p->getUniqueName() !== $id && $p->getName() !== $package->getName(),
            ));
        }

        public function hasPackage(PackageInterface $package): bool
        {
            foreach ($this->packages as $existing) {
                if ($existing->getName() === $package->getName() && $existing->getVersion() === $package->getVersion()) {
                    return true;
                }
            }
            return false;
        }

        public function findPackage(string $name, $constraint): ?PackageInterface
        {
            $matches = $this->findPackages($name, $constraint);
            return $matches[0] ?? null;
        }

        public function findPackages(string $name, $constraint = null): array
        {
            $name = strtolower($name);
            if ($constraint !== null && !($constraint instanceof ConstraintInterface)) {
                $constraint = (new VersionParser())->parseConstraints((string) $constraint);
            }
            $found = [];
            foreach ($this->packages as $package) {
                if ($package->getName() !== $name) {
                    continue;
                }
                if ($constraint !== null) {
                    $pkgConstraint = new Constraint('==', $package->getVersion());
                    if (!$constraint->matches($pkgConstraint)) {
                        continue;
                    }
                }
                $found[] = $package;
            }
            return $found;
        }

        public function getPackages(): array { return $this->packages; }
        public function count(): int { return count($this->packages); }
    }

    class LockArrayRepository extends ArrayRepository {}

    class WritableArrayRepository extends ArrayRepository implements WritableRepositoryInterface
    {
        protected array $devPackageNames = [];

        public function getCanonicalPackages(): array
        {
            return array_values(array_filter($this->packages, static fn ($p) => !($p instanceof AliasPackage)));
        }

        public function getDevPackageNames(): array { return $this->devPackageNames; }
        public function setDevPackageNames(array $devPackageNames): void { $this->devPackageNames = array_values($devPackageNames); }
        public function isDevPackage(PackageInterface $package): bool { return in_array($package->getName(), $this->devPackageNames, true); }
        public function write(bool $devMode, \Composer\Installer\InstallationManager $installationManager): void {}
    }

    class InstalledArrayRepository extends WritableArrayRepository {}

    class RootPackageRepository extends ArrayRepository
    {
        public function __construct(\Composer\Package\RootPackageInterface $package)
        {
            parent::__construct([$package]);
        }
    }

    class RepositoryManager
    {
        private array $repositories = [];
        private ?InstalledRepositoryInterface $localRepository = null;

        public function addRepository(RepositoryInterface $repository): void { $this->repositories[] = $repository; }
        public function prependRepository(RepositoryInterface $repository): void { array_unshift($this->repositories, $repository); }
        public function getRepositories(): array { return $this->repositories; }

        public function findPackage(string $name, $constraint): ?PackageInterface
        {
            foreach ($this->repositories as $repo) {
                if ($pkg = $repo->findPackage($name, $constraint)) {
                    return $pkg;
                }
            }
            return $this->getLocalRepository()->findPackage($name, $constraint);
        }

        public function findPackages(string $name, $constraint = null): array
        {
            $found = [];
            foreach ($this->repositories as $repo) {
                $found = array_merge($found, $repo->findPackages($name, $constraint));
            }
            if ($found === []) {
                $found = $this->getLocalRepository()->findPackages($name, $constraint);
            }
            return $found;
        }

        public function setLocalRepository(InstalledRepositoryInterface $repository): void
        {
            $this->localRepository = $repository;
        }

        public function getLocalRepository(): InstalledRepositoryInterface
        {
            if ($this->localRepository !== null) {
                return $this->localRepository;
            }
            $vendor = \PhpRs\Composer\ScriptCallbacks::composer()->getConfig()->get('vendor-dir');
            $installedPath = $vendor . '/composer/installed.json';
            $packages = [];
            $devNames = [];
            if (is_file($installedPath)) {
                $data = json_decode((string) file_get_contents($installedPath), true);
                if (is_array($data)) {
                    $entries = isset($data['packages']) && is_array($data['packages']) ? $data['packages'] : $data;
                    foreach ($entries as $entry) {
                        if (is_array($entry) && isset($entry['name'])) {
                            $packages[] = \Composer\Package\CompletePackage::fromData($entry);
                        }
                    }
                    $devNames = $data['dev-package-names'] ?? [];
                }
            }
            $repo = new InstalledFilesystemRepository($packages);
            $repo->setDevPackageNames($devNames);
            return $this->localRepository = $repo;
        }
    }
}
