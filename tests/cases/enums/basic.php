<?php
enum Suit: string {
    case Hearts = 'h';
    case Spades = 's';
}
enum Status {
    case Draft;
    case Published;
}
$s = Suit::Hearts;
echo $s->value, "|", $s->name, "|", $s instanceof Suit, "|", $s instanceof UnitEnum, "\n";
echo Suit::from('h')->name, "|", Suit::tryFrom('x') === null ? "null" : "?", "\n";
echo Status::Draft->name, "\n";
var_dump(Suit::cases());
