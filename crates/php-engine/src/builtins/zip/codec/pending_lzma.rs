//! A string being added to a ZIP may end in the middle of an LZMA symbol.
//! PHP returns all complete symbols, even without an end marker.
use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::rc::Rc;

use lzma_rust2::{Action, LzmaReader, LzmaStream, Status};

struct Source {
    bytes: Cursor<Rc<[u8]>>,
    exhausted: bool,
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.bytes.read(buf)?;
        self.exhausted |= n == 0 && !buf.is_empty();
        Ok(n)
    }
}

struct PendingLzma {
    reader: Option<LzmaReader<Source>>,
    pos: u64,
    tail: Cursor<Vec<u8>>,
}

pub(super) fn open(data: Rc<[u8]>, end_marker: bool) -> io::Result<Box<dyn Read>> {
    let length = if end_marker {
        u64::MAX
    } else {
        data.len() as u64
    };
    let mut bytes = Cursor::new(data);
    let (props, dict) = super::lzma_header(&mut bytes)?;
    let source = Source {
        bytes,
        exhausted: false,
    };
    let mut reader = LzmaReader::new_with_props(source, length, props, dict, None)?;
    reader.set_defer_errors(true);
    let stream = PendingLzma {
        reader: Some(reader),
        pos: 0,
        tail: Cursor::default(),
    };
    if end_marker {
        Ok(Box::new(stream))
    } else {
        Ok(Box::new(SizedLzma(BufReader::new(stream))))
    }
}

// Without the end-marker flag an early marker is an error on the read
// consuming the last byte, including when it exactly fills the caller's buffer.
struct SizedLzma(BufReader<PendingLzma>);

impl Read for SizedLzma {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n > 0
            && let Err(error) = self.0.fill_buf()
            && error.kind() != io::ErrorKind::UnexpectedEof
        {
            return Err(error);
        }
        Ok(n)
    }
}

impl Read for PendingLzma {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(reader) = &mut self.reader else {
            return self.tail.read(buf);
        };
        let n = reader.read(buf)?;
        if !reader.inner().exhausted {
            self.pos += n as u64;
            return Ok(n);
        }

        // The reader finishes the current symbol using padding when a refill
        // fails. Drop its dictionary before validating that final symbol.
        let data = self.reader.take().unwrap().into_inner().bytes.into_inner();
        let mut input = &data[..];
        let (props, dict) = super::lzma_header(&mut input)?;
        // Only one LZMA symbol can straddle the end of input. A match can
        // produce up to 273 bytes, some still buffered if the output filled.
        const MAX_MATCH: usize = 273;
        let mut low = n.saturating_sub(MAX_MATCH);
        let mut high = if n == buf.len() { n + MAX_MATCH - 1 } else { n };
        let mut confirmed = low;
        // Probe only on truncation, at most ten times, without retaining the
        // entire decompressed string. A complete member never takes this path.
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            match check_prefix(
                input,
                props,
                dict,
                self.pos + mid as u64,
                self.pos + n as u64,
            )? {
                Boundary::Incomplete => high = mid - 1,
                Boundary::InsideMatch => low = mid,
                Boundary::Complete(rest) => {
                    self.tail = Cursor::new(rest);
                    confirmed = mid;
                    low = mid;
                }
            }
        }
        Ok(confirmed.min(n))
    }
}

enum Boundary {
    Incomplete,
    InsideMatch,
    Complete(Vec<u8>),
}

fn check_prefix(
    mut input: &[u8],
    props: u8,
    dict: u32,
    length: u64,
    delivered: u64,
) -> io::Result<Boundary> {
    let mut stream = LzmaStream::new_with_props(length, props, dict, None)?;
    let mut scratch = [0; 8192];
    let mut rest = vec![];
    loop {
        let start = stream.total_out();
        match stream.process(input, &mut scratch, Action::Finish) {
            Ok(step) => {
                if stream.total_out() > delivered {
                    rest.extend_from_slice(
                        &scratch[delivered.saturating_sub(start) as usize..step.bytes_produced],
                    );
                }
                if step.status == Status::StreamEnd {
                    return Ok(Boundary::Complete(rest));
                }
                if step.bytes_consumed == 0 && step.bytes_produced == 0 {
                    return Ok(Boundary::Incomplete);
                }
                input = &input[step.bytes_consumed..];
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Boundary::Incomplete),
            // Ending a known-size decode inside a match fails the length
            // check. Keep searching, but only deliver a confirmed boundary.
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(Boundary::InsideMatch),
            Err(e) => return Err(e),
        }
    }
}
