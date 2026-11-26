namespace Symfony\Component\Console\Input {
    interface InputInterface
    {
        public function getFirstArgument(): ?string;
        public function hasParameterOption($values, bool $onlyParams = false): bool;
        public function getParameterOption($values, $default = false, bool $onlyParams = false);
        public function bind(InputDefinition $definition): void;
        public function validate(): void;
        public function getArguments(): array;
        public function getArgument(string $name);
        public function setArgument(string $name, $value): void;
        public function hasArgument(string $name): bool;
        public function getOptions(): array;
        public function getOption(string $name);
        public function setOption(string $name, $value): void;
        public function hasOption(string $name): bool;
        public function isInteractive(): bool;
        public function setInteractive(bool $interactive): void;
    }

    class InputArgument
    {
        public const REQUIRED = 1;
        public const OPTIONAL = 2;
        public const IS_ARRAY = 4;

        private string $name;
        private int $mode;
        private $default;
        private string $description;

        public function __construct(string $name, ?int $mode = null, string $description = '', $default = null)
        {
            $this->name = $name;
            $this->mode = $mode ?? self::OPTIONAL;
            $this->description = $description;
            $this->default = ($this->mode & self::IS_ARRAY) ? ($default ?? []) : $default;
        }

        public function getName(): string { return $this->name; }
        public function isRequired(): bool { return ($this->mode & self::REQUIRED) === self::REQUIRED; }
        public function isArray(): bool { return ($this->mode & self::IS_ARRAY) === self::IS_ARRAY; }
        public function getDefault() { return $this->default; }
        public function getDescription(): string { return $this->description; }
    }

    class InputOption
    {
        public const VALUE_NONE = 1;
        public const VALUE_REQUIRED = 2;
        public const VALUE_OPTIONAL = 4;
        public const VALUE_IS_ARRAY = 8;
        public const VALUE_NEGATABLE = 16;

        private string $name;
        private ?string $shortcut;
        private int $mode;
        private string $description;
        private $default;

        public function __construct(string $name, $shortcut = null, ?int $mode = null, string $description = '', $default = null)
        {
            $this->name = ltrim($name, '-');
            $this->shortcut = is_array($shortcut) ? implode('|', $shortcut) : ($shortcut !== null ? ltrim((string) $shortcut, '-') : null);
            $this->mode = $mode ?? self::VALUE_NONE;
            $this->description = $description;
            if ($this->mode === self::VALUE_NONE) {
                $this->default = false;
            } elseif (($this->mode & self::VALUE_IS_ARRAY) === self::VALUE_IS_ARRAY) {
                $this->default = $default ?? [];
            } else {
                $this->default = $default;
            }
        }

        public function getName(): string { return $this->name; }
        public function getShortcut(): ?string { return $this->shortcut; }
        public function acceptValue(): bool { return ($this->mode & (self::VALUE_REQUIRED | self::VALUE_OPTIONAL)) !== 0; }
        public function isValueRequired(): bool { return ($this->mode & self::VALUE_REQUIRED) === self::VALUE_REQUIRED; }
        public function isValueOptional(): bool { return ($this->mode & self::VALUE_OPTIONAL) === self::VALUE_OPTIONAL; }
        public function isArray(): bool { return ($this->mode & self::VALUE_IS_ARRAY) === self::VALUE_IS_ARRAY; }
        public function isNegatable(): bool { return ($this->mode & self::VALUE_NEGATABLE) === self::VALUE_NEGATABLE; }
        public function getDefault() { return $this->default; }
        public function getDescription(): string { return $this->description; }
    }

    class InputDefinition
    {
        private array $arguments = [];
        private array $options = [];
        private array $shortcuts = [];

        public function __construct(array $definition = [])
        {
            $this->setDefinition($definition);
        }

        public function setDefinition(array $definition): void
        {
            $this->arguments = [];
            $this->options = [];
            $this->shortcuts = [];
            foreach ($definition as $item) {
                if ($item instanceof InputOption) {
                    $this->addOption($item);
                } elseif ($item instanceof InputArgument) {
                    $this->addArgument($item);
                }
            }
        }

        public function addArgument(InputArgument $argument): void
        {
            $this->arguments[$argument->getName()] = $argument;
        }

        public function addOption(InputOption $option): void
        {
            $this->options[$option->getName()] = $option;
            if ($option->getShortcut()) {
                foreach (explode('|', $option->getShortcut()) as $shortcut) {
                    $this->shortcuts[$shortcut] = $option->getName();
                }
            }
        }

        public function getArguments(): array { return $this->arguments; }
        public function getOptions(): array { return $this->options; }
        public function hasArgument(string $name): bool { return isset($this->arguments[$name]); }
        public function hasOption(string $name): bool { return isset($this->options[$name]); }
        public function getOption(string $name): InputOption { return $this->options[$name]; }
        public function hasShortcut(string $shortcut): bool { return isset($this->shortcuts[$shortcut]); }
        public function getOptionForShortcut(string $shortcut): InputOption { return $this->options[$this->shortcuts[$shortcut]]; }
    }

    abstract class Input implements InputInterface
    {
        protected InputDefinition $definition;
        protected array $options = [];
        protected array $arguments = [];
        protected bool $interactive = false;

        public function __construct(?InputDefinition $definition = null)
        {
            $this->definition = $definition ?? new InputDefinition();
        }

        public function bind(InputDefinition $definition): void
        {
            $this->arguments = [];
            $this->options = [];
            $this->definition = $definition;
            $this->parse();
        }

        abstract protected function parse(): void;

        public function validate(): void
        {
            foreach ($this->definition->getArguments() as $arg) {
                $name = $arg->getName();
                if ($arg->isRequired() && !array_key_exists($name, $this->arguments)) {
                    throw new \RuntimeException(sprintf('Not enough arguments (missing: "%s").', $name));
                }
            }
        }

        public function isInteractive(): bool { return $this->interactive; }
        public function setInteractive(bool $interactive): void { $this->interactive = $interactive; }

        public function getArguments(): array
        {
            $defaults = [];
            foreach ($this->definition->getArguments() as $name => $arg) {
                $defaults[$name] = $arg->getDefault();
            }
            return array_merge($defaults, $this->arguments);
        }

        public function getArgument(string $name)
        {
            if (!$this->definition->hasArgument($name)) {
                throw new \InvalidArgumentException(sprintf('The "%s" argument does not exist.', $name));
            }
            return array_key_exists($name, $this->arguments)
                ? $this->arguments[$name]
                : $this->definition->getArguments()[$name]->getDefault();
        }

        public function setArgument(string $name, $value): void
        {
            if (!$this->definition->hasArgument($name)) {
                throw new \InvalidArgumentException(sprintf('The "%s" argument does not exist.', $name));
            }
            $this->arguments[$name] = $value;
        }

        public function hasArgument(string $name): bool
        {
            return $this->definition->hasArgument($name);
        }

        public function getOptions(): array
        {
            $defaults = [];
            foreach ($this->definition->getOptions() as $name => $opt) {
                $defaults[$name] = $opt->getDefault();
            }
            return array_merge($defaults, $this->options);
        }

        public function getOption(string $name)
        {
            if (!$this->definition->hasOption($name)) {
                throw new \InvalidArgumentException(sprintf('The "%s" option does not exist.', $name));
            }
            return array_key_exists($name, $this->options)
                ? $this->options[$name]
                : $this->definition->getOption($name)->getDefault();
        }

        public function setOption(string $name, $value): void
        {
            if (!$this->definition->hasOption($name)) {
                throw new \InvalidArgumentException(sprintf('The "%s" option does not exist.', $name));
            }
            $this->options[$name] = $value;
        }

        public function hasOption(string $name): bool
        {
            return $this->definition->hasOption($name);
        }
    }

    class ArgvInput extends Input
    {
        protected array $tokens;

        public function __construct(?array $argv = null, ?InputDefinition $definition = null)
        {
            $argv ??= $_SERVER['argv'] ?? [];
            array_shift($argv);
            $this->tokens = array_values($argv);
            parent::__construct($definition);
            if ($definition !== null) {
                $this->bind($definition);
            }
        }

        public function getFirstArgument(): ?string
        {
            foreach ($this->tokens as $token) {
                if ($token !== '' && $token[0] !== '-') {
                    return $token;
                }
            }
            return null;
        }

        public function hasParameterOption($values, bool $onlyParams = false): bool
        {
            $values = (array) $values;
            foreach ($this->tokens as $token) {
                if ($onlyParams && $token === '--') {
                    return false;
                }
                foreach ($values as $value) {
                    if ($token === $value || str_starts_with($token, $value . '=')) {
                        return true;
                    }
                }
            }
            return false;
        }

        public function getParameterOption($values, $default = false, bool $onlyParams = false)
        {
            $values = (array) $values;
            $tokens = $this->tokens;
            while (0 < count($tokens)) {
                $token = array_shift($tokens);
                if ($onlyParams && $token === '--') {
                    return $default;
                }
                foreach ($values as $value) {
                    if ($token === $value) {
                        return array_shift($tokens) ?? true;
                    }
                    if (str_starts_with($token, $value . '=')) {
                        return substr($token, strlen($value) + 1);
                    }
                }
            }
            return $default;
        }

        protected function parse(): void
        {
            $parseOptions = true;
            $tokens = $this->tokens;
            $argDefs = array_values($this->definition->getArguments());
            $argPos = 0;

            while (null !== ($token = array_shift($tokens))) {
                if ($parseOptions && $token === '--') {
                    $parseOptions = false;
                } elseif ($parseOptions && str_starts_with($token, '--')) {
                    $name = substr($token, 2);
                    $value = null;
                    if (false !== ($pos = strpos($name, '='))) {
                        $value = substr($name, $pos + 1);
                        $name = substr($name, 0, $pos);
                    }
                    if (!$this->definition->hasOption($name)) {
                        if (str_starts_with($name, 'no-') && $this->definition->hasOption(substr($name, 3))) {
                            $opt = $this->definition->getOption(substr($name, 3));
                            if ($opt->isNegatable()) {
                                $this->options[$opt->getName()] = false;
                                continue;
                            }
                        }
                        throw new \RuntimeException(sprintf('The "--%s" option does not exist.', $name));
                    }
                    $opt = $this->definition->getOption($name);
                    if ($opt->acceptValue()) {
                        if ($value === null) {
                            if ($opt->isValueRequired()) {
                                if (empty($tokens)) {
                                    throw new \RuntimeException(sprintf('The "--%s" option requires a value.', $name));
                                }
                                $value = array_shift($tokens);
                            } else {
                                $value = $opt->getDefault();
                            }
                        }
                        if ($opt->isArray()) {
                            $this->options[$name][] = $value;
                        } else {
                            $this->options[$name] = $value;
                        }
                    } else {
                        $this->options[$name] = true;
                    }
                } elseif ($parseOptions && strlen($token) > 1 && $token[0] === '-') {
                    $short = substr($token, 1);
                    if ($this->definition->hasShortcut($short[0])) {
                        $opt = $this->definition->getOptionForShortcut($short[0]);
                        $name = $opt->getName();
                        if ($opt->acceptValue()) {
                            $value = strlen($short) > 1 ? ltrim(substr($short, 1), '=') : null;
                            if ($value === null && $opt->isValueRequired()) {
                                if (empty($tokens)) {
                                    throw new \RuntimeException(sprintf('The "-%s" option requires a value.', $short[0]));
                                }
                                $value = array_shift($tokens);
                            }
                            if ($opt->isArray()) {
                                $this->options[$name][] = $value ?? $opt->getDefault();
                            } else {
                                $this->options[$name] = $value ?? $opt->getDefault();
                            }
                        } else {
                            $this->options[$name] = true;
                        }
                    } else {
                        throw new \RuntimeException(sprintf('The "-%s" option does not exist.', $short[0]));
                    }
                } else {
                    if (!isset($argDefs[$argPos])) {
                        continue;
                    }
                    $arg = $argDefs[$argPos];
                    if ($arg->isArray()) {
                        $this->arguments[$arg->getName()][] = $token;
                    } else {
                        $this->arguments[$arg->getName()] = $token;
                        $argPos++;
                    }
                }
            }
        }
    }

    class StringInput extends ArgvInput
    {
        public function __construct(string $input)
        {
            $tokens = self::tokenize($input);
            array_unshift($tokens, '');
            parent::__construct($tokens);
        }

        private static function tokenize(string $input): array
        {
            $tokens = [];
            $length = strlen($input);
            $cursor = 0;
            while ($cursor < $length) {
                while ($cursor < $length && ctype_space($input[$cursor])) {
                    $cursor++;
                }
                if ($cursor >= $length) {
                    break;
                }
                $token = '';
                $quote = null;
                while ($cursor < $length) {
                    $ch = $input[$cursor];
                    if ($quote !== null) {
                        if ($ch === '\\' && $quote === '"' && $cursor + 1 < $length) {
                            $cursor++;
                            $token .= $input[$cursor];
                        } elseif ($ch === $quote) {
                            $quote = null;
                        } else {
                            $token .= $ch;
                        }
                    } else {
                        if (ctype_space($ch)) {
                            break;
                        }
                        if ($ch === '"' || $ch === "'") {
                            $quote = $ch;
                        } elseif ($ch === '\\' && $cursor + 1 < $length) {
                            $cursor++;
                            $token .= $input[$cursor];
                        } else {
                            $token .= $ch;
                        }
                    }
                    $cursor++;
                }
                $tokens[] = $token;
            }
            return $tokens;
        }
    }

    class ArrayInput extends Input
    {
        private array $parameters;

        public function __construct(array $parameters, ?InputDefinition $definition = null)
        {
            $this->parameters = $parameters;
            parent::__construct($definition);
            if ($definition !== null) {
                $this->bind($definition);
            }
        }

        public function getFirstArgument(): ?string
        {
            foreach ($this->parameters as $key => $value) {
                if (!str_starts_with((string) $key, '-')) {
                    return (string) $value;
                }
            }
            return null;
        }

        public function hasParameterOption($values, bool $onlyParams = false): bool
        {
            foreach ((array) $values as $v) {
                if (array_key_exists($v, $this->parameters)) {
                    return true;
                }
            }
            return false;
        }

        public function getParameterOption($values, $default = false, bool $onlyParams = false)
        {
            foreach ((array) $values as $v) {
                if (array_key_exists($v, $this->parameters)) {
                    return $this->parameters[$v];
                }
            }
            return $default;
        }

        protected function parse(): void
        {
            foreach ($this->parameters as $key => $value) {
                if (str_starts_with((string) $key, '--')) {
                    $this->options[substr((string) $key, 2)] = $value;
                } elseif (str_starts_with((string) $key, '-')) {
                    $short = substr((string) $key, 1);
                    if ($this->definition->hasShortcut($short)) {
                        $this->options[$this->definition->getOptionForShortcut($short)->getName()] = $value;
                    }
                } else {
                    $this->arguments[$key] = $value;
                }
            }
        }
    }
}

namespace Symfony\Component\Console\Output {
    interface OutputInterface
    {
        public const VERBOSITY_QUIET = 16;
        public const VERBOSITY_NORMAL = 32;
        public const VERBOSITY_VERBOSE = 64;
        public const VERBOSITY_VERY_VERBOSE = 128;
        public const VERBOSITY_DEBUG = 256;

        public const OUTPUT_NORMAL = 1;
        public const OUTPUT_RAW = 2;
        public const OUTPUT_PLAIN = 4;

        public function write($messages, bool $newline = false, int $options = 0): void;
        public function writeln($messages, int $options = 0): void;
        public function setVerbosity(int $level): void;
        public function getVerbosity(): int;
        public function isQuiet(): bool;
        public function isVerbose(): bool;
        public function isVeryVerbose(): bool;
        public function isDebug(): bool;
        public function setDecorated(bool $decorated): void;
        public function isDecorated(): bool;
    }

    abstract class Output implements OutputInterface
    {
        private int $verbosity;
        private bool $decorated;

        public function __construct(int $verbosity = self::VERBOSITY_NORMAL, bool $decorated = false)
        {
            $this->verbosity = $verbosity;
            $this->decorated = $decorated;
        }

        public function setVerbosity(int $level): void { $this->verbosity = $level; }
        public function getVerbosity(): int { return $this->verbosity; }
        public function isQuiet(): bool { return $this->verbosity === self::VERBOSITY_QUIET; }
        public function isVerbose(): bool { return $this->verbosity >= self::VERBOSITY_VERBOSE; }
        public function isVeryVerbose(): bool { return $this->verbosity >= self::VERBOSITY_VERY_VERBOSE; }
        public function isDebug(): bool { return $this->verbosity >= self::VERBOSITY_DEBUG; }
        public function setDecorated(bool $decorated): void { $this->decorated = $decorated; }
        public function isDecorated(): bool { return $this->decorated; }

        public function writeln($messages, int $options = 0): void
        {
            $this->write($messages, true, $options);
        }

        public function write($messages, bool $newline = false, int $options = 0): void
        {
            if ($this->verbosity === self::VERBOSITY_QUIET) {
                return;
            }
            $verbosity = $options & (self::VERBOSITY_QUIET | self::VERBOSITY_NORMAL | self::VERBOSITY_VERBOSE | self::VERBOSITY_VERY_VERBOSE | self::VERBOSITY_DEBUG);
            if ($verbosity > 0 && $verbosity > $this->verbosity) {
                return;
            }
            $raw = ($options & self::OUTPUT_RAW) !== 0;
            foreach ((array) $messages as $message) {
                $text = (string) $message;
                if (!$raw) {
                    $text = \PhpRs\Composer\ScriptIO::stripTags($text);
                }
                $this->doWrite($text, $newline);
            }
        }

        abstract protected function doWrite(string $message, bool $newline): void;
    }

    class ConsoleOutput extends Output
    {
        protected function doWrite(string $message, bool $newline): void
        {
            echo $message, $newline ? "\n" : '';
        }

        public function getErrorOutput(): OutputInterface
        {
            return new StreamErrorOutput($this->getVerbosity(), $this->isDecorated());
        }
    }

    class StreamErrorOutput extends Output
    {
        protected function doWrite(string $message, bool $newline): void
        {
            $stderr = fopen('php://stderr', 'wb');
            if ($stderr) {
                fwrite($stderr, $message . ($newline ? "\n" : ''));
                fclose($stderr);
            }
        }
    }

    class BufferedOutput extends Output
    {
        private string $buffer = '';

        protected function doWrite(string $message, bool $newline): void
        {
            $this->buffer .= $message . ($newline ? "\n" : '');
        }

        public function fetch(): string
        {
            $content = $this->buffer;
            $this->buffer = '';
            return $content;
        }
    }

    class NullOutput extends Output
    {
        protected function doWrite(string $message, bool $newline): void {}
    }
}

namespace Symfony\Component\Console\Command {
    use Symfony\Component\Console\Application;
    use Symfony\Component\Console\Input\InputArgument;
    use Symfony\Component\Console\Input\InputDefinition;
    use Symfony\Component\Console\Input\InputInterface;
    use Symfony\Component\Console\Input\InputOption;
    use Symfony\Component\Console\Output\OutputInterface;

    class Command
    {
        public const SUCCESS = 0;
        public const FAILURE = 1;
        public const INVALID = 2;

        private ?Application $application = null;
        private ?string $name = null;
        private array $aliases = [];
        private InputDefinition $definition;
        private string $description = '';
        private string $help = '';
        private bool $hidden = false;
        private $code = null;

        public function __construct(?string $name = null)
        {
            $this->definition = new InputDefinition();
            if ($name !== null) {
                $this->setName($name);
            }
            $this->configure();
        }

        protected function configure(): void {}

        protected function initialize(InputInterface $input, OutputInterface $output): void {}

        protected function interact(InputInterface $input, OutputInterface $output): void {}

        protected function execute(InputInterface $input, OutputInterface $output): int
        {
            throw new \LogicException('You must override the execute() method in the concrete command class.');
        }

        public function mergeApplicationDefinition(bool $mergeArgs = true): void
        {
            if ($this->application === null) {
                return;
            }
            foreach ($this->application->getDefinition()->getOptions() as $option) {
                if (!$this->definition->hasOption($option->getName())) {
                    $this->definition->addOption($option);
                }
            }
        }

        public function run(InputInterface $input, OutputInterface $output): int
        {
            $this->mergeApplicationDefinition();
            $input->bind($this->definition);
            if ($this->definition->hasOption('help') && $input->getOption('help')) {
                $output->writeln('Description:');
                $output->writeln('  ' . $this->description);
                $output->writeln('');
                $output->writeln('Usage:');
                $output->writeln('  ' . ($this->name ?? 'command') . ' [options]');
                return 0;
            }
            $this->initialize($input, $output);
            if ($input->isInteractive()) {
                $this->interact($input, $output);
            }
            $input->validate();
            if ($this->code !== null) {
                $status = ($this->code)($input, $output);
            } else {
                $status = $this->execute($input, $output);
            }
            return is_int($status) ? $status : 0;
        }

        public function setApplication(?Application $application = null): void { $this->application = $application; }
        public function getApplication(): ?Application { return $this->application; }

        public function setName(string $name): static { $this->name = $name; return $this; }
        public function getName(): ?string { return $this->name; }

        public function setDescription(string $description): static { $this->description = $description; return $this; }
        public function getDescription(): string { return $this->description; }

        public function setHelp(string $help): static { $this->help = $help; return $this; }
        public function getHelp(): string { return $this->help; }

        public function setAliases(iterable $aliases): static
        {
            $this->aliases = [];
            foreach ($aliases as $alias) {
                $this->aliases[] = $alias;
            }
            return $this;
        }
        public function getAliases(): array { return $this->aliases; }

        public function setHidden(bool $hidden = true): static { $this->hidden = $hidden; return $this; }
        public function isHidden(): bool { return $this->hidden; }

        public function setCode(callable $code): static { $this->code = $code; return $this; }

        public function setDefinition($definition): static
        {
            $this->definition = $definition instanceof InputDefinition
                ? $definition
                : new InputDefinition((array) $definition);
            return $this;
        }
        public function getDefinition(): InputDefinition { return $this->definition; }

        public function addArgument(string $name, ?int $mode = null, string $description = '', $default = null): static
        {
            $this->definition->addArgument(new InputArgument($name, $mode, $description, $default));
            return $this;
        }

        public function addOption(string $name, $shortcut = null, ?int $mode = null, string $description = '', $default = null): static
        {
            $this->definition->addOption(new InputOption($name, $shortcut, $mode, $description, $default));
            return $this;
        }
    }
}

namespace Symfony\Component\Console {
    use Symfony\Component\Console\Command\Command;
    use Symfony\Component\Console\Input\ArgvInput;
    use Symfony\Component\Console\Input\InputInterface;
    use Symfony\Component\Console\Output\ConsoleOutput;
    use Symfony\Component\Console\Output\OutputInterface;

    class Application
    {
        private string $name;
        private string $version;
        private array $commands = [];
        private ?string $defaultCommand = null;
        private bool $singleCommand = false;
        private bool $autoExit = true;
        private bool $catchExceptions = true;
        private bool $catchErrors = false;

        public function __construct(string $name = 'UNKNOWN', string $version = 'UNKNOWN')
        {
            $this->name = $name;
            $this->version = $version;
        }

        public function getDefinition(): \Symfony\Component\Console\Input\InputDefinition
        {
            return new \Symfony\Component\Console\Input\InputDefinition([
                new \Symfony\Component\Console\Input\InputOption('help', 'h', \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('quiet', 'q', \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('verbose', 'v', \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('version', 'V', \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('ansi', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('no-ansi', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('no-interaction', 'n', \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('profile', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('no-plugins', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('no-scripts', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('no-cache', null, \Symfony\Component\Console\Input\InputOption::VALUE_NONE),
                new \Symfony\Component\Console\Input\InputOption('working-dir', 'd', \Symfony\Component\Console\Input\InputOption::VALUE_REQUIRED),
            ]);
        }

        public function getName(): string { return $this->name; }
        public function getVersion(): string { return $this->version; }
        public function setAutoExit(bool $boolean): void { $this->autoExit = $boolean; }
        public function setCatchExceptions(bool $boolean): void { $this->catchExceptions = $boolean; }
        public function setCatchErrors(bool $boolean): void { $this->catchErrors = $boolean; }

        public function setDefaultCommand(string $commandName, bool $isSingleCommand = false): static
        {
            $this->defaultCommand = $commandName;
            $this->singleCommand = $isSingleCommand;
            return $this;
        }

        public function add(Command $command): ?Command
        {
            return $this->addCommand($command);
        }

        public function addCommand(Command $command): ?Command
        {
            $command->setApplication($this);
            if (!$command->isHidden() || $command->getName() !== null) {
                $this->commands[$command->getName()] = $command;
                foreach ($command->getAliases() as $alias) {
                    $this->commands[$alias] = $command;
                }
            }
            return $command;
        }

        public function has(string $name): bool { return isset($this->commands[$name]); }
        public function get(string $name): Command { return $this->commands[$name]; }
        public function all(): array { return $this->commands; }

        public function run(?InputInterface $input = null, ?OutputInterface $output = null): int
        {
            $input ??= new ArgvInput();
            $output ??= new ConsoleOutput();
            $name = $this->singleCommand ? $this->defaultCommand : ($input->getFirstArgument() ?? $this->defaultCommand);
            if ($name === null || !isset($this->commands[$name])) {
                throw new \RuntimeException(sprintf('Command "%s" is not defined.', (string) $name));
            }
            return $this->commands[$name]->run($input, $output);
        }
    }
}

namespace Composer\Command {
    use Composer\Composer;
    use Composer\IO\IOInterface;
    use Symfony\Component\Console\Command\Command;

    abstract class BaseCommand extends Command
    {
        private ?Composer $composer = null;
        private ?IOInterface $io = null;

        public function getComposer(bool $required = true, ?bool $disablePlugins = null, ?bool $disableScripts = null): ?Composer
        {
            return $this->composer ??= \PhpRs\Composer\ScriptCallbacks::composer();
        }

        public function requireComposer(?bool $disablePlugins = null, ?bool $disableScripts = null): Composer
        {
            return $this->getComposer(true, $disablePlugins, $disableScripts);
        }

        public function tryComposer(?bool $disablePlugins = null, ?bool $disableScripts = null): ?Composer
        {
            return $this->getComposer(false, $disablePlugins, $disableScripts);
        }

        public function setComposer(Composer $composer): void { $this->composer = $composer; }

        public function getIO(): IOInterface
        {
            return $this->io ??= \PhpRs\Composer\ScriptCallbacks::io();
        }

        public function setIO(IOInterface $io): void { $this->io = $io; }

        public function isProxyCommand(): bool { return false; }
    }
}

namespace Composer\Console {
    use Composer\Composer;
    use Composer\IO\IOInterface;
    use Symfony\Component\Console\Application as BaseApplication;

    class Application extends BaseApplication
    {
        public function __construct(string $name = 'Composer', string $version = Composer::VERSION)
        {
            parent::__construct($name, $version);
        }

        public function getComposer(bool $required = true, ?bool $disablePlugins = null, ?bool $disableScripts = null): ?Composer
        {
            return \PhpRs\Composer\ScriptCallbacks::composer();
        }

        public function getIO(): IOInterface
        {
            return \PhpRs\Composer\ScriptCallbacks::io();
        }
    }
}
