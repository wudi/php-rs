#![forbid(unsafe_code)]
/*-
 * Copyright (c) 2023 Christos Zoulas
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE NETBSD FOUNDATION, INC. AND CONTRIBUTORS
 * ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
 * TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
 * PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR CONTRIBUTORS
 * BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
 * CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 * SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 * INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 * CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 * ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 */

//! SIMH recognition for fileinfo.

fn record_length(input: &mut &[u8]) -> Option<u32> {
    let (word, rest) = input.split_first_chunk::<4>()?;
    *input = rest;
    let word = u32::from_le_bytes(*word);
    if word == u32::MAX {
        return Some(word);
    }
    let size = word & 0x00ff_ffff;
    Some(size + (size & 1))
}

pub(super) fn is_simh(mut input: &[u8]) -> bool {
    let mut marks = 0;
    let mut has_record = false;
    while let Some(size) = record_length(&mut input) {
        match size {
            u32::MAX => break,
            0 => {
                marks += 1;
                if marks == 10 {
                    break;
                }
            }
            _ => {
                let Some(rest) = input.get(size as usize..) else {
                    break;
                };
                input = rest;
                let Some(trailer) = record_length(&mut input) else {
                    break;
                };
                if trailer != size {
                    return false;
                }
                has_record = true;
            }
        }
    }
    has_record
}
