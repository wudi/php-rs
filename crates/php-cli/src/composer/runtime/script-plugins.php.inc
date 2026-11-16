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
    }
}

namespace Composer\Plugin {
    interface PluginInterface
    {
        public const PLUGIN_API_VERSION = '2.11.0';

        public function activate(\Composer\Composer $composer, \Composer\IO\IOInterface $io);
        public function deactivate(\Composer\Composer $composer, \Composer\IO\IOInterface $io);
        public function uninstall(\Composer\Composer $composer, \Composer\IO\IOInterface $io);
    }
}

namespace PhpRs\Composer {
    final class ScriptPlugins
    {
        private static array $active = [];
        private static int $classCounter = 0;

        public static function activate(string $json, bool $quiet): void
        {
            $composer = ScriptCallbacks::composer();
            $io = new ScriptIO($quiet);
            foreach (json_decode($json, true, 512, JSON_THROW_ON_ERROR) as $entry) {
                $name = $entry['name'];
                if (isset(self::$active[$name])) {
                    continue;
                }
                $plugins = [];
                foreach ($entry['classes'] as $class) {
                    $class = self::loadClass($class);
                    if (!class_exists($class)) {
                        throw new \UnexpectedValueException("Plugin $name could not be initialized, class not found: $class");
                    }
                    $plugin = new $class();
                    if (!$plugin instanceof \Composer\Plugin\PluginInterface) {
                        throw new \RuntimeException("Could not activate plugin \"$name\" as \"$class\" does not implement Composer\\Plugin\\PluginInterface");
                    }
                    $plugin->activate($composer, $io);
                    $plugins[] = $plugin;
                }
                self::$active[$name] = $plugins;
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
            $io = new ScriptIO($quiet);
            foreach (self::$active[$name] ?? [] as $plugin) {
                $plugin->deactivate($composer, $io);
                if ($uninstall) {
                    $plugin->uninstall($composer, $io);
                }
            }
            unset(self::$active[$name]);
        }
    }
}
