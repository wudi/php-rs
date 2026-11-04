<?php
// zend_eval_const_expr rejects the (unset) cast in a constant expression
class C {
    public $p = (unset) C::class;
}
