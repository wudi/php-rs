<?php
namespace RelativeKeywordCase;

const VALUE = "constant";
function name(): string {
    return "function";
}
class Sample {
    public static function name(): string {
        return "class";
    }
}

echo NameSpace\VALUE, "\n";
echo NAMESPACE\name(), "\n";
echo nAmEsPaCe\Sample::name(), "\n";
