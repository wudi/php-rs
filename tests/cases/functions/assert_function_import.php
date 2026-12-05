<?php
namespace ImportedAssertion {
    use function assert;
    use function assert as check;

    foreach ([static fn () => assert(false), static fn () => check(false)] as $call) {
        try {
            $call();
        } catch (\AssertionError $error) {
            echo $error->getMessage(), "\n";
        }
    }
}

namespace FallbackAssertion {
    try {
        assert(false);
    } catch (\AssertionError $error) {
        echo $error->getMessage(), "\n";
    }
}
