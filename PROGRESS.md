# PROGRESS

Refactor php-cli argument handling onto clap.

- [x] add clap derive to php-cli, describe every option in src/cli.rs
- [x] replay clap matches in argv order for php's mode table (direct.rs)
- [x] rewrite main.rs dispatch; delete the hand-rolled Getopt/Scan
- [x] implement -l (multi-file, stdin), -R/-B/-E/-F, -v/-m/-i
- [x] update direct_code tests for clap's help/error text
- [ ] rebase onto master, re-run gates
