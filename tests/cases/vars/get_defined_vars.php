<?php
function snapshot(): void {
    $fixed = 7;
    $name = 'dynamic';
    $$name = 9;

    $vars = get_defined_vars();
    echo $vars['fixed'], '|', $vars['dynamic'], '|',
        array_key_exists('vars', $vars) ? 'yes' : 'no', "\n";

    $vars['fixed'] = 10;
    echo $fixed, "\n";
}

snapshot();
