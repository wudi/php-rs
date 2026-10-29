<?php
// `label: try { ... }` must not put the label inside the try: Zend emits a NOP
// so a goto back to the label re-runs the try instead of looping in place.
label: try {
    goto label;
} finally {
    print "success";
    return; // don't loop
}
