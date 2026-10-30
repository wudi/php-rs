<?php
// requires: xsl
$p = new XSLTProcessor();
var_dump($p->maxTemplateDepth > 0, $p->maxTemplateVars > 0);
$p->maxTemplateDepth = 10;
var_dump($p->maxTemplateDepth);

try {
    $p->maxTemplateDepth = -1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($p->maxTemplateDepth);

try {
    $p->maxTemplateVars = -1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// the two limits have no property slot: a compound write is refused
try {
    $p->maxTemplateDepth += 1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

try {
    unset($p->maxTemplateVars);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

var_dump($p->getSecurityPrefs() === XSL_SECPREF_DEFAULT);
var_dump($p->setSecurityPrefs(XSL_SECPREF_NONE));
var_dump($p->getSecurityPrefs());
var_dump($p->hasExsltSupport());
