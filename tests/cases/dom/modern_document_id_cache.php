<?php

function showIds(Dom\HTMLDocument $document): void
{
    foreach (['hidden', 'shared', 'detached'] as $id) {
        var_dump($document->getElementById($id)?->textContent);
    }
}

foreach ([0, Dom\HTML_NO_DEFAULT_NS] as $flags) {
    $document = Dom\HTMLDocument::createFromString(
        '<!doctype html><template><b id="hidden">hidden</b></template>'
        . '<p id="shared">first</p><p id="shared">second</p>',
        $flags
    );
    showIds($document);
    showIds(clone $document);
    showIds($document->cloneNode(true));

    $detached = $document->createElement('b');
    $detached->textContent = 'new';
    $detached->setAttribute('id', 'detached');
    showIds($document);
    $document->getElementById('shared')->remove();
    $document->querySelector('body')->appendChild($detached);
    showIds($document);
}
