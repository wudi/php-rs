# Test corpus

Differential cases: each `.php` file is run through `php-rs --run` and the
reference PHP, and outputs must match byte-for-byte.

Regenerate expected outputs (requires the reference php):

    ./run.sh update

Run the suite:

    ./run.sh
