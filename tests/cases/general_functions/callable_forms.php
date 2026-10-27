<?php
// array callables whose member names its own class, and ZEND_SEND_USER's
// by-ref warning
class Base
{
    function __construct($msg) { echo __METHOD__ . "($msg)\n"; }
}
class Derived_1 extends Base
{
    public function __construct()
    {
        call_user_func_array(array($this, 'Base::__construct'), func_get_args());
    }
}
class Derived_2 extends Base
{
    public function __construct()
    {
        call_user_func_array(array($this, 'parent::__construct'), func_get_args());
    }
}
class Derived_4 extends Base
{
    public function __construct()
    {
        call_user_func_array('parent::__construct', func_get_args());
    }
}
class E extends Derived_1
{
}
new Derived_1('1');
new Derived_2('2');
new Derived_4('4');

$a = array(3, 1);
var_dump(call_user_func('sort', $a));
var_dump(call_user_func_array('sort', array($a)));
var_dump($a);
