<?php
declare(strict_types=1);

// Load the same bootstrap as the official CLI, then attach the download
// extension after Composer has validated the lock and chosen its operations.
$phar = getenv('PHP_RS_COMPOSER_PHAR');
Phar::loadPhar($phar, 'composer.phar');
require 'phar://composer.phar/src/bootstrap.php';

use Composer\Console\Application;
use Composer\DependencyResolver\Operation\InstallOperation;
use Composer\DependencyResolver\Operation\UpdateOperation;
use Composer\Downloader\ZipDownloader;
use Composer\Installer\InstallerEvent;
use Composer\Installer\InstallerEvents;
use Composer\Util\ErrorHandler;
use Composer\Util\Filesystem;
use Composer\Util\Silencer;
use Composer\Util\Platform;
use Composer\XdebugHandler\XdebugHandler;
use React\Promise\PromiseInterface;

final class ZipFilesystem extends Filesystem
{
    public function removeDirectoryAsync(string $directory)
    {
        // After Composer moves the single archive root into place, its
        // extraction directory is usually empty. Let rmdir check atomically.
        if (Silencer::call('rmdir', $directory)) {
            clearstatcache();
            return \React\Promise\resolve(true);
        }

        return parent::removeDirectoryAsync($directory);
    }
}

final class CachedZipDownloader extends ZipDownloader
{
    protected function extract(\Composer\Package\PackageInterface $package, string $file, string $path): PromiseInterface
    {
        return $this->process->executeAsync([
            getenv('PHP_RS_COMPOSER_BINARY'), '--composer-extract-zip', $file, $path, $this->config->get('cache-files-dir'),
            $this->config->get('cache-read-only') ? 'readonly' : 'write', (string) umask(),
        ])->then(function ($process) use ($package, $file, $path) {
            if ($process->isSuccessful()) {
                return null;
            }

            // Use upstream's normal extraction and error handling if the
            // native helper cannot handle an archive or a filesystem.
            return parent::extract($package, $file, $path);
        });
    }
}

final class LockedInstallApplication extends Application
{
    private ?\Composer\Composer $configured = null;

    public function getComposer(bool $required = true, ?bool $disablePlugins = null, ?bool $disableScripts = null): ?\Composer\Composer
    {
        $composer = parent::getComposer($required, $disablePlugins, $disableScripts);
        if ($composer === null || $composer === $this->configured) {
            return $composer;
        }
        $this->configured = $composer;

        $composer->getEventDispatcher()->addListener(InstallerEvents::PRE_OPERATIONS_EXEC, static function (InstallerEvent $event): void {
            $composer = $event->getComposer();
            $config = $composer->getConfig();
            $loop = $composer->getLoop();
            $manager = $composer->getDownloadManager();
            $cacheDir = $config->get('cache-files-dir');

            if (!$composer->getLocker()->isLocked() || !$event->isExecutingOperations() || $config->get('cache-files-ttl') <= 0
                || !\Composer\Cache::isUsable($cacheDir)) {
                return;
            }

            // Keep the upstream downloader when plugins could replace it or
            // take part in downloads.
            if ($composer->getPluginManager()->getPlugins() !== []
                || get_class($manager->getDownloader('zip')) !== ZipDownloader::class) {
                return;
            }
            $pluginsDisabled = $composer->getPluginManager()->arePluginsDisabled('local');
            foreach ($event->getTransaction()->getOperations() as $operation) {
                $package = $operation instanceof UpdateOperation ? $operation->getTargetPackage()
                    : ($operation instanceof InstallOperation ? $operation->getPackage() : null);
                if (!$pluginsDisabled && $package !== null && in_array($package->getType(), ['composer-plugin', 'composer-installer'], true)) {
                    return;
                }
            }

            $cache = new \Composer\Cache($event->getIO(), $cacheDir, 'a-z0-9_./');
            $cache->setReadOnly($config->get('cache-read-only'));
            $manager->setDownloader('zip', new CachedZipDownloader(
                $event->getIO(), $config, $loop->getHttpDownloader(), $composer->getEventDispatcher(),
                $cache, new ZipFilesystem($loop->getProcessExecutor()), $loop->getProcessExecutor(),
            ));
        });

        return $composer;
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

$logsToSapiDefault = ini_get('error_log') === '' && (bool) ini_get('log_errors');
ini_set('display_errors', $logsToSapiDefault ? '0' : 'stderr');
if (($memoryLimit = getenv('COMPOSER_MEMORY_LIMIT')) !== false && $memoryLimit !== '') {
    ini_set('memory_limit', $memoryLimit);
} else {
    ini_set('memory_limit', '1536M');
}
Platform::putEnv('COMPOSER_BINARY', $phar);
ErrorHandler::register();

(new LockedInstallApplication())->run();
