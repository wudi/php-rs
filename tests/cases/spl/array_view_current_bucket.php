<?php
// Repeated observations do not advance the saved position. The value
// behind a reference stays live, even after another view deletes a row.
$value = 'original';
$owner = new ArrayObject(['gone' => 1, 'live' => &$value, 9 => 'tail']);
$view = $owner->getIterator();
$other = $owner->getIterator();
$view->rewind();
$other->seek(1);
unset($owner['gone']);
var_dump($view->key(), $view->current(), $other->key(), $other->current());
$value = 'changed';
var_dump($view->current(), $view->key(), $other->current());
$view->next();
var_dump($view->current(), $view->key(), $other->current());
$view->next();
var_dump($view->key(), $view->current());
$owner[] = 'appended';
var_dump($view->key(), $view->current());

// The view must resolve the new backing store after exchange or rebinding.
$owner->exchangeArray(['new' => (object)['n' => 7]]);
$view->rewind();
$weak = WeakReference::create($view->current());
gc_collect_cycles();
var_dump($view->key(), $weak->get() === $view->current());
$other->__construct(['local' => 8]);
unset($owner['new']);
var_dump($weak->get(), $view->current(), $other->key(), $other->current());
