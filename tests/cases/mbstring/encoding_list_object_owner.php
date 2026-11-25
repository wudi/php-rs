<?php
// requires: mbstring
class EncodingName {
    public function __toString(): string {
        debug_zval_dump($this);
        return 'UTF-8';
    }
}
var_dump(mb_detect_order([new EncodingName]));
var_dump(mb_detect_order());
