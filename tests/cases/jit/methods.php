<?php
// Whole-program mode must handle $this, recursive method calls and scalar
// properties whose null default is still the word 0.

class Node
{
    public $l;
    public $r;
    public $value;
    public $hash;

    public function check()
    {
        if ($this->hash == null) {
            return false;
        }
        return $this->value != null || ($this->l->check() && $this->r->check());
    }

    public function checkStr()
    {
        return $this->check() ? "true" : "false";
    }

    public function calHash()
    {
        if ($this->hash == null) {
            if ($this->value != null) {
                $this->hash = $this->value;
            } else {
                $this->l->calHash();
                $this->r->calHash();
                $this->hash = $this->l->hash + $this->r->hash;
            }
        }
    }
}

function make($depth)
{
    $node = new Node();
    if ($depth < 1) {
        $node->value = 1;
    } else {
        $depth -= 1;
        $node->l = make($depth);
        $node->r = make($depth);
    }
    return $node;
}

$t = make(3);
printf("unset: %d %s %s\n", $t->hash, $t->hash, $t->checkStr());
$t->calHash();
printf("set: %d %s %s\n", $t->hash, $t->hash, $t->checkStr());
$u = new Node();
printf("null: %d %s %s\n", $u->value, $u->value, $u->checkStr());
