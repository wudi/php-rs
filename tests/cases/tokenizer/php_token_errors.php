<?php
// Hand-written PhpToken edge cases (not in the php-src suite): argument
// errors name the class of an object, uninitialized typed properties throw,
// -1 defaults survive, and flags other than TOKEN_PARSE are ignored.
$t = new PhpToken(300, 'function', 10, 100);
var_dump($t->line, $t->pos);

try { $t->is(3.141); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $t->is([3.141]); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $t->is(new stdClass); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($t->is([T_CLASS, 'function']), $t->is([]), $t->is(T_CLASS), $t->is('class'));

unset($t->id, $t->text);
try { $t->is(T_FUNCTION); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->is('function'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->is(['function']); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->isIgnorable(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->getTokenName(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { (string) $t; } catch (Error $e) { echo $e->getMessage(), "\n"; }

// -1 defaults stay -1; unknown ids have no name
var_dump((new PhpToken(300, 'function'))->line, (new PhpToken(300, 'function'))->pos);
foreach ([-1, 256, 100000] as $id) {
    var_dump((new PhpToken($id, 'x'))->getTokenName() === null || is_string((new PhpToken($id, 'x'))->getTokenName()));
}

// unknown flags behave like 0, and plain mode never throws
var_dump(count(token_get_all('<?php 1;', 2)), count(token_get_all('<?php 1;', -1)));
var_dump(count(PhpToken::tokenize('<?php (real) $x;')));

// abstract subclasses refuse before tokenizing; (real) is a ParseError
abstract class Abs extends PhpToken {}
try { Abs::tokenize('<?php 1;'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { PhpToken::tokenize('<?php (real) $x;', TOKEN_PARSE); } catch (ParseError $e) { echo $e->getMessage(), ' L', $e->getLine(), "\n"; }
try { token_get_all('<?php var_dump("\u{ffffff}");', TOKEN_PARSE); } catch (ParseError $e) { echo $e->getMessage(), "\n"; }
