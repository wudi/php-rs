#!/usr/bin/env python3
"""Generate ICU 79.1 single-byte converter maps for base UConverter."""

import argparse
import ctypes as c
import subprocess
from pathlib import Path


def generate(reference, library):
    icu = c.CDLL(str(library.resolve()))

    def bind(name, result, *args):
        function = getattr(icu, name + "_79")
        function.restype = result
        function.argtypes = args
        return function

    ptr, integer = c.c_void_p, c.c_int32
    status_ptr = c.POINTER(integer)
    version = (c.c_uint8 * 4)()
    bind("u_getVersion", None, ptr)(version)
    if tuple(version[:2]) != (79, 1):
        raise ValueError("Expected ICU 79.1")
    open_converter = bind("ucnv_open", ptr, c.c_char_p, status_ptr)
    close = bind("ucnv_close", None, ptr)
    get_name = bind("ucnv_getName", c.c_char_p, ptr, status_ptr)
    get_type = bind("ucnv_getType", integer, ptr)
    get_set = bind("ucnv_getUnicodeSet", None, ptr, ptr, integer, status_ptr)
    open_set = bind("uset_openEmpty", ptr)
    close_set = bind("uset_close", None, ptr)
    range_count = bind("uset_getRangeCount", integer, ptr)
    item_count = bind("uset_getItemCount", integer, ptr)
    get_item = bind("uset_getItem", integer, ptr, integer, status_ptr, status_ptr, ptr, integer, status_ptr)
    decode = bind("ucnv_toUChars", integer, ptr, ptr, integer, ptr, integer, status_ptr)
    encode = bind("ucnv_fromUChars", integer, ptr, ptr, integer, ptr, integer, status_ptr)
    substitution = bind("ucnv_getSubstChars", None, ptr, ptr, c.POINTER(c.c_int8), status_ptr)

    names = subprocess.run(
        [str(reference.resolve()), "-n", "-d", "memory_limit=128M", "-r",
         "if (INTL_ICU_VERSION !== '79.1') exit(2); echo implode(PHP_EOL, UConverter::getAvailable());"],
        check=True, capture_output=True, text=True, timeout=15,
    ).stdout.splitlines()

    # Some EBCDIC swap variants are available only as an option on the
    # standard converter and do not appear in getAvailable().
    names.extend(name + ",swaplfnl" for name in tuple(names) if "," not in name)
    emitted = set()
    for name in names:
        status = integer()
        converter = open_converter(name.encode("ascii"), c.byref(status))
        if not converter:
            raise ValueError(f"Unable to open {name}: {status.value}")
        try:
            if status.value != 0 or get_type(converter) != 0:
                continue
            canonical = get_name(converter, c.byref(status)).decode("ascii")
            if canonical in emitted:
                continue
            unicode_set = open_set()
            try:
                get_set(converter, unicode_set, 0, c.byref(status))
                if status.value > 0 or item_count(unicode_set) != range_count(unicode_set):
                    continue
                points = set()
                for index in range(range_count(unicode_set)):
                    start, end = integer(), integer()
                    get_item(unicode_set, index, c.byref(start), c.byref(end), None, 0, c.byref(status))
                    points.update(range(start.value, end.value + 1))
            finally:
                close_set(unicode_set)

            words = (c.c_uint16 * 4)()
            decoded = []
            for byte in range(256):
                status.value = 0
                length = decode(converter, words, len(words), bytes([byte]), 1, c.byref(status))
                text = b"".join(word.to_bytes(2, "little") for word in words[:length]).decode("utf-16le")
                if status.value > 0 or len(text) != 1:
                    break
                decoded.append(ord(text))
            if len(decoded) != 256:
                continue

            output = (c.c_uint8 * 8)()
            encoded = []
            for cp in sorted(points):
                raw = chr(cp).encode("utf-16le")
                units = (c.c_uint16 * (len(raw) // 2))(
                    *(int.from_bytes(raw[i:i+2], "little") for i in range(0, len(raw), 2))
                )
                status.value = 0
                length = encode(converter, output, len(output), units, len(units), c.byref(status))
                if status.value > 0 or length != 1:
                    break
                encoded.append(f"{cp:x}:{output[0]:02x}")
            if len(encoded) != len(points):
                continue
            length = c.c_int8(len(output))
            status.value = 0
            substitution(converter, output, c.byref(length), c.byref(status))
            if status.value == 0 and length.value == 1:
                emitted.add(canonical)
                print(canonical, f"{output[0]:02x}", ",".join(f"{cp:x}" for cp in decoded),
                      ",".join(encoded), sep="\t")
        finally:
            close(converter)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("icu_library", type=Path)
    args = parser.parse_args()
    print("# Generated by scripts/gen_intl_single_byte.py from ICU 79.1.")
    print("# https://github.com/unicode-org/icu/blob/release-79.1/LICENSE")
    generate(args.reference, args.icu_library)
