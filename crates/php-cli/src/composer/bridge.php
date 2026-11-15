<?php
declare(strict_types=1);

// Load the same bootstrap as the official CLI, then attach the download
// extension after Composer has validated the lock and chosen its operations.
$phar = getenv('PHP_RS_COMPOSER_PHAR');
Phar::loadPhar($phar, 'composer.phar');
require 'phar://composer.phar/src/bootstrap.php';

use Composer\Console\Application;
use Composer\Command\ClearCacheCommand;
use Composer\Command\CreateProjectCommand;
use Composer\IO\IOInterface;
use Composer\Factory;
use Composer\Util\ProcessExecutor;
use Symfony\Component\Console\Command\Command;
use Composer\DependencyResolver\Operation\InstallOperation;
use Composer\DependencyResolver\Operation\UpdateOperation;
use Composer\Downloader\ZipDownloader;
use Composer\Installer\InstallerEvent;
use Composer\Installer\InstallerEvents;
use Composer\Script\Event as ScriptEvent;
use Composer\Script\ScriptEvents;
use Composer\Util\ErrorHandler;
use Composer\Util\Filesystem;
use Composer\Util\Platform;
use Composer\Util\Silencer;
use Composer\XdebugHandler\XdebugHandler;
use React\Promise\PromiseInterface;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Output\OutputInterface;

final class ZipExtractionFilesystem extends Filesystem
{
    private $systemExtractions = [];

    public function startSystemExtraction(string $directory): void
    {
        $this->systemExtractions[$directory] = true;
    }

    public function finishSystemExtraction(string $directory): bool
    {
        $succeeded = $this->systemExtractions[$directory] ?? false;
        unset($this->systemExtractions[$directory]);
        return $succeeded;
    }

    public function removeDirectory(string $directory)
    {
        // The pinned ZipDownloader removes the extraction directory before
        // using ZipArchive. Preserve its fallback diagnostics on later runs.
        unset($this->systemExtractions[$directory]);
        return parent::removeDirectory($directory);
    }

    public function isDirEmpty(string $dir)
    {
        // Composer passes local package directories here. Finder counts every
        // entry; an emptiness check only needs the first non-dot entry.
        if (str_starts_with($dir, '/') && function_exists('opendir')
            && function_exists('readdir') && function_exists('closedir')) {
            $handle = Silencer::call('opendir', $dir);
            if (is_resource($handle)) {
                try {
                    while (($name = readdir($handle)) !== false) {
                        if ($name !== '.' && $name !== '..') {
                            return false;
                        }
                    }
                    return true;
                } finally {
                    closedir($handle);
                }
            }
        }
        return parent::isDirEmpty($dir);
    }

    public function removeDirectoryAsync(string $directory)
    {
        // ArchiveDownloader generates these paths under vendor/composer.
        // rmdir succeeds only after the archive's last entry has moved out.
        if (preg_match('~/composer/[a-f0-9]{8}\z~', $directory) === 1
            && function_exists('rmdir') && Silencer::call('rmdir', $directory)) {
            return \React\Promise\resolve(true);
        }
        return parent::removeDirectoryAsync($directory);
    }

    public function removeDirectoryPhp(string $directory)
    {
        // ArchiveDownloader removes an empty destination before renaming the
        // extracted package into place. Avoid traversing it a second time.
        if (str_starts_with($directory, '/') && !str_ends_with($directory, '/')
            && function_exists('rmdir')
            && Silencer::call('rmdir', $directory)) {
            return true;
        }
        return parent::removeDirectoryPhp($directory);
    }
}

final class CachedZipDownloader extends ZipDownloader
{
    private $worker = null;
    private $pipes = [];
    private $extractorFingerprint = null;
    private $pruned = false;
    private $initiallyMissingCacheRoot = null;
    private $digestJob = 0;

    public function __construct(ZipDownloader $downloader)
    {
        $filesystem = $downloader->filesystem;
        if (get_class($filesystem) === Filesystem::class && !$downloader->io->isDebug()) {
            $filesystem = new ZipExtractionFilesystem($downloader->process);
        }
        parent::__construct(
            $downloader->io, $downloader->config, $downloader->httpDownloader,
            $downloader->eventDispatcher, $downloader->cache, $filesystem,
            $downloader->process
        );
    }

    public function __destruct()
    {
        $this->closeWorker();
    }

    private function closeWorker(): void
    {
        foreach ($this->pipes as $pipe) {
            fclose($pipe);
        }
        $this->pipes = [];
        if (is_resource($this->worker)) {
            proc_close($this->worker);
        }
        $this->worker = false;
    }

    private function cacheOperation(string $mode, string $path, string $cacheDir, string $key)
    {
        // An installation hook may tighten open_basedir while an async
        // extraction is pending. The worker does not inherit PHP's check.
        if (!LockedInstallApplication::nativeZipCacheAllowed()) {
            return false;
        }
        if ($this->worker === null && function_exists('proc_open')) {
            $this->worker = @proc_open(
                [getenv('PHP_RS_COMPOSER_BINARY'), '--composer-extract-zip'],
                [['pipe', 'r'], ['pipe', 'w'], STDERR], $this->pipes);
            if (!isset($this->pipes[0], $this->pipes[1])) {
                $this->closeWorker();
            }
        }
        if (!is_resource($this->worker)) {
            return false;
        }

        $request = implode("\0", [$mode, $path, $cacheDir, $key]) . "\0";
        while ($request !== '') {
            $written = Silencer::call('fwrite', $this->pipes[0], $request);
            if (!$written) {
                $this->closeWorker();
                return false;
            }
            $request = substr($request, $written);
        }
        // The worker processes requests in order. Hashing and extraction
        // on a miss can proceed while it scans the cache.
        if ($mode === 'prune-async' || $mode === 'hash-discard') {
            return true;
        }
        $result = Silencer::call('fread', $this->pipes[1], 1);
        if ($mode === 'hash' && $result === '1') {
            $digest = Silencer::call('fread', $this->pipes[1], 64);
            if (is_string($digest) && strlen($digest) === 64) {
                return $digest;
            }
            $this->closeWorker();
            return false;
        }
        if ($result !== '0' && $result !== '1') {
            $this->closeWorker();
        }
        return $result === '1';
    }

    private function extractorFingerprint(): ?string
    {
        if ($this->extractorFingerprint === null) {
            // Composer resolves extractor commands during download. Use that
            // selection even if a plugin or script later modifies PATH.
            $commands = (LockedInstallApplication::property(ZipDownloader::class, 'unzipCommands'))->getValue() ?? [];
            if (($commands[0][0] ?? null) !== 'unzip') {
                $this->extractorFingerprint = false;
                return null;
            }
            // Entries written before fallback tracking can contain trees
            // produced by ZipArchive after a failed external extraction.
            $identity = ['system-unzip', PHP_VERSION, phpversion('zip'), defined('ZipArchive::LIBZIP_VERSION') ? \ZipArchive::LIBZIP_VERSION : null];
            foreach ($commands as $command) {
                $digest = Silencer::call('hash_file', 'sha256', $command[1]);
                if ($digest === false) {
                    $this->extractorFingerprint = false;
                    return null;
                }
                $identity[] = [$command, $digest];
            }
            $this->extractorFingerprint = hash('sha256', serialize($identity));
        }
        if ($this->extractorFingerprint === false) {
            return null;
        }

        // Installation hooks can change these between package operations.
        $environment = [setlocale(LC_CTYPE, '0')];
        foreach (['LANG', 'LC_ALL', 'LC_CTYPE', 'TZ'] as $name) {
            $environment[] = getenv($name);
        }
        return $this->extractorFingerprint . serialize($environment);
    }

    protected function extract(\Composer\Package\PackageInterface $package, string $file, string $path): PromiseInterface
    {
        if (PHP_OS_FAMILY !== 'Darwin') {
            return parent::extract($package, $file, $path);
        }

        // Injected unzip options can request diagnostics, testing, or other
        // operations whose effects cannot be reproduced by cloning a tree.
        foreach (['UNZIP', 'UNZIPOPT'] as $name) {
            $options = getenv($name);
            if ($options !== false && $options !== '') {
                return parent::extract($package, $file, $path);
            }
        }

        $cacheDir = $this->config->get('cache-files-dir');
        $cacheRoot = $cacheDir . '.php-rs-extracted-v2';
        if (!$this->filesystem instanceof ZipExtractionFilesystem
            || $this->worker === false || !function_exists('proc_open')
            || !function_exists('hash_file') || !function_exists('hash')
            || !LockedInstallApplication::nativeZipCacheAllowed() || ($this->cache === null || !$this->cache->isEnabled())) {
            return parent::extract($package, $file, $path);
        }
        $readOnly = $this->cache->isReadOnly();
        // The same stat gives us the directory type and the device needed
        // to check whether clonefile can use it.
        $cacheStat = Silencer::call('lstat', $cacheRoot);
        if (!$this->pruned && !$readOnly && $cacheStat === false) {
            $legacy = $cacheDir . '/.php-rs-extracted-v2';
            if (!is_link($legacy) && is_dir($legacy)) {
                // Reuse the existing trees without copying or re-extracting.
                Silencer::call('rename', $legacy, $cacheRoot);
                $cacheStat = Silencer::call('lstat', $cacheRoot);
            }
        }
        $cacheRootExists = $cacheStat !== false && ($cacheStat['mode'] & 0170000) === 0040000;
        if (!$cacheRootExists) {
            if ($readOnly || $cacheStat !== false) {
                return parent::extract($package, $file, $path);
            }
            // The archive directory can itself be a mount point.
            $cacheStat = Silencer::call('stat', dirname($cacheRoot));
        }

        // clonefile requires both trees to be on the same filesystem.
        $destinationStat = Silencer::call('stat', $path);
        if ($cacheStat !== false && $destinationStat !== false
            && $cacheStat['dev'] !== $destinationStat['dev']) {
            return parent::extract($package, $file, $path);
        }

        $fingerprint = $this->extractorFingerprint();
        if ($fingerprint === null) {
            return parent::extract($package, $file, $path);
        }
        if (!$this->pruned) {
            $this->pruned = true;
            if (!$cacheRootExists) {
                $this->initiallyMissingCacheRoot = $cacheRoot;
            } elseif (!$readOnly) {
                $this->cacheOperation('prune-async', '', $cacheDir, (string) $this->config->get('cache-files-ttl'));
            }
        }
        // An initially absent cache has no preexisting trees to reuse.
        // Avoid a worker round trip for each package as this run fills it.
        // Read-only runs can still pick up entries published by another process.
        $tryRestore = $cacheRootExists && ($readOnly || $cacheRoot !== $this->initiallyMissingCacheRoot);
        // Large archives benefit from the worker's hardware-accelerated digest.
        $nativeHash = function_exists('filesize')
            && Silencer::call('filesize', $file) >= 4 * 1024 * 1024;
        if ($nativeHash && !$tryRestore) {
            $mask = umask();
            $job = (string) ++$this->digestJob;
            if ($this->cacheOperation('hash-start', $file, '', $job) === true) {
                try {
                    $extraction = $this->extractForCache($package, $file, $path);
                } catch (\Throwable $error) {
                    $this->cacheOperation('hash-discard', '', '', $job);
                    throw $error;
                }
                return $extraction->then(function (bool $cacheable) use ($file, $path, $cacheDir, $job, $fingerprint, $mask) {
                    if (!$cacheable) {
                        $this->cacheOperation('hash-discard', '', '', $job);
                        return;
                    }
                    $digest = $this->archiveDigest($file, true, $job);
                    if ($digest !== false) {
                        $key = sprintf('%03o-%s', $mask, hash('sha256', $fingerprint . $digest));
                        $this->cacheOperation('store', $path, $cacheDir, $key);
                    }
                }, function (\Throwable $error) use ($job) {
                    $this->cacheOperation('hash-discard', '', '', $job);
                    throw $error;
                });
            }
        }
        $digest = $this->archiveDigest($file, $nativeHash);
        if ($digest === false) {
            return parent::extract($package, $file, $path);
        }
        $key = sprintf('%03o-%s', umask(), hash('sha256', $fingerprint . $digest));
        if ($tryRestore) {
            $restoreKey = $readOnly ? $key : $key . ':' . $this->config->get('cache-files-ttl');
            if ($this->cacheOperation('restore', $path, $cacheDir, $restoreKey)) {
                return \React\Promise\resolve(null);
            }
        }

        if ($readOnly) {
            return parent::extract($package, $file, $path);
        }
        return $this->extractForCache($package, $file, $path)->then(function (bool $cacheable) use ($path, $cacheDir, $key) {
            if ($cacheable) {
                $this->cacheOperation('store', $path, $cacheDir, $key);
            }
        });
    }

    private function extractForCache(\Composer\Package\PackageInterface $package, string $file, string $path): PromiseInterface
    {
        $filesystem = $this->filesystem;
        $filesystem->startSystemExtraction($path);
        try {
            return parent::extract($package, $file, $path)->then(
                static function () use ($filesystem, $path): bool {
                    return $filesystem->finishSystemExtraction($path);
                },
                static function (\Throwable $error) use ($filesystem, $path) {
                    $filesystem->finishSystemExtraction($path);
                    throw $error;
                }
            );
        } catch (\Throwable $error) {
            $filesystem->finishSystemExtraction($path);
            throw $error;
        }
    }

    private function archiveDigest(string $file, bool $nativeHash, string $job = '')
    {
        $digest = $nativeHash ? $this->cacheOperation('hash', $file, '', $job) : false;
        return is_string($digest) ? $digest : Silencer::call('hash_file', 'sha256', $file);
    }
}

final class ParallelCreateProjectCommand extends CreateProjectCommand
{
    protected function createComposerInstance(
        InputInterface $input,
        IOInterface $io,
        $config = null,
        ?bool $disablePlugins = null,
        ?bool $disableScripts = null
    ): \Composer\Composer {
        $composer = parent::createComposerInstance($input, $io, $config, $disablePlugins, $disableScripts);
        LockedInstallApplication::configureDownloadConcurrency($composer);
        if ($config === null && !$input->getOption('no-install')) {
            $application = $this->getApplication();
            // Match BaseCommand::createComposerInstance's effective hook flags.
            $withoutPlugins = $disablePlugins || $input->hasParameterOption('--no-plugins')
                || $application->getDisablePluginsByDefault();
            $withoutScripts = $disableScripts || $input->hasParameterOption('--no-scripts')
                || $application->getDisableScriptsByDefault();
            LockedInstallApplication::enableArchiveCache($composer, $withoutPlugins && $withoutScripts);
        }
        return $composer;
    }
}

final class LockedInstallApplication extends Application
{
    private $configured = null;
    private $configuredForReinstall = false;
    private $reinstall = false;
    private $tuneDownloadConcurrency = false;
    private $tunedComposer = null;
    private $skipZipCache = false;

    protected function getDefaultCommands(): array
    {
        $commands = parent::getDefaultCommands();
        foreach ($commands as $index => $command) {
            if (get_class($command) === CreateProjectCommand::class) {
                $commands[$index] = new ParallelCreateProjectCommand();
                break;
            }
        }
        return $commands;
    }

    protected function doRunCommand(Command $command, InputInterface $input, OutputInterface $output)
    {
        // Resolved command classes account for aliases and abbreviations.
        $kind = get_class($command);
        $this->reinstall = $kind === \Composer\Command\ReinstallCommand::class;
        $this->tuneDownloadConcurrency = $this->reinstall;
        $this->skipZipCache = false;
        // Resolution can fetch metadata even when no packages are installed.
        switch ($kind) {
            case \Composer\Command\InstallCommand::class:
            case \Composer\Command\UpdateCommand::class:
                $this->tuneDownloadConcurrency = $kind === \Composer\Command\UpdateCommand::class
                    || !$input->hasParameterOption('--no-install', true);
                $this->skipZipCache = $input->hasParameterOption(
                    ['--dry-run', '--no-install', '--no-update', '--download-only'],
                    true
                );
                break;
            case \Composer\Command\RequireCommand::class:
            case \Composer\Command\RemoveCommand::class:
                $this->tuneDownloadConcurrency = !$input->hasParameterOption('--no-update', true);
                break;
            case \Composer\Command\AuditCommand::class:
            case \Composer\Command\CheckPlatformReqsCommand::class:
            case \Composer\Command\ShowCommand::class:
            case \Composer\Command\ValidateCommand::class:
                $this->skipZipCache = true;
                break;
        }
        try {
            $status = parent::doRunCommand($command, $input, $output);
        } finally {
            $this->tuneDownloadConcurrency = false;
            $this->tunedComposer = null;
            $this->skipZipCache = false;
            $this->reinstall = false;
        }
        if ($status === 0 && $command instanceof ClearCacheCommand
            && PHP_OS_FAMILY === 'Darwin' && function_exists('proc_open') && self::nativeZipCacheAllowed()) {
            $composer = $this->getComposer(false);
            $config = $composer !== null ? $composer->getConfig() : Factory::createConfig();
            $cacheDir = $config->get('cache-files-dir');
            if (!$config->get('cache-read-only') && \Composer\Cache::isUsable($cacheDir)
                && is_dir($cacheDir . '.php-rs-extracted-v2')) {
                (new ProcessExecutor())->execute([
                    getenv('PHP_RS_COMPOSER_BINARY'), '--composer-prune-zip',
                    $cacheDir, $input->getOption('gc') ? (string) $config->get('cache-files-ttl') : '0',
                ], $ignored);
            }
        }
        return $status;
    }

    public static function nativeZipCacheAllowed(): bool
    {
        return PHP_VERSION_ID >= 70400 && function_exists('ini_get') && ini_get('open_basedir') === '';
    }

    /** @param object|string $class */
    public static function property($class, string $name): \ReflectionProperty
    {
        $property = new \ReflectionProperty($class, $name);
        if (PHP_VERSION_ID < 80100) {
            $property->setAccessible(true);
        }
        return $property;
    }

    public static function configureDownloadConcurrency(\Composer\Composer $composer): void
    {
        if (Platform::getEnv('COMPOSER_MAX_PARALLEL_HTTP') !== false) {
            return;
        }
        $http = $composer->getLoop()->getHttpDownloader();
        if (get_class($http) !== \Composer\Util\HttpDownloader::class) {
            return;
        }

        // Keep the default local to the downloader so scripts, plugins and
        // nested Composer commands inherit the caller's environment.
        $maxJobs = self::property($http, 'maxJobs');
        $maxJobs->setValue($http, 20);
        if (!defined('CURLMOPT_MAX_HOST_CONNECTIONS') || !function_exists('curl_multi_setopt')
            || \Composer\Util\Http\ProxyManager::getInstance()->hasProxy()) {
            return;
        }

        // Composer 2.11.2 exposes no setter for the multi handle. Tune the
        // pinned implementation while retaining its HTTP and retry logic.
        $curl = (self::property($http, 'curl'))->getValue($http);
        if ($curl !== null && get_class($curl) === \Composer\Util\Http\CurlDownloader::class) {
            $multi = (self::property($curl, 'multiHandle'))->getValue($curl);
            if (curl_multi_setopt($multi, CURLMOPT_MAX_HOST_CONNECTIONS, 24)) {
                $maxJobs->setValue($http, 32);
            }
        }
    }

    public function getComposer(bool $required = true, ?bool $disablePlugins = null, ?bool $disableScripts = null): ?\Composer\Composer
    {
        $composer = parent::getComposer($required, $disablePlugins, $disableScripts);
        if ($composer === null) {
            return null;
        }
        if ($this->tuneDownloadConcurrency && $composer !== $this->tunedComposer) {
            // require/remove can reset the Composer instance before resolving.
            $this->tunedComposer = $composer;
            self::configureDownloadConcurrency($composer);
        }
        if ($composer === $this->configured && $this->configuredForReinstall === $this->reinstall) {
            return $composer;
        }
        $this->configured = $composer;
        $this->configuredForReinstall = $this->reinstall;

        if (!$this->skipZipCache) {
            self::enableArchiveCache(
                $composer,
                ($disablePlugins ?? $this->getDisablePluginsByDefault())
                    && ($disableScripts ?? $this->getDisableScriptsByDefault()),
                $this->reinstall
            );
        }
        return $composer;
    }

    public static function enableArchiveCache(
        \Composer\Composer $composer,
        bool $withoutHooks,
        bool $reinstall = false
    ): void {
        if (!in_array(PHP_OS_FAMILY, ['Darwin', 'Linux'], true) || PHP_VERSION_ID < 70400
            || !\Composer\Cache::isUsable($composer->getConfig()->get('cache-files-dir'))) {
            return;
        }
        if ($withoutHooks) {
            // With no extension hooks, configuring the downloader directly
            // avoids the project autoloader setup triggered by a listener.
            self::configureZipCache($composer);
            return;
        }

        if ($reinstall) {
            // Reinstall executes the transaction directly after pre-install-cmd.
            // Wait for plugins and root scripts before wrapping the downloader.
            $composer->getEventDispatcher()->addListener(ScriptEvents::PRE_INSTALL_CMD, static function (ScriptEvent $event): void {
                self::configureZipCache($event->getComposer());
            }, PHP_INT_MIN);
            return;
        }

        $composer->getEventDispatcher()->addListener(InstallerEvents::PRE_OPERATIONS_EXEC, static function (InstallerEvent $event): void {
            if (!$event->isExecutingOperations()) {
                return;
            }

            $operations = $event->getTransaction()->getOperations();
            $installsZip = false;
            foreach ($operations as $operation) {
                $package = $operation instanceof UpdateOperation ? $operation->getTargetPackage()
                    : ($operation instanceof InstallOperation ? $operation->getPackage() : null);
                if ($package !== null && $package->getDistType() === 'zip') {
                    $installsZip = true;
                    break;
                }
            }
            if (!$installsZip) {
                return;
            }

            self::configureZipCache($event->getComposer());
        }, PHP_INT_MIN);
    }

    private static function configureZipCache(\Composer\Composer $composer): void
    {
        $config = $composer->getConfig();
        $cacheDir = $config->get('cache-files-dir');
        if (!$composer->getLocker()->isLocked() || $config->get('cache-files-ttl') <= 0
            || !\Composer\Cache::isUsable($cacheDir)) {
            return;
        }

        $manager = $composer->getDownloadManager();

        // Keep custom downloaders. The ZIP subclass inherits download()
        // unchanged, including Composer's plugin download events.
        $downloader = $manager->getDownloader('zip');
        if (get_class($downloader) !== ZipDownloader::class) {
            return;
        }

        $manager->setDownloader('zip', new CachedZipDownloader($downloader));
    }
}

setlocale(LC_ALL, 'C');
error_reporting(-1);
(new XdebugHandler('Composer'))->check();
if (!extension_loaded('iconv') && !extension_loaded('mbstring')) {
    echo 'The iconv OR mbstring extension is required and both are missing.' . PHP_EOL
        . 'Install either of them or recompile php without --disable-iconv.' . PHP_EOL . 'Aborting.' . PHP_EOL;
    exit(1);
}

if (function_exists('ini_set')) {
    $logsToSapiDefault = ini_get('error_log') === '' && (bool) ini_get('log_errors');
    @ini_set('display_errors', $logsToSapiDefault ? '0' : 'stderr');

    $memoryLimit = getenv('COMPOSER_MEMORY_LIMIT');
    if ($memoryLimit) {
        @ini_set('memory_limit', $memoryLimit);
    } else {
        $memoryLimit = trim(ini_get('memory_limit'));
        $multipliers = ['g' => 1024 ** 3, 'm' => 1024 ** 2, 'k' => 1024];
        $multiplier = $multipliers[strtolower(substr($memoryLimit, -1))] ?? 1;
        if ($memoryLimit != -1 && (int) $memoryLimit * $multiplier < 1536 * 1024 ** 2) {
            @ini_set('memory_limit', '1536M');
        }
    }
}
// Expose the official executable to scripts, including nested @composer calls.
Platform::putEnv('COMPOSER_BINARY', (string) realpath($phar));
ErrorHandler::register();

(new LockedInstallApplication())->run();
