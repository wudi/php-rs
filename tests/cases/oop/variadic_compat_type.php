<?php
// The variadic parameter's type is contravariant like any other.
interface DB {
    public function query($query, string ...$params);
}

class MySQL implements DB {
    public function query($query, int ...$params) { }
}
