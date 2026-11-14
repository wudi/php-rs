<?php
// requires: intl

foreach (['nFc', 'Any-NFD', 'Any-NFKC; nFd;', 'Null', 'Any-NFKD'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $transliterator = Transliterator::create($id, $direction);
        foreach ([$transliterator, clone $transliterator, $transliterator->createInverse()] as $instance) {
            $input = "😀e\u{301}ﬁ";
            var_dump($instance->id, $instance->transliterate($input, 2, 4));
        }
    }
}
var_dump(transliterator_transliterate('NFKD', 'ﬁ'));
