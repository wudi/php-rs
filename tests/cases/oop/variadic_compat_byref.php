<?php
// The variadic parameter takes part in the implementation check.
interface DB {
    public function query($query, &...$params);
}

class MySQL implements DB {
    public function query($query, ...$params) { }
}
