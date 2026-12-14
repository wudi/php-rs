<?php
class TypedCheck {
    public ?bool $flag = false;
    public function isFalse(): bool { return $this->flag === false; }
    public function isSet(): bool { return null !== $this->flag; }
}
function inspectFlagMethods($row) {
    try { var_dump($row->isFalse()); }
    catch (Error $e) { echo $e->getMessage(), "\n"; }
    try { var_dump($row->isSet()); }
    catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$row = new TypedCheck;
inspectFlagMethods($row);
$alias =& $row->flag;
inspectFlagMethods($row);
$alias = null;
inspectFlagMethods($row);
unset($row->flag);
inspectFlagMethods($row);
$row->flag = true;
inspectFlagMethods($row);
