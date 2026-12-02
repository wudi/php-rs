<?php
function pair($first, $second) {
    return [$first, $second];
}

function callPair($first, $fail) {
    if (!$fail) {
        $second = 'defined';
    }
    set_error_handler(function ($severity, $message) {
        echo $message, "\n";
        echo implode(' ', pair('nested', 'handler')), "\n";
        return true;
    });
    try {
        return pair($first, $second);
    } finally {
        restore_error_handler();
    }
}

class AdjacentSendReceiver {
    public function update($first, &$second) {
        $second .= ' updated';
        return [$first, $second];
    }
}

function callMethod($receiver, $first, $second) {
    return [$receiver->update($first, $second), $second];
}

$receiver = new AdjacentSendReceiver;
var_dump(callPair('first', false), callPair('first', true), callPair('first', false));
var_dump(callMethod($receiver, 'first', 'second'), callMethod($receiver, 'again', 'last'));
