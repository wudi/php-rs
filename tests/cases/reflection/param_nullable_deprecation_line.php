<?php
// The implicit-nullable deprecation points at the parameter's own line, not
// the line the function declaration started on
function multi(A $a,
               $b,
               ?C $c = null,
               array $h = null) {}

function one(array $h = null) {}

class K {
    public function m(A $a,
                      string $s = null) {}
}
