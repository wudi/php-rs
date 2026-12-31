#!/bin/bash
# Compare the paths of shared macOS dependencies with a reference PHP, or
# audit direct dependencies, imports and bundled native symbols.
# Path changes have previously selected a different libcurl or PCRE2 build.
set -euo pipefail
export LC_ALL=C
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Tab-separated basename, path and dylib current version at link time. Paths can
# contain spaces. Match basenames literally, including the periods.
linkage_macos() {
    otool -L "$1" | awk '
        NR > 1 && /\(compatibility version / {
            sub(/^[[:space:]]+/, "")
            version = $NF
            sub(/\)$/, "", version)
            sub(/ \(compatibility version .*/, "")
            name = $0
            sub(/^.*\//, "", name)
            print name "\t" $0 "\t" version
        }
    '
}

linkage_audit() {
    local bin="$1"
    local libraries='argon2|edit|readline|history|bz2|intl|z|resolv|lber|sasl2|iconv|archive|lzma|zip|lz4|zstd|onig|brotli(common|enc|dec)'
    local prefixes='rl_|argon2_|BZ2_bz|libintl_|ber_|sasl_|archive_(read|write)_|lzma_|zip_|LZ4_|ZSTD_|onig_|OnigEncoding|OnigSyntax|Brotli(Encoder|Decoder)'
    # Match php-engine/build.rs against the binary, including cross builds.
    # Other architectures still need the system libffi backend.
    local register_abi=false
    case "$(uname -s)" in
        Darwin)
            linkage_macos "$bin" | cut -f1 > "$work/libs"
            nm -um "$bin" > "$work/symbols"
            nm -gU "$bin" > "$work/defined"
            otool -hv "$bin" > "$work/header"
            if grep -Eq '^MH_MAGIC_64[[:space:]]+(ARM64|X86_64)[[:space:]]' "$work/header"; then
                register_abi=true
            fi
            ;;
        Linux)
            readelf -dW "$bin" | awk -F '[][]' '/\(NEEDED\)/ {print $2}' > "$work/libs"
            nm -uD "$bin" > "$work/symbols"
            nm -g --defined-only "$bin" > "$work/defined"
            readelf -hW "$bin" > "$work/header"
            if grep -q 'Class:.*ELF64' "$work/header" &&
                grep -q 'Data:.*little endian' "$work/header" &&
                grep -Eq 'Machine:.*(AArch64|X86-64)' "$work/header"; then
                register_abi=true
            fi
            ;;
        *)
            echo "Unsupported platform for native dependency audit" >&2
            return 2
            ;;
    esac
    if [[ ! -s "$work/libs" ]]; then
        echo "No dynamic dependencies found for $bin" >&2
        return 1
    fi
    echo "$bin ($(awk 'END { print NR }' "$work/libs") direct libraries)"
    sort "$work/libs" | sed 's/^/  /'
    if [[ "$register_abi" == true ]]; then
        libraries+='|ffi'
        prefixes+='|ffi_'
    fi
    if grep -E "^lib($libraries)\." "$work/libs" >&2; then
        echo "Unexpected direct library in $bin" >&2
        return 1
    fi
    # These libraries can also be compiled into an executable.
    # Check before stripping. Cargo feature checks still run for stripped builds.
    if grep -Em 1 ' _?(zip_|onig_|OnigEncoding|OnigSyntax|Brotli(Encoder|Decoder)|rl_initialize$|readline$|el_init$)' "$work/defined" >&2; then
        echo "Unexpected bundled ZIP, Brotli, regex or line editor symbol in $bin" >&2
        return 1
    fi
    # On glibc several former library calls can resolve through libc itself.
    local functions='(lib)?iconv(_open|_close)?|el_init|history_init|readline|add_history|read_history|write_history|history_list'
    functions+='|(inflate|deflate)(Init2?_|End|Reset|SetDictionary|GetDictionary)?|zlibVersion|gzopen|gzread|gzwrite|gzclose'
    functions+='|dn_expand|res_search|res_nsearch|__res_search|res_9_dn_expand|dns_(open|search|free)'
    functions+='|(d|dc)?n?gettext|bindtextdomain|bind_textdomain_codeset|textdomain'
    if grep -E " _?($prefixes|($functions)(@| |$))" "$work/symbols" >&2; then
        echo "Unexpected native import in $bin" >&2
        return 1
    fi
}

if [[ ${1:-} == --audit ]]; then
    shift
    if [[ $# -eq 0 ]]; then
        set -- "$ROOT/target/release/php-rs" "$ROOT/target/release/php-fpm"
    fi
    for binary in "$@"; do
        linkage_audit "$binary"
    done
    exit 0
fi

if [[ "$(uname -s)" != Darwin ]]; then
    echo "The path comparison requires macOS. Use --audit on Linux." >&2
    exit 2
fi
bin="${1:-$ROOT/target/release/php-rs}"
ref="${REF_PHP:-/opt/homebrew/bin/php}"
linkage_macos "$ref" > "$work/ref"
linkage_macos "$bin" > "$work/ours"
if [[ ! -s "$work/ref" || ! -s "$work/ours" ]]; then
    echo "Cannot compare empty macOS dependency lists" >&2
    exit 1
fi
fail=0
while IFS=$'\t' read -r name refpath refver; do
    ours=$(awk -F '\t' -v n="$name" '$1 == n {print $2 "\t" $3}' "$work/ours")
    [[ -n "$ours" ]] || continue
    IFS=$'\t' read -r ourpath ourver <<< "$ours"
    if [[ "$ourpath" != "$refpath" ]]; then
        echo "DIFFERS  $name"
        echo "         ref  $refpath ($refver)"
        echo "         ours $ourpath ($ourver)"
        fail=1
    elif [[ "$ourver" != "$refver" ]]; then
        echo "note     $name same path, link-time version ref=$refver ours=$ourver"
    fi
done < "$work/ref"
cut -f1 "$work/ref" | sort > "$work/ref-names"
cut -f1 "$work/ours" | sort > "$work/our-names"
echo "--- direct libraries unique to the reference ---"
comm -23 "$work/ref-names" "$work/our-names" | tr '\n' ' '
echo
echo "--- direct libraries unique to php-rs ---"
comm -13 "$work/ref-names" "$work/our-names" | tr '\n' ' '
echo
if [[ "$fail" == 0 ]]; then echo "linkage OK"; fi
exit "$fail"
