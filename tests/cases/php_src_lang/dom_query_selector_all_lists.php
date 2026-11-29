<?php

$document = Dom\HTMLDocument::createFromString(
    '<!DOCTYPE html><div><p class="a b">one</p><p class="b c">two</p></div>'
);

foreach ([$document, $document->querySelector('div')] as $context) {
    foreach (['.a, .b', '.a, .b, .a.b', 'p, :is(.a, .b)', '.c, .a'] as $selector) {
        $texts = [];
        foreach ($context->querySelectorAll($selector) as $node) {
            $texts[] = $node->textContent;
        }
        echo $selector, ': ', implode(' ', $texts), "\n";
    }
}
