<?php
class ReturnToken {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "release ", $this->label, "\n";
        if ($this->label === 'throw' || $this->label === 'catch') {
            foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $entry) {
                echo $entry['function'], " ", $entry['line'], "\n";
            }
            throw new Exception("result failed");
        }
    }
}
class ReturnOwner {
    public function __construct($label) {
        $local = new ReturnToken("local");
        if ($label === 'bare') return;
        if ($label === 'null') return null;
        if ($label === 'catch') {
            try {
                return new ReturnToken($label);
            } catch (Exception $e) {
                echo "unexpected inner catch\n";
            }
        }
        if ($label === 'alias') {
            $token = new ReturnToken($label);
            $reference =& $token;
            return $reference;
        }
        return new ReturnToken($label);
    }
    public function __destruct() { echo "release receiver\n"; }
}
function constructAndDrop($label) {
    try {
        $object = new ReturnOwner($label);
        echo "constructed\n";
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['object', 'throw', 'catch', 'alias', 'bare', 'null'] as $label) constructAndDrop($label);
