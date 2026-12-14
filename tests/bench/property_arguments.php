<?php
// iters: 200000
final class TextWindow {
    public string $text = " \talpha,beta\0gamma";
    public int $start = 2;
    public int $length = 5;
    public int $end = 7;

    function measure($mode, $n) {
        $other = new self;
        $mask = " ,\t\0";
        $sum = 0;
        $start = hrtime(true);
        switch ($mode) {
            case 'span':
                for ($i = 0; $i < $n; ++$i) $sum += strspn($this->text, " \t\n\r", 0);
                $expected = 2;
                break;
            case 'skip':
                for ($i = 0; $i < $n; ++$i) $sum += strcspn($this->text, $mask, $this->start);
                $expected = 5;
                break;
            case 'single':
                for ($i = 0; $i < $n; ++$i) {
                    $sum += strspn($other->text, 'abcdefghijklmnopqrstuvwxyz', $this->start, 1);
                }
                $expected = 1;
                break;
            case 'position':
                for ($i = 0; $i < $n; ++$i) $sum += strpos($other->text, ',', $this->start);
                $expected = 7;
                break;
            case 'slice':
                for ($i = 0; $i < $n; ++$i) {
                    $sum += strlen(substr($this->text, $this->start, $this->length));
                }
                $expected = 5;
                break;
            case 'pair':
                for ($i = 0; $i < $n; ++$i) {
                    if ($other->start <= $this->end) ++$sum;
                }
                $expected = 1;
                break;
            case 'value':
                for ($i = 0; $i < $n; ++$i) {
                    $inside = $this->end > $other->start;
                    $sum += (int) $inside;
                }
                $expected = 1;
                break;
            case 'offset':
                for ($i = 0; $i < $n; ++$i) {
                    if ($i + 1 < $this->end) ++$sum;
                }
                $expected = null;
                break;
            default:
                throw new InvalidArgumentException($mode);
        }
        $elapsed = hrtime(true) - $start;
        if ($sum !== ($expected === null ? 6 : $n * $expected)) throw new LogicException("Unexpected sum $sum");
        return $elapsed / $n;
    }
}
$window = new TextWindow;
$mode = $argv[1] ?? 'span';
$window->measure($mode, 400);
echo $window->measure($mode, 200000), "\n";
