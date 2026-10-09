<?php
class Profile {
    public string $name {
        get { return ucfirst($this->name); }
        set (string $value) { $this->name = strtolower($value); }
    }
}
$p = new Profile();
$p->name = "ANN LEE";
echo $p->name, "\n";
