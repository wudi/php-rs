<?php
// First-class callables in constant expressions: the static-method form
// evaluates like `zend_ast_evaluate`'s ZEND_AST_STATIC_CALL, with the
// declaring scope deciding visibility.
namespace FCC;

trait T {
    public static function tm(string $v) {
        return "T::tm($v)";
    }
}

class P {
    protected static function prot(string $v) {
        return "P::prot($v)";
    }
}

class C extends P {
    private static function priv(string $v) {
        return "C::priv($v)";
    }

    public static function pub(string $v) {
        return "C::pub($v)";
    }

    public const OK = self::priv(...);
    public const ALSO = self::pub(...);
    public const PROT = self::prot(...);
    public static \Closure $defaulted = self::priv(...);
}

class Other {
    private static function hidden(string $v) {}
}

var_dump((C::OK)('a'));
var_dump((C::ALSO)('b'));
var_dump((C::PROT)('c'));
var_dump((C::$defaulted)('d'));

var_dump(T::tm(...));

// An unused parameter default resolves its name once per AST node, so a
// global fallback stays global when the namespace later gains its own
// `strrev()` (zend_ast_fcc.fptr).
function useDefault(\Closure $c = strrev(...)) {
    return $c('abc');
}
var_dump(useDefault());
// A conditional declaration is not bound early, so the second call sees it —
// but the cached fptr keeps the global function the first call resolved.
if (true) {
    function strrev(string $v) {
        return "namespace strrev($v)";
    }
}
var_dump(useDefault());
var_dump(strrev('abc'));

// An unrelated private method stays invisible.
try {
    eval('namespace FCC; const BAD = Other::hidden(...);');
} catch (\Error $e) {
    echo $e->getMessage(), "\n";
}
