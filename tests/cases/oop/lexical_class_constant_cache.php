<?php
class ConstantParent {
    private const PRIVATE_LABEL = 'private';
    protected const PROTECTED_LABEL = 'protected';
    public const LABEL = 'parent';
    public const LAZY_LABEL = RUNTIME_LABEL;
    #[Deprecated('use LABEL instead')]
    public const OLD_LABEL = 'old';

    public static function labels(): array {
        return [
            self::PRIVATE_LABEL, self::PROTECTED_LABEL, self::LABEL, static::LABEL,
            self::LAZY_LABEL, self::OLD_LABEL,
        ];
    }
}

class ConstantChild extends ConstantParent {
    public const OTHER = 'unrelated';
    public const LABEL = 'child';

    public static function parentLabel(): string {
        return parent::LABEL;
    }
}

define('RUNTIME_LABEL', 'evaluated');
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
var_dump(ConstantParent::labels(), ConstantChild::labels(), ConstantChild::labels(), ConstantParent::labels());
var_dump(ConstantChild::parentLabel(), ConstantChild::parentLabel());
restore_error_handler();

$get = static function () { return self::LABEL; };
$parent = $get->bindTo(null, ConstantParent::class);
$child = $get->bindTo(null, ConstantChild::class);
var_dump($parent(), $child(), $child(), $parent());

function aliasLabel() {
    return ConstantAlias::LABEL;
}

try {
    aliasLabel();
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
spl_autoload_register(static function ($name) {
    echo "autoload $name\n";
    if ($name === 'ConstantAlias') {
        class_alias(ConstantChild::class, $name);
    }
});
var_dump(aliasLabel(), aliasLabel());

$namedRead = static function () { return ConstantParent::PRIVATE_LABEL; };
$inScope = $namedRead->bindTo(null, ConstantParent::class);
var_dump($inScope(), $inScope());
try {
    $namedRead();
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
var_dump($inScope());

enum ConstantCacheChoice: string {
    case Ready = 'ready';
    case Done = 'done';
}

function enumConstantLabel(): ConstantCacheChoice {
    return ConstantCacheChoice::Ready;
}

$choice = enumConstantLabel();
var_dump($choice === enumConstantLabel(), $choice === enumConstantLabel(), $choice->value);
