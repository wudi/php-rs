<?php
/** outer class */
#[A([1, [2, 3]], /** ignored within attribute */ 4)]
class IndexedDocs {
    /** first */ public $first, $second;
    /** method */ #[A([1, 2])] public function f() {}
    /** constant */ const FIRST = 1, SECOND = 2;
}
$r = new ReflectionClass(IndexedDocs::class);
var_dump($r->getDocComment());
foreach ($r->getProperties() as $p) var_dump($p->getName(), $p->getDocComment());
foreach ($r->getMethods() as $m) var_dump($m->getName(), $m->getDocComment());
foreach ($r->getReflectionConstants() as $c) var_dump($c->getName(), $c->getDocComment());
/** carried */ $unrelated = 1;
function carried_doc() {}
var_dump((new ReflectionFunction('carried_doc'))->getDocComment());
/** consumed */ const CONSUME_DOC = 1;
function no_doc() {}
var_dump((new ReflectionFunction('no_doc'))->getDocComment());
