<?php
function goto_out_of_switch_cv(int $x): string {
    switch ($x) {
        case 1:
            goto done;
        default:
            return "default";
    }
    return "unreachable";
done:
    return "ok";
}

function goto_out_of_nested_switch_and_foreach(int $x, array $items): string {
    foreach ($items as $item) {
        switch ($x) {
            case 1:
                goto out;
        }
    }
    return "none";
out:
    return "nested:" . $item;
}

var_dump(goto_out_of_switch_cv(1));
var_dump(goto_out_of_switch_cv(2));
var_dump(goto_out_of_nested_switch_and_foreach(1, ["a", "b"]));
