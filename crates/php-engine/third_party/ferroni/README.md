# Ferroni for php-rs

The Rust pattern compiler, matcher and encoding tables come from
[Ferroni 2.9.2](https://github.com/sebastian-software/ferroni/tree/534038a0aecb93f72e30a081fa346d22c04d2f79).
The SHA-256 of the crates.io archive is
`052c4bfb36aac0fe1f4bdbab276e14c9eca89067e598ecd0331a8684cbc21df6`.
See [LICENSE](LICENSE) for copyright and redistribution terms.

The initial import contains the source modules listed in `src/lib.rs`
and their submodules. It omits the upstream test modules, high-level
API, multi-pattern scanner, build script, FFI and optional prefilter.
The manifest keeps the lint settings for the upstream control flow and
unused helpers retained in the port. The parent workspace pins the Rust
dependencies in its lockfile.

## Local changes

PHP exposes the peak backtracking stack depth and the point where a
search fails. The compiler keeps separate loop choices and lookbehind
marks. It retains the reference's automatic atomic repeats and the
expansion rule for mandatory dots. The executor distinguishes original
conditional jumps from guards added to unconditional pushes. It models the
initial stack allocation and its reuse across attempts independently of
the Rust buffer's capacity.

For updates, compare the initial import and subsequent changes in this
directory. Run the [mbstring compatibility checks](../../../../docs/native-dependencies.md#multibyte-regular-expressions)
against the pinned reference before updating the compiler or matcher.
