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
                    if ($plugin instanceof \Composer\EventDispatcher\EventSubscriberInterface) {
                        $composer->getEventDispatcher()->addSubscriber($plugin);
                    }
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
                $composer->getEventDispatcher()->removeListener($plugin);
                if ($uninstall) {
                    $plugin->uninstall($composer, $io);
                }
            }
            unset(self::$active[$name]);
        }
    }
}
