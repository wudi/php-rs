<?php
namespace Track3C {
    class Scanner {
        public string $html;
        public int $at = 0;
        public array $items;
        public mixed $vNull = null;
        public bool $vFalse = false;
        public bool $vTrue = true;
        public int $vZero = 0;
        public int $vOne = 1;
        public float $vFZero = 0.0;
        public float $vNan = NAN;
        public string $vEmpty = "";
        public string $vStrZero = "0";
        public string $vStr = "hi";
        public array $vArrEmpty = [];
        public array $vArr = [1];

        public function __construct(string $html, array $items) {
            $this->html = $html;
            $this->items = $items;
        }

        public function scanTags(): int {
            $n = strlen($this->html);
            $count = 0;
            $this->at = 0;
            while ($this->at < $n) {
                $p = strpos($this->html, '<', $this->at);
                if ($p === false) {
                    break;
                }
                $this->at = $p + 1;
                $ws = strspn($this->html, " \t\r\n", $this->at);
                $this->at += $ws;
                $tokLen = strcspn($this->html, " \t\r\n/>", $this->at);
                $tok = substr($this->html, $this->at, $tokLen);
                $ch = substr($this->html, $this->at, 1);
                if (isset($tok[0]) && !empty($tok[0])) {
                    $count += strlen($tok) + ord($ch);
                }
                $this->at += $tokLen + 1;
            }
            return $count;
        }

        public function checkIssetEmpty(): int {
            $bits = 0;
            for ($i = 0; $i < 80; $i++) {
                $b = 0;
                $b |= (int)isset($this->vNull) << 0;
                $b |= (int)empty($this->vNull) << 1;
                $b |= (int)isset($this->vFalse) << 2;
                $b |= (int)empty($this->vFalse) << 3;
                $b |= (int)isset($this->vTrue) << 4;
                $b |= (int)empty($this->vTrue) << 5;
                $b |= (int)empty($this->vZero) << 6;
                $b |= (int)empty($this->vOne) << 7;
                $b |= (int)empty($this->vFZero) << 8;
                $b |= (int)empty($this->vNan) << 9;
                $b |= (int)empty($this->vEmpty) << 10;
                $b |= (int)empty($this->vStrZero) << 11;
                $b |= (int)empty($this->vStr) << 12;
                $b |= (int)empty($this->vArrEmpty) << 13;
                $b |= (int)empty($this->vArr) << 14;
                $b |= (int)isset($this->items[0]) << 15;
                $b |= (int)empty($this->items[1]) << 16;
                $b |= (int)isset($this->items[2]) << 17;
                $b |= (int)empty($this->items[3]) << 18;
                $b |= (int)isset($this->items[99]) << 19;
                $b |= (int)empty($this->items[99]) << 20;
                $b |= (int)isset($this->items[-1]) << 21;
                $b |= (int)empty($this->items[-1]) << 22;
                $b |= (int)isset($this->vStrZero[0]) << 23;
                $b |= (int)empty($this->vStrZero[0]) << 24;
                $b |= (int)isset($this->vStrZero[5]) << 25;
                $b |= (int)empty($this->vStrZero[5]) << 26;
                $bits = $b;
            }
            return $bits;
        }
    }

    class MagicIsset {
        public string $x = "ok";
        public int $calls = 0;
        public function __isset(string $name): bool {
            $this->calls++;
            return $name === "x";
        }
        public function run(): int {
            $hits = 0;
            for ($i = 0; $i < 80; $i++) {
                if ($i === 50) {
                    unset($this->x);
                }
                if (isset($this->x)) {
                    $hits++;
                }
            }
            return $hits * 1000 + $this->calls;
        }
    }

    function strEdges(string $s): array {
        $out = [];
        for ($i = 0; $i < 60; $i++) {
            $p1 = strpos($s, "bc");
            $p2 = strpos($s, "", 2);
            $p3 = strpos($s, "z", 0);
            $sp1 = strspn($s, "ab", 0, 3);
            $sp2 = strspn($s, "ef", -2);
            $csp = strcspn($s, "de", 1, -1);
            $sub1 = substr($s, 1, 2);
            $sub2 = substr($s, 0, 1);
            $sub3 = substr($s, 10, 2);
            $sub4 = substr($s, -2);
            if ($i === 59) {
                $out = [$p1, $p2, $p3, $sp1, $sp2, $csp, $sub1, $sub2, $sub3, $sub4];
            }
        }
        return $out;
    }

    function strposOob(string $s): string {
        for ($i = 0; $i < 60; $i++) {
            $off = ($i === 55) ? 99 : 0;
            try {
                strpos($s, "a", $off);
            } catch (\ValueError $e) {
                return "ValueError@" . $i;
            }
        }
        return "none";
    }
}

namespace Track3COverride {
    function strlen(string $s): int {
        return 9000 + \strlen($s);
    }
    function substr(string $s, int $a, int $b = 1): string {
        return "NS:" . \substr($s, $a, $b);
    }
    function runOverride(): string {
        $sum = 0;
        $last = "";
        for ($i = 0; $i < 80; $i++) {
            $sum += strlen("abc");
            $last = substr("hello", 1, 2);
        }
        return $sum . ":" . $last;
    }
}

namespace {
    debug_zval_dump(substr("abc", 0, 1));
    debug_zval_dump(substr("abc", 0, 0));

    $items = ["x", "0", null, "", 42];
    unset($items[2]); // tombstone in packed array
    $sc = new \Track3C\Scanner(str_repeat("<div class='a'><span>hi</span></div>", 10), $items);
    echo "scan=" . $sc->scanTags() . "\n";
    echo "bits=" . $sc->checkIssetEmpty() . "\n";
    echo "magic=" . (new \Track3C\MagicIsset())->run() . "\n";
    echo "edges=" . json_encode(\Track3C\strEdges("abcdef")) . "\n";
    echo "oob=" . \Track3C\strposOob("abc") . "\n";
    echo "override=" . \Track3COverride\runOverride() . "\n";
}
