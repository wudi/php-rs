//! Incremental Brotli compression shared by functions, streams and APCu.

use brotli::enc::StandardAlloc;
use brotli::enc::encode::{
    BrotliEncoderOperation as Op, BrotliEncoderParameter as Param, BrotliEncoderStateStruct,
};
use brotli::{BrotliDecompressStream, BrotliResult, BrotliState};

use super::common::allow_bytes;

const OUT_CHUNK: usize = 4096;

pub(super) struct Encoder(Box<BrotliEncoderStateStruct<StandardAlloc>>);
pub(super) struct Decoder(Box<BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>>);

fn append(out: &mut Vec<u8>, data: &[u8]) -> Option<()> {
    if !data.is_empty() {
        if !allow_bytes(out.len().checked_add(data.len())?) {
            return None;
        }
        out.extend_from_slice(data);
    }
    Some(())
}

impl Encoder {
    pub(super) fn new(level: i64, mode: i64, dict: Option<&[u8]>) -> Option<Self> {
        let mut state = Box::new(BrotliEncoderStateStruct::new(StandardAlloc::default()));
        if !state.set_parameter(Param::BROTLI_PARAM_QUALITY, level.clamp(0, 11) as u32)
            || !state.set_parameter(Param::BROTLI_PARAM_LGWIN, 22)
            || !state.set_parameter(Param::BROTLI_PARAM_MODE, mode.clamp(0, 2) as u32)
        {
            return None;
        }
        // The encoder copies the usable suffix into its own history.
        if let Some(dict) = dict.filter(|bytes| !bytes.is_empty()) {
            state.set_custom_dictionary(dict.len(), dict);
        }
        Some(Self(state))
    }

    pub(super) fn compress(&mut self, input: &[u8], op: i32) -> Option<Vec<u8>> {
        let op = match op {
            0 => Op::BROTLI_OPERATION_PROCESS,
            1 => Op::BROTLI_OPERATION_FLUSH,
            2 => Op::BROTLI_OPERATION_FINISH,
            _ => return None,
        };
        let mut remaining = input.len();
        let mut offset = 0;
        let mut out = Vec::new();
        let mut buf = [0; OUT_CHUNK];
        loop {
            let mut written = 0;
            let mut capacity = buf.len();
            let before = offset;
            if !self.0.compress_stream(
                op,
                &mut remaining,
                input,
                &mut offset,
                &mut capacity,
                &mut buf,
                &mut written,
                &mut None,
                &mut |_, _, _, _| (),
            ) {
                return None;
            }
            append(&mut out, &buf[..written])?;
            if op == Op::BROTLI_OPERATION_FINISH {
                if self.0.is_finished() {
                    break;
                }
            } else if remaining == 0 && !self.0.has_more_output() {
                break;
            }
            if offset == before && written == 0 {
                return None;
            }
        }
        Some(out)
    }
}

impl Decoder {
    pub(super) fn new(dict: Option<&[u8]>) -> Option<Self> {
        let mut state = Box::new(BrotliState::new(
            StandardAlloc::default(),
            StandardAlloc::default(),
            StandardAlloc::default(),
        ));
        // The caller's PHP string may die before the next stream read.
        // Attach an owned prefix that stays addressable after a window wrap.
        if let Some(dict) = dict.filter(|bytes| !bytes.is_empty())
            && !state.attach_dictionary(dict.to_vec().into())
        {
            return None;
        }
        Some(Self(state))
    }

    pub(super) fn read_into(
        &mut self,
        input: &[u8],
        offset: &mut usize,
        output: &mut [u8],
        written: &mut usize,
    ) -> BrotliResult {
        let mut remaining = input.len() - *offset;
        let mut capacity = output.len() - *written;
        BrotliDecompressStream(
            &mut remaining,
            offset,
            input,
            &mut capacity,
            written,
            output,
            &mut 0,
            &mut self.0,
        )
    }

    pub(super) fn feed(&mut self, input: &[u8]) -> Option<(Vec<u8>, bool)> {
        let mut offset = 0;
        let mut out = Vec::new();
        let mut buf = [0; OUT_CHUNK];
        loop {
            let mut written = 0;
            let result = self.read_into(input, &mut offset, &mut buf, &mut written);
            append(&mut out, &buf[..written])?;
            match result {
                BrotliResult::ResultSuccess => return Some((out, true)),
                BrotliResult::NeedsMoreInput => return Some((out, false)),
                BrotliResult::NeedsMoreOutput if written > 0 => (),
                _ => return None,
            }
        }
    }
}

pub(super) fn compress_bytes(
    input: &[u8],
    level: i64,
    mode: i64,
    dict: Option<&[u8]>,
) -> Option<Vec<u8>> {
    Encoder::new(level, mode, dict)?.compress(input, 2)
}

pub(super) fn uncompress_bytes(input: &[u8], dict: Option<&[u8]>) -> Option<Vec<u8>> {
    // PECL stops at the first complete stream, including for concatenated input.
    let (out, finished) = Decoder::new(dict)?.feed(input)?;
    finished.then_some(out)
}
