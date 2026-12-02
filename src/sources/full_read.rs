use std::io::{ErrorKind, Read, Result, Seek, SeekFrom};

/// Fills each read as far as the source allows. The WAV and AIFF readers drop part of a frame
/// when a read returns fewer bytes than they asked for, as `BufReader` does.
pub(crate) struct FullRead<R>(pub(crate) R);

impl<R: Read> Read for FullRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.0.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }
}

impl<R: Seek> Seek for FullRead<R> {
    fn seek(&mut self, pos: SeekFrom) -> Result<u64> {
        self.0.seek(pos)
    }
}
