<?php
enum Choice {
    case A;
    const ALIAS = self::A;
}

class Registry {
    public static array $instances = [];
}

class Member extends Registry {
    public function __destruct() {
        echo "destructor ", count(self::$instances), " ", Choice::ALIAS->name, "\n";
    }
}

var_dump(Registry::$instances, Choice::ALIAS === Choice::A);
Member::$instances[] = new Member;
register_shutdown_function(function () {
    echo "shutdown ", count(Registry::$instances), " ", Choice::A->name, "\n";
});
