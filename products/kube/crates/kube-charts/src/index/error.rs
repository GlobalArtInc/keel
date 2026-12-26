use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the index is larger than 64 MB")]
    TooLarge,
    #[error("the index could not be read to its end: {0}")]
    Unread(io::ErrorKind),
    #[error("the compressed index is damaged")]
    Damaged,
    #[error("the index is not UTF-8 text")]
    NotText,
    #[error("the file is not an index of charts")]
    NotAnIndex,
    #[error("the registry holds something else than a chart")]
    NotAChart,
    #[error("line {line} is neither valid YAML nor valid JSON")]
    Syntax { line: usize },
    #[error("line {line} uses an anchor or an alias, which an index may not")]
    Anchor { line: usize },
    #[error("line {line} uses a tag, which an index may not")]
    Tag { line: usize },
    #[error("line {line} starts a second document")]
    SecondDocument { line: usize },
    #[error("line {line} is nested too deep")]
    TooDeep { line: usize },
    #[error("line {line} has a key that is too long or not plain text")]
    BadKey { line: usize },
    #[error("line {line} repeats a key")]
    RepeatedKey { line: usize },
    #[error("a value or a bracketed list after line {line} is too long")]
    TooLong { line: usize },
}

impl Error {
    pub(super) fn at(mut self, place: usize) -> Self {
        if let Self::Syntax { line }
        | Self::Anchor { line }
        | Self::Tag { line }
        | Self::SecondDocument { line }
        | Self::TooDeep { line }
        | Self::BadKey { line }
        | Self::RepeatedKey { line }
        | Self::TooLong { line } = &mut self
        {
            *line = place;
        }
        self
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<Self>())
            .copied()
            .unwrap_or(Self::Unread(error.kind()))
    }
}
