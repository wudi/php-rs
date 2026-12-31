#[test]
fn basic() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"h|Hearts|1|1
Hearts|null
Draft
array(2) {
  [0]=>
  enum(Suit::Hearts)
  [1]=>
  enum(Suit::Spades)
}
"#
        .as_bytes(),
        0,
    );
}
