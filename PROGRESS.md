# PROGRESS

Refactor php-cli argument handling onto clap.

- [x] add clap 4.6.7 (derive) to php-cli, describe every option in `src/cli.rs`
- [x] replay clap matches in argv order for php's mode table (`direct.rs`)
- [x] rewrite `main.rs` dispatch; delete the hand-rolled `Getopt`/`Scan`
- [x] implement `-l` (multi-file, stdin), `-R`/`-B`/`-E`/`-F`, `-v`/`-m`/`-i`
- [x] update `direct_code` tests for clap's help/error text
- [x] rebase onto master, re-run gates

Gates: 0 warnings, php-cli files rustfmt-clean, `cargo test` 106 passed / 1
ignored, `tests/run.sh` 546 passed / 0 failed, phpt ArrayAccess 11/0 before and
after.

Known pre-existing on master (untouched, out of scope): `builtins/mod.rs` has a
`pub mod` ordering rustfmt would reorder, so `cargo fmt --all --check` reports
that one file; my files pass `rustfmt --check`.

## Which options left PHP's meaning

- `-i`, `-m`, `-v`: implemented (before the refactor the scan swallowed them
  and they fell through to "Could not open input file: -i"). `-i` prints the
  phpinfo header plus the module list, since the engine has no phpinfo().
- `-l`: implemented for files and stdin (was: swallowed, then a file open).
- `-R`/`-B`/`-E`/`-F`: stdin filters implemented.
- `-s`/`-w`: still unimplemented, but now report it on stderr instead of
  treating `-s` as a filename.
