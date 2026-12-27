<?php
// Keep a scalar snapshot alive across mixed-key writes and ordered teardown.
class BucketLifetime {
    public function __construct(private string $name) {}
    public function __destruct() {
        echo "drop ", $this->name, "\n";
    }
}

$map = [];
for ($i = 0; $i < 19; ++$i) {
    $map["entry\0" . $i] = $i;
}
unset($map["entry\0" . 9]);
$map[-1] = 40;
$map[''] = null;
$snapshot = $map;
$map["entry\0" . 1] = new BucketLifetime('first');
$map["entry\0" . 2] = [new BucketLifetime('nested')];
$map["entry\0" . 3] = new BucketLifetime('last');
$map["entry\0" . 4] = str_repeat('x', 40);
$owner = new BucketLifetime('aliased');
$map[-1] =& $owner;
$copy = $map;
unset($copy["entry\0" . 2], $map);
echo "after original\n";
unset($copy);
echo "after copy\n";
unset($owner);
var_dump(count($snapshot), array_sum($snapshot), $snapshot["entry\0" . 1]);
