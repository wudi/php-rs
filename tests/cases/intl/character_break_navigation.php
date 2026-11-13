<?php
$b = IntlBreakIterator::createCharacterInstance("en");
foreach (["é\u{0301}👩‍👧a", "\u{094D}क", "a\xE2\x82b", str_repeat("éabc", 50)] as $text) {
    $b->setText($text);
    var_dump(iterator_to_array($b, false));
    foreach ([-1, 0, 1, 2, 4, 5, strlen($text), strlen($text) + 1] as $offset) {
        var_dump($b->following($offset), $b->preceding($offset),
                 $b->isBoundary($offset), $b->current());
    }
    $b->last();
    $b->first();
    var_dump($b->previous(), $b->next(), $b->current());
    $clone = clone $b;
    $b->setText("new");
    var_dump($clone->getText(), $clone->current(), $clone->next());
}
