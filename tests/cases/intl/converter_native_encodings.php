<?php
// requires: intl
$input = "A\0\xe1\x80B\xed\xa0\x80\xf0\x90\x80\u{AD}\u{200B}\u{E9}\u{1F600}";
foreach (['UTF-8', 'US-ASCII', 'latin1'] as $source) {
    foreach (['UTF-8', 'ASCII', 'ISO-8859-1', 'UTF-16BE'] as $dest) {
        $converter = new UConverter($dest, $source);
        $copy = clone $converter;
        var_dump($copy->getSourceEncoding(), $copy->getDestinationType(),
            bin2hex($copy->getSubstChars()));
        echo bin2hex($copy->convert($input)), "\n";
        echo bin2hex($copy->convert($input, true)), "\n";
        echo bin2hex(UConverter::transcode($input, $dest, $source, ['to_subst' => '?'])), "\n";
        var_dump($copy->setSubstChars('?'));
        echo bin2hex($copy->convert($input)), "\n";
    }
}
