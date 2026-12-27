use std::io;

use bytes::Bytes;
use zeroize::Zeroizing;

#[derive(Default)]
pub(crate) struct Erased(Zeroizing<Vec<u8>>);

impl Erased {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self(Zeroizing::new(Vec::with_capacity(capacity)))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn push(&mut self, more: &[u8]) {
        let needed = self.0.len() + more.len();
        if needed > self.0.capacity() {
            let room = needed.max(self.0.capacity() * 2);
            let mut wider = Zeroizing::new(Vec::with_capacity(room));
            wider.extend_from_slice(&self.0);
            self.0 = wider;
        }
        self.0.extend_from_slice(more);
    }

    pub(crate) fn into_inner(self) -> Zeroizing<Vec<u8>> {
        self.0
    }

    pub(crate) fn into_bytes(self) -> Bytes {
        Bytes::from_owner(self.0)
    }
}

impl io::Write for Erased {
    fn write(&mut self, more: &[u8]) -> io::Result<usize> {
        self.push(more);
        Ok(more.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_that_grows_keeps_all_that_was_written() {
        let mut grown = Erased::with_capacity(3);
        let mut expected = Vec::new();
        for part in [&b"ab"[..], b"cde", b"", &[7; 100]] {
            grown.push(part);
            expected.extend_from_slice(part);
            assert_eq!(grown.len(), expected.len());
        }
        assert_eq!(*grown.into_bytes(), *expected);
    }
}
