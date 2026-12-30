//! `std::io` adaptors.

use crate::encoder::Encoder;
use crate::error::Error;
use crate::params::{Flush, Params};
use std::io::{self, Write};

fn io_err(e: Error) -> io::Error {
    io::Error::other(e)
}

/// An [`io::Write`] that deflates into `W`.
///
/// Each `write()` is one `deflate(Z_NO_FLUSH)` call with exactly the bytes given,
/// so the block layout reproduces zlib for the same sequence of calls. Wrap the
/// writer in a `BufWriter` if you want zlib's behaviour for one large call
/// instead. [`io::Write::flush`] only flushes `W`; use [`EncoderWriter::zlib_flush`]
/// for a zlib flush. Call [`EncoderWriter::finish`] to end the stream: dropping the
/// writer does not finish it.
#[derive(Debug)]
pub struct EncoderWriter<W: Write> {
    inner: W,
    enc: Encoder,
}

impl<W: Write> EncoderWriter<W> {
    /// Start a stream into `inner`.
    pub fn new(inner: W, params: Params) -> Result<Self, Error> {
        Ok(EncoderWriter {
            inner,
            enc: Encoder::new(params)?,
        })
    }

    fn drain(&mut self) -> io::Result<()> {
        let out = self.enc.take_output();
        self.inner.write_all(&out)
    }

    /// `deflate(flush)` with no new input, then write the output to `W`.
    pub fn zlib_flush(&mut self, flush: Flush) -> io::Result<()> {
        self.enc.flush(flush).map_err(io_err)?;
        self.drain()
    }

    /// Finish the stream and return `W`.
    pub fn finish(mut self) -> io::Result<W> {
        self.enc.flush(Flush::Finish).map_err(io_err)?;
        self.drain()?;
        self.inner.flush()?;
        Ok(self.inner)
    }

    /// The underlying writer.
    pub fn get_ref(&self) -> &W {
        &self.inner
    }
}

impl<W: Write> Write for EncoderWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.enc.write(buf).map_err(io_err)?;
        self.drain()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
