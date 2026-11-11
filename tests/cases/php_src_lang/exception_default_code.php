<?php
class DefaultCodeException extends Exception {
    protected $code = 'HY000';
}
foreach ([[], ['message'], ['message', 0], ['message', 17]] as $args) {
    $e = new DefaultCodeException(...$args);
    var_dump($e->getCode());
    $e->__construct('again', 0);
    var_dump($e->getCode());
}
