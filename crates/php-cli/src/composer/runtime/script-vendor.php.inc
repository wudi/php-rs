namespace PhpRs\Composer {
    final class SyncPromise
    {
        public function __construct(private bool $resolved, private $value) {}

        public function then(?callable $onFulfilled = null, ?callable $onRejected = null): self
        {
            if ($this->resolved) {
                if ($onFulfilled === null) {
                    return $this;
                }
                try {
                    $next = $onFulfilled($this->value);
                    return $next instanceof self ? $next : new self(true, $next);
                } catch (\Throwable $e) {
                    return new self(false, $e);
                }
            }
            if ($onRejected === null) {
                return $this;
            }
            try {
                $next = $onRejected($this->value);
                return $next instanceof self ? $next : new self(true, $next);
            } catch (\Throwable $e) {
                return new self(false, $e);
            }
        }
    }

    final class VendorBundleAutoloader
    {
        private static bool $registered = false;
        private static array $loadedGroups = [];

        private const PREFIX_MAP = [
            'Symfony\\Component\\Process\\' => 'process',
            'Symfony\\Component\\Filesystem\\' => 'filesystem',
            'Symfony\\Component\\Finder\\' => 'finder',
            'Symfony\\Component\\Console\\Exception\\' => 'console_extra',
            'Symfony\\Component\\Console\\Output\\StreamOutput' => 'console_extra',
            'Composer\\Pcre\\' => 'pcre',
            'Composer\\Json\\' => 'json',
            'Composer\\Factory' => 'factory',
            'Composer\\Cache' => 'composer_extra',
            'Composer\\Autoload\\AutoloadGenerator' => 'composer_extra',
            'Composer\\Installer' => 'composer_extra',
            'Composer\\Command\\BaseConfigCommand' => 'composer_extra',
            'Composer\\Command\\GlobalCommand' => 'composer_extra',
            'Composer\\EventDispatcher\\ScriptExecutionException' => 'composer_extra',
            'Composer\\Util\\RemoteFilesystem' => 'composer_extra',
            'Composer\\Repository\\CompositeRepository' => 'composer_extra',
            'Composer\\Repository\\InstalledRepository' => 'composer_extra',
            'Composer\\Repository\\PlatformRepository' => 'composer_extra',
            'Composer\\Repository\\RepositoryFactory' => 'composer_extra',
            'Composer\\Repository\\RepositorySet' => 'composer_extra',
            'Composer\\Package\\Version\\VersionSelector' => 'composer_extra',
            'Seld\\JsonLint\\' => 'seld',
            'React\\Promise\\' => 'react',
            'Psr\\Log\\' => 'psr_log',
        ];

        public static function register(): void
        {
            if (self::$registered) {
                return;
            }
            self::$registered = true;
            spl_autoload_register([self::class, 'load'], true, false);
        }

        public static function load(string $class): void
        {
            $class = ltrim($class, '\\');
            foreach (self::PREFIX_MAP as $prefix => $group) {
                if ($class === $prefix || str_starts_with($class, $prefix)) {
                    if (isset(self::$loadedGroups[$group])) {
                        return;
                    }
                    self::$loadedGroups[$group] = true;
                    match ($group) {
                        'process' => self::loadProcess(),
                        'filesystem' => self::loadFilesystem(),
                        'finder' => self::loadFinder(),
                        'console_extra' => self::loadConsoleExtra(),
                        'pcre' => self::loadPcre(),
                        'json' => self::loadJson(),
                        'factory' => self::loadFactory(),
                        'composer_extra' => self::loadComposerExtra(),
                        'seld' => self::loadSeld(),
                        'react' => self::loadReact(),
                        'psr_log' => self::loadPsrLog(),
                    };
                    return;
                }
            }
        }

        private static function loadProcess(): void
        {
            eval(<<<'PHP'
namespace Symfony\Component\Process\Exception {
    interface ExceptionInterface extends \Throwable {}
    class RuntimeException extends \RuntimeException implements ExceptionInterface {}
    class LogicException extends \LogicException implements ExceptionInterface {}
    class InvalidArgumentException extends \InvalidArgumentException implements ExceptionInterface {}
    class ProcessFailedException extends RuntimeException
    {
        private \Symfony\Component\Process\Process $process;
        public function __construct(\Symfony\Component\Process\Process $process)
        {
            $this->process = $process;
            $error = sprintf(
                "The command \"%s\" failed.\n\nExit Code: %s(%s)\n\nWorking directory: %s",
                $process->getCommandLine(),
                (string) $process->getExitCode(),
                (string) $process->getExitCodeText(),
                (string) $process->getWorkingDirectory(),
            );
            parent::__construct($error);
        }
        public function getProcess(): \Symfony\Component\Process\Process { return $this->process; }
    }
    class ProcessTimedOutException extends RuntimeException
    {
        public const TYPE_GENERAL = 1;
        public const TYPE_IDLE = 2;
        private \Symfony\Component\Process\Process $process;
        private int $timeoutType;
        public function __construct(\Symfony\Component\Process\Process $process, int $timeoutType)
        {
            $this->process = $process;
            $this->timeoutType = $timeoutType;
            parent::__construct(sprintf('The process "%s" exceeded the timeout.', $process->getCommandLine()));
        }
        public function getProcess(): \Symfony\Component\Process\Process { return $this->process; }
        public function isGeneralTimeout(): bool { return $this->timeoutType === self::TYPE_GENERAL; }
        public function isIdleTimeout(): bool { return $this->timeoutType === self::TYPE_IDLE; }
    }
    class ProcessSignaledException extends RuntimeException
    {
        private \Symfony\Component\Process\Process $process;
        public function __construct(\Symfony\Component\Process\Process $process)
        {
            $this->process = $process;
            parent::__construct(sprintf('The process "%s" has been signaled.', $process->getCommandLine()));
        }
        public function getProcess(): \Symfony\Component\Process\Process { return $this->process; }
    }
}

namespace Symfony\Component\Process {
    class ExecutableFinder
    {
        private const CMD_BUILTINS = [
            'assoc', 'break', 'call', 'cd', 'chdir', 'cls', 'color', 'copy', 'date',
            'del', 'dir', 'echo', 'endlocal', 'erase', 'exit', 'for', 'ftype', 'goto',
            'help', 'if', 'label', 'md', 'mkdir', 'mklink', 'move', 'path', 'pause',
            'popd', 'prompt', 'pushd', 'rd', 'rem', 'ren', 'rename', 'rmdir', 'set',
            'setlocal', 'shift', 'start', 'time', 'title', 'type', 'ver', 'vol',
        ];

        private array $suffixes = [];

        public function setSuffixes(array $suffixes): void
        {
            $this->suffixes = $suffixes;
        }

        public function addSuffix(string $suffix): void
        {
            $this->suffixes[] = $suffix;
        }

        public function find(string $name, ?string $default = null, array $extraDirs = []): ?string
        {
            if ('\\' === \DIRECTORY_SEPARATOR && \in_array(strtolower($name), self::CMD_BUILTINS, true)) {
                return $name;
            }

            $pathEnv = getenv('PATH') ?: getenv('Path') ?: '';
            $dirs = array_merge(
                explode(\PATH_SEPARATOR, $pathEnv),
                $extraDirs
            );

            $suffixes = [];
            if ('\\' === \DIRECTORY_SEPARATOR) {
                $pathExt = getenv('PATHEXT');
                $suffixes = $this->suffixes;
                $suffixes = array_merge($suffixes, $pathExt ? explode(\PATH_SEPARATOR, $pathExt) : ['.exe', '.bat', '.cmd', '.com']);
            }
            $suffixes = '' !== pathinfo($name, PATHINFO_EXTENSION) ? array_merge([''], $suffixes) : array_merge($suffixes, ['']);
            foreach ($suffixes as $suffix) {
                foreach ($dirs as $dir) {
                    if ('' === $dir) {
                        $dir = '.';
                    }
                    if (@is_file($file = $dir . \DIRECTORY_SEPARATOR . $name . $suffix) && ('\\' === \DIRECTORY_SEPARATOR || @is_executable($file))) {
                        return $file;
                    }
                    if (!@is_dir($dir) && basename($dir) === $name . $suffix && @is_executable($dir)) {
                        return $dir;
                    }
                }
            }

            if ('\\' === \DIRECTORY_SEPARATOR || !\function_exists('exec') || \strlen($name) !== strcspn($name, '/' . \DIRECTORY_SEPARATOR)) {
                return $default;
            }

            $execResult = @exec('command -v -- ' . escapeshellarg($name));
            if (is_string($execResult) && $execResult !== '') {
                $pos = strpos($execResult, \PHP_EOL);
                $executablePath = $pos === false ? $execResult : substr($execResult, 0, $pos);
                if ($executablePath !== '' && @is_executable($executablePath)) {
                    return $executablePath;
                }
            }

            return $default;
        }
    }

    class PhpExecutableFinder
    {
        private ExecutableFinder $executableFinder;

        public function __construct()
        {
            $this->executableFinder = new ExecutableFinder();
        }

        public function find(bool $includeArgs = true): string|false
        {
            if ($php = getenv('PHP_BINARY')) {
                if (!is_executable($php) && !$php = $this->executableFinder->find($php)) {
                    return false;
                }
                if (@is_dir($php)) {
                    return false;
                }
                return $php;
            }

            $args = $this->findArguments();
            $args = $includeArgs && $args ? ' ' . implode(' ', $args) : '';

            if (\PHP_BINARY && \in_array(\PHP_SAPI, ['cli', 'cli-server', 'phpdbg'], true)) {
                return \PHP_BINARY . $args;
            }

            if ($php = getenv('PHP_PATH')) {
                if (!@is_executable($php) || @is_dir($php)) {
                    return false;
                }
                return $php;
            }

            if ($php = getenv('PHP_PEAR_PHP_BIN')) {
                if (@is_executable($php) && !@is_dir($php)) {
                    return $php;
                }
            }

            if (@is_executable($php = \PHP_BINDIR . ('\\' === \DIRECTORY_SEPARATOR ? '\\php.exe' : '/php')) && !@is_dir($php)) {
                return $php;
            }

            $dirs = [\PHP_BINDIR];
            if ('\\' === \DIRECTORY_SEPARATOR) {
                $dirs[] = 'C:\\xampp\\php\\';
            }

            return $this->executableFinder->find('php', false, $dirs) ?: false;
        }

        public function findArguments(): array
        {
            $arguments = [];
            if ('phpdbg' === \PHP_SAPI) {
                $arguments[] = '-qrr';
            }
            return $arguments;
        }
    }

    class InputStream implements \IteratorAggregate
    {
        private array $input = [];
        private bool $open = true;

        public function write($input): void
        {
            if ($input !== null) {
                $this->input[] = (string) $input;
            }
        }

        public function close(): void
        {
            $this->open = false;
        }

        public function isClosed(): bool
        {
            return !$this->open;
        }

        public function getIterator(): \Traversable
        {
            return new \ArrayIterator($this->input);
        }
    }

    class Process implements \IteratorAggregate
    {
        public const ERR = 'err';
        public const OUT = 'out';
        public const STATUS_READY = 'ready';
        public const STATUS_STARTED = 'started';
        public const STATUS_TERMINATED = 'terminated';

        public static array $exitCodes = [
            0 => 'OK',
            1 => 'General error',
            2 => 'Misuse of shell builtins',
            126 => 'Invoked command cannot execute',
            127 => 'Command not found',
            128 => 'Invalid exit argument',
        ];

        private string $commandline;
        private ?string $cwd;
        private ?array $env;
        private $input;
        private ?float $timeout;
        private ?float $idleTimeout = null;
        private string $status = self::STATUS_READY;
        private ?int $exitcode = null;
        private string $stdout = '';
        private string $stderr = '';
        private int $stdoutOffset = 0;
        private int $stderrOffset = 0;
        private bool $outputDisabled = false;
        private bool $tty = false;
        private bool $pty = false;
        private $proc = null;
        private array $pipes = [];

        public function __construct(array $command, ?string $cwd = null, ?array $env = null, $input = null, ?float $timeout = 60)
        {
            $this->commandline = implode(' ', array_map([self::class, 'escapeArgument'], $command));
            $this->cwd = $cwd ?? (getcwd() ?: null);
            $this->env = $env;
            $this->input = $input;
            $this->timeout = $timeout;
        }

        public static function fromShellCommandline(string $command, ?string $cwd = null, ?array $env = null, $input = null, ?float $timeout = 60): static
        {
            $p = new static([], $cwd, $env, $input, $timeout);
            $p->commandline = $command;
            return $p;
        }

        private static function escapeArgument(?string $argument): string
        {
            if ($argument === null || $argument === '') {
                return '""';
            }
            return escapeshellarg($argument);
        }

        public function run(?callable $callback = null, array $env = []): int
        {
            $this->start($callback, $env);
            return $this->wait($callback);
        }

        public function mustRun(?callable $callback = null, array $env = []): static
        {
            if ($this->run($callback, $env) !== 0) {
                throw new Exception\ProcessFailedException($this);
            }
            return $this;
        }

        public function start(?callable $callback = null, array $env = []): void
        {
            $this->stdout = '';
            $this->stderr = '';
            $this->stdoutOffset = 0;
            $this->stderrOffset = 0;
            $this->exitcode = null;
            $this->status = self::STATUS_STARTED;

            $mergedEnv = null;
            if ($this->env !== null || $env !== []) {
                $mergedEnv = array_merge($_ENV, getenv() ?: [], $this->env ?? [], $env);
                foreach ($mergedEnv as $k => $v) {
                    if ($v === false) {
                        unset($mergedEnv[$k]);
                    }
                }
            }

            $descriptors = [
                0 => ['pipe', 'r'],
                1 => ['pipe', 'w'],
                2 => ['pipe', 'w'],
            ];
            $proc = @proc_open($this->commandline, $descriptors, $pipes, $this->cwd, $mergedEnv);
            if (!is_resource($proc)) {
                $this->status = self::STATUS_TERMINATED;
                $this->exitcode = 1;
                throw new Exception\RuntimeException('Unable to launch a new process.');
            }
            $this->proc = $proc;
            $this->pipes = $pipes;

            if ($this->input !== null) {
                if (is_resource($this->input)) {
                    stream_copy_to_stream($this->input, $this->pipes[0]);
                } elseif ($this->input instanceof \Traversable) {
                    foreach ($this->input as $chunk) {
                        fwrite($this->pipes[0], (string) $chunk);
                    }
                } else {
                    fwrite($this->pipes[0], (string) $this->input);
                }
            }
            fclose($this->pipes[0]);
            unset($this->pipes[0]);
        }

        public function wait(?callable $callback = null): int
        {
            if ($this->status === self::STATUS_TERMINATED) {
                return (int) $this->exitcode;
            }
            if (!is_resource($this->proc)) {
                throw new Exception\LogicException('Process must be started before calling "wait()".');
            }
            $out = isset($this->pipes[1]) ? (string) stream_get_contents($this->pipes[1]) : '';
            $err = isset($this->pipes[2]) ? (string) stream_get_contents($this->pipes[2]) : '';
            if (isset($this->pipes[1])) {
                fclose($this->pipes[1]);
            }
            if (isset($this->pipes[2])) {
                fclose($this->pipes[2]);
            }
            $this->pipes = [];
            $code = proc_close($this->proc);
            $this->proc = null;
            $this->status = self::STATUS_TERMINATED;
            $this->exitcode = $code;

            if (!$this->outputDisabled) {
                $this->stdout = $out;
                $this->stderr = $err;
                if ($callback !== null) {
                    if ($out !== '') {
                        $callback(self::OUT, $out);
                    }
                    if ($err !== '') {
                        $callback(self::ERR, $err);
                    }
                }
            }
            return $this->exitcode;
        }

        public function stop(float $timeout = 10, ?int $signal = null): ?int
        {
            if (is_resource($this->proc)) {
                @proc_terminate($this->proc, $signal ?? 15);
                return $this->wait();
            }
            return $this->exitcode;
        }

        public function isRunning(): bool { return $this->status === self::STATUS_STARTED; }
        public function isStarted(): bool { return $this->status !== self::STATUS_READY; }
        public function isTerminated(): bool { return $this->status === self::STATUS_TERMINATED; }
        public function getStatus(): string { return $this->status; }
        public function isSuccessful(): bool { return $this->exitcode === 0; }
        public function getExitCode(): ?int { return $this->exitcode; }
        public function getExitCodeText(): ?string
        {
            if ($this->exitcode === null) {
                return null;
            }
            return self::$exitCodes[$this->exitcode] ?? 'Unknown error';
        }

        public function getOutput(): string { return $this->stdout; }
        public function getErrorOutput(): string { return $this->stderr; }
        public function getIncrementalOutput(): string
        {
            $data = substr($this->stdout, $this->stdoutOffset);
            $this->stdoutOffset = strlen($this->stdout);
            return $data;
        }
        public function getIncrementalErrorOutput(): string
        {
            $data = substr($this->stderr, $this->stderrOffset);
            $this->stderrOffset = strlen($this->stderr);
            return $data;
        }
        public function clearOutput(): static { $this->stdout = ''; $this->stdoutOffset = 0; return $this; }
        public function clearErrorOutput(): static { $this->stderr = ''; $this->stderrOffset = 0; return $this; }
        public function disableOutput(): static { $this->outputDisabled = true; return $this; }
        public function enableOutput(): static { $this->outputDisabled = false; return $this; }
        public function isOutputDisabled(): bool { return $this->outputDisabled; }

        public function getCommandLine(): string { return $this->commandline; }
        public function getWorkingDirectory(): ?string { return $this->cwd; }
        public function setWorkingDirectory(string $cwd): static { $this->cwd = $cwd; return $this; }
        public function getEnv(): array { return $this->env ?? []; }
        public function setEnv(array $env): static { $this->env = $env; return $this; }
        public function getInput() { return $this->input; }
        public function setInput($input): static { $this->input = $input; return $this; }
        public function getTimeout(): ?float { return $this->timeout; }
        public function setTimeout(?float $timeout): static { $this->timeout = $timeout; return $this; }
        public function getIdleTimeout(): ?float { return $this->idleTimeout; }
        public function setIdleTimeout(?float $timeout): static { $this->idleTimeout = $timeout; return $this; }
        public function setTty(bool $tty): static { $this->tty = $tty; return $this; }
        public function isTty(): bool { return $this->tty; }
        public function setPty(bool $bool): static { $this->pty = $bool; return $this; }
        public function isPty(): bool { return $this->pty; }
        public static function isTtySupported(): bool { return false; }
        public static function isPtySupported(): bool { return false; }

        public function getIterator(int $flags = 0): \Traversable
        {
            if ($this->status === self::STATUS_STARTED) {
                $this->wait();
            }
            $items = [];
            if ($this->stdout !== '') {
                $items[] = [self::OUT, $this->stdout];
            }
            if ($this->stderr !== '') {
                $items[] = [self::ERR, $this->stderr];
            }
            return (function () use ($items) {
                foreach ($items as [$type, $data]) {
                    yield $type => $data;
                }
            })();
        }
    }

    class PhpProcess extends Process
    {
        public function __construct(string $script, ?string $cwd = null, ?array $env = null, int $timeout = 60, ?array $php = null)
        {
            if ($php === null) {
                $finder = new PhpExecutableFinder();
                $bin = $finder->find(false) ?: 'php';
                $php = array_merge([$bin], $finder->findArguments());
            }
            parent::__construct($php, $cwd, $env, $script, (float) $timeout);
        }
    }
}
PHP);
        }

        private static function loadFilesystem(): void
        {
            eval(<<<'PHP'
namespace Symfony\Component\Filesystem\Exception {
    interface ExceptionInterface extends \Throwable {}
    interface IOExceptionInterface extends ExceptionInterface { public function getPath(): ?string; }
    class IOException extends \RuntimeException implements IOExceptionInterface
    {
        public function __construct(string $message, int $code = 0, ?\Throwable $previous = null, private ?string $path = null)
        {
            parent::__construct($message, $code, $previous);
        }
        public function getPath(): ?string { return $this->path; }
    }
    class FileNotFoundException extends IOException {}
    class InvalidArgumentException extends \InvalidArgumentException implements ExceptionInterface {}
    class RuntimeException extends \RuntimeException implements ExceptionInterface {}
}

namespace Symfony\Component\Filesystem {
    class Path
    {
        public static function canonicalize(string $path): string
        {
            if ($path === '') {
                return '';
            }
            $path = str_replace('\\', '/', $path);
            if (str_starts_with($path, '~')) {
                $home = getenv('HOME') ?: '';
                if ($home !== '') {
                    $path = rtrim($home, '/') . substr($path, 1);
                }
            }
            $prefix = '';
            if (str_starts_with($path, '/')) {
                $prefix = '/';
                $path = ltrim($path, '/');
            } elseif (preg_match('#^([a-zA-Z]:)/(.*)$#', $path, $m)) {
                $prefix = strtolower($m[1]) . '/';
                $path = $m[2];
            }
            $parts = [];
            foreach (explode('/', $path) as $part) {
                if ($part === '' || $part === '.') {
                    continue;
                }
                if ($part === '..') {
                    if ($parts !== [] && end($parts) !== '..') {
                        array_pop($parts);
                    } elseif ($prefix === '') {
                        $parts[] = '..';
                    }
                } else {
                    $parts[] = $part;
                }
            }
            $result = $prefix . implode('/', $parts);
            return $result === '' ? '.' : $result;
        }

        public static function normalize(string $path): string
        {
            return str_replace('\\', '/', $path);
        }

        public static function join(string ...$paths): string
        {
            $parts = [];
            foreach ($paths as $i => $p) {
                if ($p === '') {
                    continue;
                }
                $p = str_replace('\\', '/', $p);
                $parts[] = $i === 0 ? rtrim($p, '/') : trim($p, '/');
            }
            return self::canonicalize(implode('/', $parts));
        }

        public static function isAbsolute(string $path): bool
        {
            return str_starts_with($path, '/') || str_starts_with($path, '\\') || (bool) preg_match('#^[a-zA-Z]:[/\\\\]#', $path);
        }

        public static function isRelative(string $path): bool
        {
            return !self::isAbsolute($path);
        }

        public static function makeAbsolute(string $path, string $basePath): string
        {
            if (self::isAbsolute($path)) {
                return self::canonicalize($path);
            }
            return self::canonicalize(rtrim($basePath, '/\\') . '/' . $path);
        }

        public static function makeRelative(string $path, string $basePath): string
        {
            $path = self::canonicalize($path);
            $basePath = self::canonicalize($basePath);
            if ($path === $basePath) {
                return '';
            }
            $pParts = explode('/', trim($path, '/'));
            $bParts = explode('/', trim($basePath, '/'));
            $i = 0;
            while (isset($pParts[$i], $bParts[$i]) && $pParts[$i] === $bParts[$i]) {
                $i++;
            }
            $rel = array_merge(array_fill(0, count($bParts) - $i, '..'), array_slice($pParts, $i));
            return implode('/', $rel);
        }

        public static function getDirectory(string $path): string
        {
            $path = self::canonicalize($path);
            $dir = dirname($path);
            return $dir === '.' && !str_starts_with($path, '.') ? '' : $dir;
        }

        public static function getFilename(string $path): string
        {
            return basename(str_replace('\\', '/', $path));
        }

        public static function getFilenameWithoutExtension(string $path, ?string $extension = null): string
        {
            $name = self::getFilename($path);
            if ($extension !== null) {
                $ext = '.' . ltrim($extension, '.');
                return str_ends_with($name, $ext) ? substr($name, 0, -strlen($ext)) : $name;
            }
            return pathinfo($name, PATHINFO_FILENAME);
        }

        public static function getExtension(string $path, bool $forceLowerCase = false): string
        {
            $ext = pathinfo(str_replace('\\', '/', $path), PATHINFO_EXTENSION);
            return $forceLowerCase ? strtolower($ext) : $ext;
        }

        public static function isBasePath(string $basePath, string $ofPath): bool
        {
            $basePath = rtrim(self::canonicalize($basePath), '/');
            $ofPath = self::canonicalize($ofPath);
            return $ofPath === $basePath || str_starts_with($ofPath, $basePath . '/');
        }
    }

    class Filesystem
    {
        public function exists($files): bool
        {
            foreach (is_iterable($files) ? $files : [$files] as $file) {
                if (!file_exists($file) && !is_link($file)) {
                    return false;
                }
            }
            return true;
        }

        public function mkdir($dirs, int $mode = 0777): void
        {
            foreach (is_iterable($dirs) ? $dirs : [$dirs] as $dir) {
                if (!is_dir($dir) && !@mkdir($dir, $mode, true) && !is_dir($dir)) {
                    throw new Exception\IOException("Failed to create \"$dir\".", 0, null, $dir);
                }
            }
        }

        public function remove($files): void
        {
            $fs = new \Composer\Util\Filesystem();
            foreach (is_iterable($files) ? $files : [$files] as $file) {
                $fs->remove((string) $file);
            }
        }

        public function copy(string $originFile, string $targetFile, bool $overwriteNewerFiles = false): void
        {
            $this->mkdir(dirname($targetFile));
            if (!$overwriteNewerFiles && is_file($targetFile) && filemtime($originFile) <= filemtime($targetFile)) {
                return;
            }
            if (!@copy($originFile, $targetFile)) {
                throw new Exception\IOException("Failed to copy \"$originFile\" to \"$targetFile\".", 0, null, $originFile);
            }
        }

        public function rename(string $origin, string $target, bool $overwrite = false): void
        {
            if (!$overwrite && $this->exists($target)) {
                throw new Exception\IOException("Cannot rename because the target \"$target\" already exists.", 0, null, $target);
            }
            $this->mkdir(dirname($target));
            if (!@rename($origin, $target)) {
                throw new Exception\IOException("Cannot rename \"$origin\" to \"$target\".", 0, null, $origin);
            }
        }

        public function touch($files, ?int $time = null, ?int $atime = null): void
        {
            foreach (is_iterable($files) ? $files : [$files] as $file) {
                $this->mkdir(dirname($file));
                if ($time !== null) {
                    touch($file, $time, $atime ?? $time);
                } else {
                    touch($file);
                }
            }
        }

        public function chmod($files, int $mode, int $umask = 0000, bool $recursive = false): void
        {
            foreach (is_iterable($files) ? $files : [$files] as $file) {
                @chmod($file, $mode & ~$umask);
                if ($recursive && is_dir($file) && !is_link($file)) {
                    $this->chmod(new \FilesystemIterator($file), $mode, $umask, true);
                }
            }
        }

        public function symlink(string $originDir, string $targetDir, bool $copyOnWindows = false): void
        {
            $this->mkdir(dirname($targetDir));
            if (is_link($targetDir)) {
                @unlink($targetDir);
            }
            if (!@symlink($originDir, $targetDir)) {
                if ($copyOnWindows && DIRECTORY_SEPARATOR === '\\') {
                    $this->mirror($originDir, $targetDir);
                    return;
                }
                throw new Exception\IOException("Failed to create symbolic link from \"$originDir\" to \"$targetDir\".", 0, null, $targetDir);
            }
        }

        public function readlink(string $path, bool $canonicalize = false): ?string
        {
            if (!$canonicalize) {
                if (!is_link($path)) {
                    return null;
                }
                $target = @readlink($path);
                return $target === false ? null : $target;
            }
            $real = @realpath($path);
            return $real === false ? null : $real;
        }

        public function makePathRelative(string $endPath, string $startPath): string
        {
            $rel = Path::makeRelative($endPath, $startPath);
            if ($rel === '') {
                return './';
            }
            return rtrim($rel, '/') . '/';
        }

        public function mirror(string $originDir, string $targetDir, ?\Traversable $iterator = null, array $options = []): void
        {
            $this->mkdir($targetDir);
            $it = $iterator ?? new \RecursiveIteratorIterator(
                new \RecursiveDirectoryIterator($originDir, \FilesystemIterator::SKIP_DOTS),
                \RecursiveIteratorIterator::SELF_FIRST
            );
            foreach ($it as $item) {
                $sub = substr($item->getPathname(), strlen(rtrim($originDir, '/\\')) + 1);
                $dest = rtrim($targetDir, '/\\') . DIRECTORY_SEPARATOR . $sub;
                if ($item->isDir()) {
                    $this->mkdir($dest);
                } else {
                    $this->copy($item->getPathname(), $dest, (bool) ($options['override'] ?? false));
                }
            }
        }

        public function isAbsolutePath(string $file): bool
        {
            return Path::isAbsolute($file);
        }

        public function tempnam(string $dir, string $prefix, string $suffix = ''): string
        {
            $this->mkdir($dir);
            $tmp = tempnam($dir, $prefix);
            if ($tmp === false) {
                throw new Exception\IOException('Unable to create temporary file.');
            }
            if ($suffix !== '') {
                $withSuffix = $tmp . $suffix;
                @rename($tmp, $withSuffix);
                return $withSuffix;
            }
            return $tmp;
        }

        public function dumpFile(string $filename, $content): void
        {
            $this->mkdir(dirname($filename));
            if (file_put_contents($filename, $content) === false) {
                throw new Exception\IOException("Failed to write file \"$filename\".", 0, null, $filename);
            }
        }

        public function appendToFile(string $filename, $content): void
        {
            $this->mkdir(dirname($filename));
            if (file_put_contents($filename, $content, FILE_APPEND) === false) {
                throw new Exception\IOException("Failed to write file \"$filename\".", 0, null, $filename);
            }
        }
    }
}
PHP);
        }

        private static function loadFinder(): void
        {
            eval(<<<'PHP'
namespace Symfony\Component\Finder\Exception {
    class DirectoryNotFoundException extends \InvalidArgumentException {}
}

namespace Symfony\Component\Finder {
    class SplFileInfo extends \SplFileInfo
    {
        public function __construct(string $file, private string $relativePath, private string $relativePathname)
        {
            parent::__construct($file);
        }

        public function getRelativePath(): string { return $this->relativePath; }
        public function getRelativePathname(): string { return $this->relativePathname; }
        public function getFilenameWithoutExtension(): string { return pathinfo($this->getFilename(), PATHINFO_FILENAME); }
        public function getContents(): string
        {
            $contents = file_get_contents($this->getPathname());
            if ($contents === false) {
                throw new \RuntimeException('Failed to read file ' . $this->getPathname());
            }
            return $contents;
        }
    }

    class Finder implements \IteratorAggregate, \Countable
    {
        private array $dirs = [];
        private int $mode = 0; // 1 = files, 2 = dirs
        private array $names = [];
        private array $notNames = [];
        private array $paths = [];
        private array $notPaths = [];
        private array $exclude = [];
        private array $filters = [];
        private bool $ignoreDotFiles = true;
        private bool $ignoreVcs = true;
        private bool $followLinks = false;
        private bool $sortByName = false;
        private ?int $minDepth = null;
        private ?int $maxDepth = null;

        public static function create(): static { return new static(); }
        public function files(): static { $this->mode = 1; return $this; }
        public function directories(): static { $this->mode = 2; return $this; }
        public function in($dirs): static
        {
            foreach (is_array($dirs) ? $dirs : [$dirs] as $dir) {
                if (!is_dir($dir)) {
                    throw new Exception\DirectoryNotFoundException("The \"$dir\" directory does not exist.");
                }
                $this->dirs[] = rtrim($dir, '/\\');
            }
            return $this;
        }
        public function name($patterns): static { foreach ((array) $patterns as $p) $this->names[] = $p; return $this; }
        public function notName($patterns): static { foreach ((array) $patterns as $p) $this->notNames[] = $p; return $this; }
        public function path($patterns): static { foreach ((array) $patterns as $p) $this->paths[] = $p; return $this; }
        public function notPath($patterns): static { foreach ((array) $patterns as $p) $this->notPaths[] = $p; return $this; }
        public function exclude($dirs): static { foreach ((array) $dirs as $d) $this->exclude[] = trim($d, '/\\'); return $this; }
        public function filter(\Closure $closure): static { $this->filters[] = $closure; return $this; }
        public function ignoreDotFiles(bool $ignore): static { $this->ignoreDotFiles = $ignore; return $this; }
        public function ignoreVCS(bool $ignore): static { $this->ignoreVcs = $ignore; return $this; }
        public function ignoreUnreadableDirs(bool $ignore = true): static { return $this; }
        public function followLinks(): static { $this->followLinks = true; return $this; }
        public function sortByName(bool $useNaturalSort = false): static { $this->sortByName = true; return $this; }
        public function depth($levels): static
        {
            foreach ((array) $levels as $level) {
                $s = trim((string) $level);
                if (preg_match('/^(?:==?\s*)?(\d+)$/', $s, $m)) {
                    $this->minDepth = (int) $m[1];
                    $this->maxDepth = (int) $m[1];
                } elseif (preg_match('/^<=\s*(\d+)$/', $s, $m)) {
                    $this->maxDepth = (int) $m[1];
                } elseif (preg_match('/^<\s*(\d+)$/', $s, $m)) {
                    $this->maxDepth = max(0, ((int) $m[1]) - 1);
                } elseif (preg_match('/^>=\s*(\d+)$/', $s, $m)) {
                    $this->minDepth = (int) $m[1];
                } elseif (preg_match('/^>\s*(\d+)$/', $s, $m)) {
                    $this->minDepth = ((int) $m[1]) + 1;
                }
            }
            return $this;
        }

        private static function patternToRegex(string $pattern): string
        {
            if (strlen($pattern) >= 2 && $pattern[0] === $pattern[strlen($pattern) - 1] && in_array($pattern[0], ['/', '#', '~'], true)) {
                return $pattern;
            }
            $escaped = preg_quote($pattern, '#');
            $escaped = str_replace(['\\*', '\\?'], ['[^/]*', '[^/]'], $escaped);
            return '#^' . $escaped . '$#';
        }

        private function matchesPatterns(string $subject, array $patterns): bool
        {
            foreach ($patterns as $pattern) {
                if (preg_match(self::patternToRegex($pattern), $subject)) {
                    return true;
                }
            }
            return false;
        }

        private function collect(): array
        {
            $results = [];
            $vcsDirs = ['.git', '.svn', '.hg', '_darcs', 'CVS'];
            foreach ($this->dirs as $base) {
                $flags = \FilesystemIterator::SKIP_DOTS;
                if ($this->followLinks) {
                    $flags |= \FilesystemIterator::FOLLOW_SYMLINKS;
                }
                $dirIt = new \RecursiveDirectoryIterator($base, $flags);
                $it = new \RecursiveIteratorIterator($dirIt, \RecursiveIteratorIterator::SELF_FIRST);
                if ($this->maxDepth !== null) {
                    $it->setMaxDepth($this->maxDepth);
                }
                foreach ($it as $item) {
                    if ($this->minDepth !== null && $it->getDepth() < $this->minDepth) {
                        continue;
                    }
                    $relPathName = str_replace('\\', '/', substr($item->getPathname(), strlen($base) + 1));
                    $segments = explode('/', $relPathName);
                    $skip = false;
                    foreach ($segments as $seg) {
                        if ($this->ignoreDotFiles && str_starts_with($seg, '.')) {
                            $skip = true;
                            break;
                        }
                        if ($this->ignoreVcs && in_array($seg, $vcsDirs, true)) {
                            $skip = true;
                            break;
                        }
                    }
                    if ($skip) {
                        continue;
                    }
                    foreach ($this->exclude as $ex) {
                        if ($relPathName === $ex || str_starts_with($relPathName, $ex . '/')) {
                            $skip = true;
                            break;
                        }
                    }
                    if ($skip) {
                        continue;
                    }
                    if ($this->mode === 1 && !$item->isFile()) {
                        continue;
                    }
                    if ($this->mode === 2 && !$item->isDir()) {
                        continue;
                    }
                    $filename = $item->getFilename();
                    if ($this->names !== [] && !$this->matchesPatterns($filename, $this->names)) {
                        continue;
                    }
                    if ($this->notNames !== [] && $this->matchesPatterns($filename, $this->notNames)) {
                        continue;
                    }
                    if ($this->paths !== [] && !$this->matchesPatterns($relPathName, $this->paths)) {
                        continue;
                    }
                    if ($this->notPaths !== [] && $this->matchesPatterns($relPathName, $this->notPaths)) {
                        continue;
                    }
                    $relDir = dirname($relPathName);
                    if ($relDir === '.') {
                        $relDir = '';
                    }
                    $info = new SplFileInfo($item->getPathname(), $relDir, $relPathName);
                    foreach ($this->filters as $filter) {
                        if ($filter($info) === false) {
                            $skip = true;
                            break;
                        }
                    }
                    if (!$skip) {
                        $results[$item->getPathname()] = $info;
                    }
                }
            }
            if ($this->sortByName) {
                ksort($results);
            }
            return $results;
        }

        public function getIterator(): \Traversable { return new \ArrayIterator($this->collect()); }
        public function count(): int { return count($this->collect()); }
        public function hasResults(): bool { return $this->count() > 0; }
    }
}
PHP);
        }

        private static function loadPcre(): void
        {
            eval(<<<'PHP'
namespace Composer\Pcre {
    class PcreException extends \RuntimeException {}

    class Preg
    {
        public static function isMatch(string $pattern, string $subject, &$matches = null, int $flags = 0, int $offset = 0): bool
        {
            $res = preg_match($pattern, $subject, $matches, $flags, $offset);
            if ($res === false) {
                throw new PcreException("preg_match failed for $pattern");
            }
            return $res > 0;
        }

        public static function isMatchAll(string $pattern, string $subject, &$matches = null, int $flags = 0, int $offset = 0): bool
        {
            $res = preg_match_all($pattern, $subject, $matches, $flags, $offset);
            if ($res === false) {
                throw new PcreException("preg_match_all failed for $pattern");
            }
            return $res > 0;
        }

        public static function replace($pattern, $replacement, string $subject, int $limit = -1, &$count = null): string
        {
            $res = preg_replace($pattern, $replacement, $subject, $limit, $count);
            if ($res === null) {
                throw new PcreException('preg_replace failed');
            }
            return $res;
        }

        public static function replaceCallback($pattern, callable $replacement, string $subject, int $limit = -1, &$count = null, int $flags = 0): string
        {
            $res = preg_replace_callback($pattern, $replacement, $subject, $limit, $count, $flags);
            if ($res === null) {
                throw new PcreException('preg_replace_callback failed');
            }
            return $res;
        }

        public static function split(string $pattern, string $subject, int $limit = -1, int $flags = 0): array
        {
            $res = preg_split($pattern, $subject, $limit, $flags);
            if ($res === false) {
                throw new PcreException("preg_split failed for $pattern");
            }
            return $res;
        }

        public static function grep(string $pattern, array $array, int $flags = 0): array
        {
            $res = preg_grep($pattern, $array, $flags);
            if ($res === false) {
                throw new PcreException("preg_grep failed for $pattern");
            }
            return $res;
        }
    }
}
PHP);
        }

        private static function loadJson(): void
        {
            eval(<<<'PHP'
namespace Composer\Json {
    class JsonFile
    {
        public const JSON_PRETTY_PRINT = 128;
        public const JSON_UNESCAPED_SLASHES = 64;
        public const JSON_UNESCAPED_UNICODE = 256;

        public function __construct(private string $path, private $httpDownloader = null, private $io = null) {}

        public function getPath(): string { return $this->path; }
        public function exists(): bool { return is_file($this->path); }

        public function read(): array
        {
            $content = @file_get_contents($this->path);
            if ($content === false) {
                throw new \RuntimeException("Could not read {$this->path}");
            }
            return self::parseJson($content, $this->path);
        }

        public function write(array $hash, int $options = 448): void
        {
            $dir = dirname($this->path);
            if (!is_dir($dir)) {
                mkdir($dir, 0777, true);
            }
            $json = self::encode($hash, $options) . "\n";
            if (file_put_contents($this->path, $json) === false) {
                throw new \RuntimeException("Could not write {$this->path}");
            }
        }

        public static function encode($data, int $options = 448, string $indent = '    '): string
        {
            $json = json_encode($data, $options | JSON_THROW_ON_ERROR);
            if (($options & JSON_PRETTY_PRINT) && $indent !== '    ') {
                $json = preg_replace_callback('/^( +)/m', fn($m) => str_repeat($indent, (int) (strlen($m[1]) / 4)), $json);
            }
            return $json;
        }

        public static function parseJson(string $json, ?string $file = null)
        {
            $data = json_decode($json, true);
            if (json_last_error() !== JSON_ERROR_NONE) {
                throw new \RuntimeException(($file ? "$file: " : '') . json_last_error_msg());
            }
            return $data;
        }
    }

    class JsonManipulator
    {
        private array $data;

        public function __construct(private string $contents)
        {
            $decoded = json_decode($contents, true);
            $this->data = is_array($decoded) ? $decoded : [];
        }

        public function getContents(): string
        {
            return $this->contents;
        }

        private function sync(): bool
        {
            $this->contents = JsonFile::encode($this->data) . "\n";
            return true;
        }

        public function addLink(string $type, string $package, string $constraint, bool $sortPackages = false): bool
        {
            if (!isset($this->data[$type]) || !is_array($this->data[$type])) {
                $this->data[$type] = [];
            }
            $this->data[$type][$package] = $constraint;
            if ($sortPackages) {
                ksort($this->data[$type]);
            }
            return $this->sync();
        }

        public function removeLink(string $type, string $package): bool
        {
            if (isset($this->data[$type]) && is_array($this->data[$type])) {
                unset($this->data[$type][$package]);
                return $this->sync();
            }
            return true;
        }

        public function addMainKey(string $key, $content): bool
        {
            $this->data[$key] = $content;
            return $this->sync();
        }

        public function removeMainKey(string $key): bool
        {
            unset($this->data[$key]);
            return $this->sync();
        }

        public function removeMainKeyIfEmpty(string $key): bool
        {
            if (isset($this->data[$key]) && $this->data[$key] === []) {
                unset($this->data[$key]);
                return $this->sync();
            }
            return true;
        }

        public function changeEmptyMainKeyFromAssocToList(string $key): bool
        {
            return true;
        }

        public function addSubNode(string $mainNode, string $name, $value, bool $append = true): bool
        {
            if (!isset($this->data[$mainNode]) || !is_array($this->data[$mainNode])) {
                $this->data[$mainNode] = [];
            }
            $parts = explode('.', $name);
            $cursor = &$this->data[$mainNode];
            while (count($parts) > 1) {
                $p = array_shift($parts);
                if (!isset($cursor[$p]) || !is_array($cursor[$p])) {
                    $cursor[$p] = [];
                }
                $cursor = &$cursor[$p];
            }
            $cursor[$parts[0]] = $value;
            return $this->sync();
        }

        public function removeSubNode(string $mainNode, string $name): bool
        {
            if (!isset($this->data[$mainNode]) || !is_array($this->data[$mainNode])) {
                return true;
            }
            $parts = explode('.', $name);
            $cursor = &$this->data[$mainNode];
            while (count($parts) > 1) {
                $p = array_shift($parts);
                if (!isset($cursor[$p]) || !is_array($cursor[$p])) {
                    return true;
                }
                $cursor = &$cursor[$p];
            }
            unset($cursor[$parts[0]]);
            return $this->sync();
        }

        public function addConfigSetting(string $name, $value): bool
        {
            return $this->addSubNode('config', $name, $value);
        }

        public function removeConfigSetting(string $name): bool
        {
            return $this->removeSubNode('config', $name);
        }

        public function addProperty(string $name, $value): bool
        {
            return $this->addMainKey($name, $value);
        }

        public function removeProperty(string $name): bool
        {
            return $this->removeMainKey($name);
        }

        public function addRepository(string $name, $config, bool $append = true): bool
        {
            return $this->addSubNode('repositories', $name, $config, $append);
        }

        public function removeRepository(string $name): bool
        {
            return $this->removeSubNode('repositories', $name);
        }

        public function addListItem(string $mainNode, $value, bool $append = true): bool
        {
            if (!isset($this->data[$mainNode]) || !is_array($this->data[$mainNode])) {
                $this->data[$mainNode] = [];
            }
            if ($append) {
                $this->data[$mainNode][] = $value;
            } else {
                array_unshift($this->data[$mainNode], $value);
            }
            return $this->sync();
        }

        public function removeListItem(string $mainNode, int $nodeIndex): bool
        {
            if (isset($this->data[$mainNode]) && is_array($this->data[$mainNode])) {
                array_splice($this->data[$mainNode], $nodeIndex, 1);
                return $this->sync();
            }
            return true;
        }

        public function format($data, int $depth = 0, bool $wasObject = false): string
        {
            return JsonFile::encode($data);
        }
    }
}
PHP);
        }

        private static function loadConsoleExtra(): void
        {
            eval(<<<'PHP'
namespace Symfony\Component\Console\Exception {
    interface ExceptionInterface extends \Throwable {}
    class RuntimeException extends \RuntimeException implements ExceptionInterface {}
    class LogicException extends \LogicException implements ExceptionInterface {}
    class InvalidArgumentException extends \InvalidArgumentException implements ExceptionInterface {}
    class CommandNotFoundException extends InvalidArgumentException {}
}
namespace Symfony\Component\Console\Output {
    class StreamOutput extends Output
    {
        private $stream;
        public function __construct($stream, int $verbosity = self::VERBOSITY_NORMAL, ?bool $decorated = null)
        {
            parent::__construct($verbosity, (bool) $decorated);
            $this->stream = $stream;
        }
        public function getStream() { return $this->stream; }
        protected function doWrite(string $message, bool $newline): void
        {
            if (is_resource($this->stream)) {
                fwrite($this->stream, $message . ($newline ? PHP_EOL : ''));
            }
        }
    }
}
PHP);
        }

        private static function loadComposerExtra(): void
        {
            eval(<<<'PHP'
namespace Composer {
    use Composer\IO\IOInterface;
    use Composer\Util\Filesystem;

    class Cache
    {
        private bool $enabled = true;
        private string $root;

        public function __construct(
            private IOInterface $io,
            string $cacheDir,
            private string $allowlist = 'a-z0-9._',
            private ?Filesystem $filesystem = null,
            private bool $readOnly = false,
        ) {
            $this->filesystem ??= new Filesystem();
            $this->root = rtrim($cacheDir, '/\\') . '/';
            if (!self::isUsable($cacheDir)) {
                $this->enabled = false;
            }
        }

        public function setReadOnly(bool $readOnly): void { $this->readOnly = $readOnly; }
        public function isReadOnly(): bool { return $this->readOnly; }
        public function isEnabled(): bool { return $this->enabled; }
        public function getRoot(): string { return $this->root; }

        public static function isUsable(string $path): bool
        {
            return !preg_match('{(^|[\\\\/])(\$null|nul|NUL|/dev/null)([\\\\/]|$)}', $path);
        }

        private function path(string $file): string
        {
            $safe = preg_replace('{[^' . $this->allowlist . ']}i', '-', $file);
            return $this->root . $safe;
        }

        public function read(string $file)
        {
            if (!$this->enabled) {
                return false;
            }
            $p = $this->path($file);
            return is_file($p) ? file_get_contents($p) : false;
        }

        public function write(string $file, string $contents): bool
        {
            if (!$this->enabled || $this->readOnly) {
                return false;
            }
            $p = $this->path($file);
            $this->filesystem->ensureDirectoryExists(dirname($p));
            return file_put_contents($p, $contents) !== false;
        }

        public function copyFrom(string $file, string $source): bool
        {
            if (!$this->enabled || $this->readOnly || !is_file($source)) {
                return false;
            }
            $p = $this->path($file);
            $this->filesystem->ensureDirectoryExists(dirname($p));
            return @copy($source, $p);
        }

        public function copyTo(string $file, string $target): bool
        {
            if (!$this->enabled) {
                return false;
            }
            $p = $this->path($file);
            if (!is_file($p)) {
                return false;
            }
            $this->filesystem->ensureDirectoryExists(dirname($target));
            return @copy($p, $target);
        }

        public function remove(string $file): bool
        {
            $p = $this->path($file);
            return is_file($p) ? @unlink($p) : false;
        }

        public function clear(): bool
        {
            if (!$this->enabled || $this->readOnly || !is_dir($this->root)) {
                return false;
            }
            $this->filesystem->emptyDirectory($this->root);
            return true;
        }

        public function getAge(string $file)
        {
            $p = $this->path($file);
            return is_file($p) ? time() - filemtime($p) : false;
        }

        public function sha1(string $file)
        {
            $p = $this->path($file);
            return is_file($p) ? sha1_file($p) : false;
        }

        public function sha256(string $file)
        {
            $p = $this->path($file);
            return is_file($p) ? hash_file('sha256', $p) : false;
        }

        public function gcIsNecessary(): bool { return false; }
        public function gc(int $ttl, int $maxSize): bool { return true; }
        public function gcVcsCache(int $ttl): bool { return true; }
    }

    class Installer
    {
        protected $platformRequirementFilter = null;

        public function __construct(...$args) {}

        public function invoke(callable $fn)
        {
            return $fn();
        }

        public function setSuggestedPackagesReporter($reporter): static { return $this; }
        public function setPlatformRequirementFilter($filter): static
        {
            $this->platformRequirementFilter = $filter;
            return $this;
        }

        public function run(): int
        {
            $php = escapeshellarg(\PHP_BINARY);
            $cmd = $php . ' composer update --no-interaction';
            $descriptors = [0 => STDIN, 1 => STDOUT, 2 => STDERR];
            $proc = proc_open($cmd, $descriptors, $pipes, getcwd() ?: null);
            if (!is_resource($proc)) {
                return 1;
            }
            return proc_close($proc);
        }
    }
}

namespace Composer\Autoload {
    class AutoloadGenerator
    {
        public function __construct($eventDispatcher = null, $io = null) {}
        public function setDevMode(bool $devMode = true): void {}
        public function setClassMapAuthoritative(bool $classMapAuthoritative): void {}
        public function setApcu(bool $apcu, ?string $apcuPrefix = null): void {}
        public function setRunScripts(bool $runScripts = true): void {}
    }
}

namespace Composer\Installer {
    use Composer\IO\IOInterface;
    use Composer\Package\PackageInterface;

    class SuggestedPackagesReporter
    {
        private array $suggestions = [];
        public function __construct(private IOInterface $io) {}
        public function getPackages(): array { return $this->suggestions; }
        public function addPackage(string $source, string $target, string $reason): static
        {
            $this->suggestions[] = ['source' => $source, 'target' => $target, 'reason' => $reason];
            return $this;
        }
        public function addSuggestionsFromPackage(PackageInterface $package): static { return $this; }
        public function output($mode, $installedRepo = null, array $onlyDependentsOf = []): void {}
    }
}

namespace Composer\Command {
    abstract class BaseConfigCommand extends BaseCommand {}
    class GlobalCommand extends BaseCommand {}
}

namespace Composer\EventDispatcher {
    class ScriptExecutionException extends \RuntimeException {}
}

namespace Composer\Util {
    class RemoteFilesystem
    {
        public function __construct(private $io, private $config = null, private array $options = []) {}
        public function getContents(string $originUrl, string $fileUrl, bool $progress = true, array $options = [])
        {
            return \PhpRs\Composer\ScriptCallbacks::composer()->getLoop()->getHttpDownloader()->get($fileUrl, $options)->getBody();
        }
        public function copy(string $originUrl, string $fileUrl, string $fileName, bool $progress = true, array $options = []): bool
        {
            \PhpRs\Composer\ScriptCallbacks::composer()->getLoop()->getHttpDownloader()->copy($fileUrl, $fileName, $options);
            return true;
        }
    }
}

namespace Composer\Repository {
    use Composer\Package\PackageInterface;

    class CompositeRepository implements RepositoryInterface
    {
        protected array $repositories = [];

        public function __construct(array $repositories = [])
        {
            foreach ($repositories as $repo) {
                $this->addRepository($repo);
            }
        }

        public function addRepository(RepositoryInterface $repository): void
        {
            if ($repository instanceof self) {
                foreach ($repository->getRepositories() as $r) {
                    $this->addRepository($r);
                }
            } else {
                $this->repositories[] = $repository;
            }
        }

        public function getRepositories(): array { return $this->repositories; }
        public function hasPackage(PackageInterface $package): bool
        {
            foreach ($this->repositories as $r) {
                if ($r->hasPackage($package)) return true;
            }
            return false;
        }
        public function findPackage(string $name, $constraint): ?PackageInterface
        {
            foreach ($this->repositories as $r) {
                if ($p = $r->findPackage($name, $constraint)) return $p;
            }
            return null;
        }
        public function findPackages(string $name, $constraint = null): array
        {
            $out = [];
            foreach ($this->repositories as $r) {
                $out = array_merge($out, $r->findPackages($name, $constraint));
            }
            return $out;
        }
        public function getPackages(): array
        {
            $out = [];
            foreach ($this->repositories as $r) {
                $out = array_merge($out, $r->getPackages());
            }
            return $out;
        }
        public function count(): int { return count($this->getPackages()); }
    }

    class InstalledRepository extends CompositeRepository
    {
        public function findPackagesWithReplacersAndProviders(string $name, $constraint = null): array
        {
            $name = strtolower($name);
            if ($constraint !== null && !($constraint instanceof \Composer\Semver\Constraint\ConstraintInterface)) {
                $constraint = (new \Composer\Semver\VersionParser())->parseConstraints((string) $constraint);
            }
            $matches = [];
            foreach ($this->getPackages() as $package) {
                $matched = false;
                if ($package->getName() === $name) {
                    if ($constraint === null || $constraint->matches(new \Composer\Semver\Constraint\Constraint('==', $package->getVersion()))) {
                        $matched = true;
                    }
                }
                if (!$matched) {
                    foreach (array_merge($package->getProvides(), $package->getReplaces()) as $link) {
                        if ($link->getTarget() === $name) {
                            if ($constraint === null || $constraint->matches($link->getConstraint())) {
                                $matched = true;
                                break;
                            }
                        }
                    }
                }
                if ($matched) {
                    $matches[$package->getUniqueName()] = $package;
                }
            }
            return array_values($matches);
        }
    }

    class RepositoryFactory
    {
        public static function manager(\Composer\IO\IOInterface $io, \Composer\Config $config, ...$rest): RepositoryManager
        {
            return \PhpRs\Composer\ScriptCallbacks::composer()->getRepositoryManager();
        }

        public static function defaultRepos(?\Composer\IO\IOInterface $io = null, ?\Composer\Config $config = null, ?RepositoryManager $rm = null): array
        {
            return $rm ? $rm->getRepositories() : [];
        }

        public static function defaultReposWithDefaultManager(?\Composer\IO\IOInterface $io = null, ?\Composer\Config $config = null): array
        {
            return self::defaultRepos($io, $config);
        }
    }

    class PlatformRepository extends ArrayRepository
    {
        public function __construct(array $platformOverrides = [], array $overrides = [])
        {
            parent::__construct([]);
        }
    }

    class RepositorySet
    {
        public const STABILITY_STABLE = 0;
        public const STABILITY_RC = 5;
        public const STABILITY_BETA = 10;
        public const STABILITY_ALPHA = 15;
        public const STABILITY_DEV = 20;

        private array $repositories = [];
        public function __construct(string $minimumStability = 'stable', array $stabilityFlags = [], array $rootAliases = [], array $rootReferences = []) {}
        public function addRepository(RepositoryInterface $repo): void { $this->repositories[] = $repo; }
        public function findPackages(string $name, $constraint = null, int $flags = 0): array
        {
            $out = [];
            foreach ($this->repositories as $r) {
                $out = array_merge($out, $r->findPackages($name, $constraint));
            }
            return $out;
        }
    }
}

namespace Composer\Package\Version {
    class VersionSelector
    {
        public function __construct(private $repositorySet, private $platform = null) {}
        public function findBestCandidate(string $packageName, ?string $targetPackageVersion = null, ?string $preferredStability = null): ?\Composer\Package\PackageInterface
        {
            $pkgs = $this->repositorySet->findPackages($packageName, $targetPackageVersion);
            return $pkgs[0] ?? null;
        }
        public function findRecommendedRequireVersion(\Composer\Package\PackageInterface $package): string
        {
            return '^' . ltrim($package->getPrettyVersion(), 'v');
        }
    }
}
PHP);
        }

        private static function loadSeld(): void
        {
            eval(<<<'PHP'
namespace Seld\JsonLint {
    class ParsingException extends \Exception
    {
        public function __construct(string $message, private array $details = [])
        {
            parent::__construct($message);
        }
        public function getDetails(): array { return $this->details; }
    }
}
PHP);
        }

        private static function loadReact(): void
        {
            eval(<<<'PHP'
namespace React\Promise {
    interface PromiseInterface
    {
        public function then(?callable $onFulfilled = null, ?callable $onRejected = null);
    }
}
PHP);
        }

        private static function loadFactory(): void
        {
            eval(<<<'PHP'
namespace Composer {
    class Factory
    {
        public static function getComposerFile(): string
        {
            $env = getenv('COMPOSER');
            return is_string($env) && trim($env) !== '' ? trim($env) : './composer.json';
        }

        public static function create($io, $localConfig = null, bool $disablePlugins = false, bool $disableScripts = false): Composer
        {
            return \PhpRs\Composer\ScriptCallbacks::composer();
        }

        public static function createConfig(?\Composer\IO\IOInterface $io = null, ?string $cwd = null): Config
        {
            return \PhpRs\Composer\ScriptCallbacks::composer()->getConfig();
        }

        public static function getHomeDir(): string
        {
            return (string) \PhpRs\Composer\ScriptCallbacks::composer()->getConfig()->get('home');
        }

        public static function getCacheDir(string $home): string
        {
            return (string) \PhpRs\Composer\ScriptCallbacks::composer()->getConfig()->get('cache-dir');
        }
    }
}
PHP);
        }

        private static function loadPsrLog(): void
        {
            eval(<<<'PHP'
namespace Psr\Log {
    class LogLevel
    {
        public const EMERGENCY = 'emergency';
        public const ALERT = 'alert';
        public const CRITICAL = 'critical';
        public const ERROR = 'error';
        public const WARNING = 'warning';
        public const NOTICE = 'notice';
        public const INFO = 'info';
        public const DEBUG = 'debug';
    }

    interface LoggerInterface
    {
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

    abstract class AbstractLogger implements LoggerInterface
    {
        public function emergency($message, array $context = []): void { $this->log(LogLevel::EMERGENCY, $message, $context); }
        public function alert($message, array $context = []): void { $this->log(LogLevel::ALERT, $message, $context); }
        public function critical($message, array $context = []): void { $this->log(LogLevel::CRITICAL, $message, $context); }
        public function error($message, array $context = []): void { $this->log(LogLevel::ERROR, $message, $context); }
        public function warning($message, array $context = []): void { $this->log(LogLevel::WARNING, $message, $context); }
        public function notice($message, array $context = []): void { $this->log(LogLevel::NOTICE, $message, $context); }
        public function info($message, array $context = []): void { $this->log(LogLevel::INFO, $message, $context); }
        public function debug($message, array $context = []): void { $this->log(LogLevel::DEBUG, $message, $context); }
    }

    class NullLogger extends AbstractLogger
    {
        public function log($level, $message, array $context = []): void {}
    }

    interface LoggerAwareInterface
    {
        public function setLogger(LoggerInterface $logger): void;
    }

    trait LoggerAwareTrait
    {
        protected ?LoggerInterface $logger = null;
        public function setLogger(LoggerInterface $logger): void { $this->logger = $logger; }
    }
}
PHP);
        }
    }

    VendorBundleAutoloader::register();
}
