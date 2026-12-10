use std::error::Error;
use std::io;

// a body cut off by the connection being reset; one ended early by the client closing its side is a malformed request it may still read the answer to
pub(super) fn reset_by_the_client(error: &(dyn Error + 'static)) -> bool {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(error) = error.downcast_ref::<io::Error>() {
            return matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            );
        }
        cause = error.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use super::*;

    #[derive(Debug)]
    struct Wrapping(io::Error);

    impl fmt::Display for Wrapping {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("wrapping")
        }
    }

    impl Error for Wrapping {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn finds_the_connection_ending_under_the_errors_wrapping_it() {
        for kind in [
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::BrokenPipe,
        ] {
            assert!(reset_by_the_client(&Wrapping(kind.into())), "{kind:?}");
            assert!(reset_by_the_client(&io::Error::from(kind)), "{kind:?}");
        }
    }

    #[test]
    fn takes_a_body_ended_early_or_malformed_for_what_it_is() {
        for kind in [
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidInput,
        ] {
            assert!(!reset_by_the_client(&Wrapping(kind.into())), "{kind:?}");
        }
        assert!(!reset_by_the_client(&fmt::Error));
    }
}
