<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
typedef struct Node Node;
typedef struct Peer Peer;
typedef struct Missing Missing;
struct Node {
    int value;
    Node *next;
    Peer *peer;
};
struct Peer {
    int value;
    Node *node;
};
C);

$nodeType = $ffi->type('Node');
$peerType = $nodeType->getStructFieldType('peer')->getPointerType();
$nextType = $nodeType->getStructFieldType('next');
$missing = $ffi->type('Missing *')->getPointerType();
var_dump($missing->getName(), $missing->getSize(), $missing->getStructFieldNames());
try {
    $ffi->type('Missing');
} catch (FFI\ParserException $exception) {
    echo $exception->getMessage(), "\n";
}

$node = $ffi->new($nodeType);
$peer = $ffi->new($peerType);
$nodes = $ffi->new('Node[2]');

var_dump($nextType->getPointerType()->getStructFieldNames());
$node->value = 7;
$peer->value = 11;
$node->peer = FFI::addr($peer);
$peer->node = FFI::addr($node);
$node->next = FFI::addr($nodes[1]);
$node->next->value = 23;
var_dump($node->peer->value, $node->peer->node->value, $node->next[0]->value, $nodes[1]->value);

$clone = FFI::cdef('struct Node {int value; struct Node *next; struct Peer *peer;};'
    . 'struct Peer {int value; struct Node *node;};');
$alias = $clone->new('struct Node');
try {
    $alias->next = FFI::addr($node);
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}

$packedScope = FFI::cdef('struct __attribute__((packed, aligned(16))) Packed;'
    . 'struct Packed {char tag; int value;};');
$packed = $packedScope->type('struct Packed');
var_dump($packed->getSize(), $packed->getAlignment(), $packed->getStructFieldOffset('value'));
