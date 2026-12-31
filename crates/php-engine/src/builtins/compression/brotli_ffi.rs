//! Vendored C brotli bindings. All brotli paths use this backend.

use std::ffi::c_void;
use std::os::raw::{c_int, c_uchar};

use super::common::allow_bytes;

const RAW_DICT: c_int = 0;
const MAX_QUALITY: c_int = 11;
const LARGE_WINDOW: c_int = 1;
const OUT_CHUNK: usize = 4096;

#[repr(C)]
struct EncoderState {
    _private: [u8; 0],
}
#[repr(C)]
struct DecoderState {
    _private: [u8; 0],
}
#[repr(C)]
struct PreparedDict {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn BrotliEncoderCreateInstance(
        alloc: *mut c_void,
        free: *mut c_void,
        opaque: *mut c_void,
    ) -> *mut EncoderState;
    fn BrotliEncoderDestroyInstance(state: *mut EncoderState);
    fn BrotliEncoderSetParameter(state: *mut EncoderState, param: c_int, value: u32) -> c_int;
    fn BrotliEncoderPrepareDictionary(
        ty: c_int,
        size: usize,
        data: *const c_uchar,
        quality: c_int,
        alloc: *mut c_void,
        free: *mut c_void,
        opaque: *mut c_void,
    ) -> *mut PreparedDict;
    fn BrotliEncoderDestroyPreparedDictionary(dict: *mut PreparedDict);
    fn BrotliEncoderAttachPreparedDictionary(
        state: *mut EncoderState,
        dict: *const PreparedDict,
    ) -> c_int;
    fn BrotliEncoderCompressStream(
        state: *mut EncoderState,
        op: c_int,
        available_in: *mut usize,
        next_in: *mut *const c_uchar,
        available_out: *mut usize,
        next_out: *mut *mut c_uchar,
        total_out: *mut usize,
    ) -> c_int;
    fn BrotliEncoderHasMoreOutput(state: *mut EncoderState) -> c_int;
    fn BrotliEncoderIsFinished(state: *mut EncoderState) -> c_int;

    fn BrotliDecoderCreateInstance(
        alloc: *mut c_void,
        free: *mut c_void,
        opaque: *mut c_void,
    ) -> *mut DecoderState;
    fn BrotliDecoderDestroyInstance(state: *mut DecoderState);
    fn BrotliDecoderSetParameter(state: *mut DecoderState, param: c_int, value: u32) -> c_int;
    fn BrotliDecoderAttachDictionary(
        state: *mut DecoderState,
        ty: c_int,
        size: usize,
        data: *const c_uchar,
    ) -> c_int;
    fn BrotliDecoderDecompressStream(
        state: *mut DecoderState,
        available_in: *mut usize,
        next_in: *mut *const c_uchar,
        available_out: *mut usize,
        next_out: *mut *mut c_uchar,
        total_out: *mut usize,
    ) -> c_int;
    fn BrotliDecoderIsFinished(state: *mut DecoderState) -> c_int;
}

pub struct CEncoder {
    state: *mut EncoderState,
    dict: *mut PreparedDict,
}

pub struct CDecoder {
    state: *mut DecoderState,
}

unsafe impl Send for CEncoder {}
unsafe impl Send for CDecoder {}

impl Drop for CEncoder {
    fn drop(&mut self) {
        unsafe {
            if !self.state.is_null() {
                BrotliEncoderDestroyInstance(self.state);
            }
            if !self.dict.is_null() {
                BrotliEncoderDestroyPreparedDictionary(self.dict);
            }
        }
    }
}

impl Drop for CDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.state.is_null() {
                BrotliDecoderDestroyInstance(self.state);
            }
        }
    }
}

impl CEncoder {
    pub fn new(level: i64, mode: i64, dict: Option<&[u8]>) -> Option<Self> {
        unsafe {
            let state = BrotliEncoderCreateInstance(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if state.is_null() {
                return None;
            }
            if BrotliEncoderSetParameter(state, 1, level.clamp(0, 11) as u32) == 0
                || BrotliEncoderSetParameter(state, 2, 22) == 0
                || BrotliEncoderSetParameter(state, 0, mode.clamp(0, 2) as u32) == 0
            {
                BrotliEncoderDestroyInstance(state);
                return None;
            }
            let mut prepared = std::ptr::null_mut();
            if let Some(dict) = dict {
                prepared = BrotliEncoderPrepareDictionary(
                    RAW_DICT,
                    dict.len(),
                    dict.as_ptr(),
                    MAX_QUALITY,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if prepared.is_null() || BrotliEncoderAttachPreparedDictionary(state, prepared) == 0
                {
                    if !prepared.is_null() {
                        BrotliEncoderDestroyPreparedDictionary(prepared);
                    }
                    BrotliEncoderDestroyInstance(state);
                    return None;
                }
            }
            Some(Self {
                state,
                dict: prepared,
            })
        }
    }

    pub fn compress(&mut self, input: &[u8], op: c_int) -> Option<Vec<u8>> {
        let mut available_in = input.len();
        let mut next_in = input.as_ptr();
        let mut out = Vec::new();
        let mut buf = [0u8; OUT_CHUNK];
        loop {
            let mut available_out = buf.len();
            let mut next_out = buf.as_mut_ptr();
            let mut total_out = 0usize;
            let ok = unsafe {
                BrotliEncoderCompressStream(
                    self.state,
                    op,
                    &mut available_in,
                    &mut next_in,
                    &mut available_out,
                    &mut next_out,
                    &mut total_out,
                )
            };
            if ok == 0 {
                return None;
            }
            let written = buf.len() - available_out;
            if written > 0 {
                if !allow_bytes(out.len() + written) {
                    return None;
                }
                out.extend_from_slice(&buf[..written]);
            }
            let more = unsafe { BrotliEncoderHasMoreOutput(self.state) } != 0;
            let finished = unsafe { BrotliEncoderIsFinished(self.state) } != 0;
            if op == 2 {
                if finished {
                    break;
                }
            } else if available_in == 0 && !more {
                break;
            }
        }
        Some(out)
    }
}

impl CDecoder {
    pub fn new(dict: Option<&[u8]>) -> Option<Self> {
        unsafe {
            let state = BrotliDecoderCreateInstance(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if state.is_null() {
                return None;
            }
            if BrotliDecoderSetParameter(state, LARGE_WINDOW, 1) == 0 {
                BrotliDecoderDestroyInstance(state);
                return None;
            }
            if let Some(dict) = dict
                && BrotliDecoderAttachDictionary(state, RAW_DICT, dict.len(), dict.as_ptr()) == 0
            {
                BrotliDecoderDestroyInstance(state);
                return None;
            }
            Some(Self { state })
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Option<(Vec<u8>, usize, bool)> {
        let mut available_in = input.len();
        let mut next_in = input.as_ptr();
        let mut out = Vec::new();
        let mut buf = [0u8; OUT_CHUNK];
        let mut finished = false;
        loop {
            let mut available_out = buf.len();
            let mut next_out = buf.as_mut_ptr();
            let mut total_out = 0usize;
            let result = unsafe {
                BrotliDecoderDecompressStream(
                    self.state,
                    &mut available_in,
                    &mut next_in,
                    &mut available_out,
                    &mut next_out,
                    &mut total_out,
                )
            };
            let written = buf.len() - available_out;
            if written > 0 {
                if !allow_bytes(out.len() + written) {
                    return None;
                }
                out.extend_from_slice(&buf[..written]);
            }
            match result {
                1 => {
                    finished = true;
                    break;
                }
                2 => break, // NEEDS_MORE_INPUT
                3 => {
                    if written == 0 {
                        return None;
                    }
                    continue;
                }
                _ => return None,
            }
        }
        let consumed = input.len() - available_in;
        let _ = unsafe { BrotliDecoderIsFinished(self.state) };
        Some((out, consumed, finished))
    }

    pub fn decompress(&mut self, input: &[u8]) -> Option<Vec<u8>> {
        let (out, consumed, finished) = self.feed(input)?;
        if !finished || consumed != input.len() {
            return None;
        }
        Some(out)
    }
}

pub fn compress_bytes(input: &[u8], level: i64, mode: i64, dict: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut encoder = CEncoder::new(level, mode, dict)?;
    encoder.compress(input, 2)
}

pub fn uncompress_bytes(input: &[u8], dict: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut decoder = CDecoder::new(dict)?;
    decoder.decompress(input)
}
