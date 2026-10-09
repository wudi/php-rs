<?php
trait Logger {
    public array $log = [];
    public function log(string $msg): void {
        $this->log[] = $msg;
    }
    public function dump(): void {
        echo implode(" | ", $this->log), "\n";
    }
}
class Service {
    use Logger;
    public function run(): void {
        $this->log("start");
        $this->log("done");
    }
}
$s = new Service();
$s->run();
$s->dump();
