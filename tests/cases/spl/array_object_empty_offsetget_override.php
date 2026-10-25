<?php
// spl_array_has_dimension_ex: a subclass that overrides only offsetGet() has
// its own offsetExists() inherited, so isset() reads the store directly while
// empty() goes through the overridden offsetGet().
class GetOnly extends ArrayObject
{
    public function offsetGet($offset): mixed
    {
        echo "offsetGet($offset)\n";
        return parent::offsetGet($offset);
    }
}
$o = new GetOnly(['empty' => '', 'null' => null, 'zero' => 0]);
var_dump(isset($o['empty']), empty($o['empty']));
var_dump(isset($o['null']), empty($o['null']));
var_dump(isset($o['zero']), empty($o['zero']));
var_dump(isset($o['missing']), empty($o['missing']));
