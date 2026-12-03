/// Why an absolute URL in the document cannot be allowed in Swagger UI's `connect-src`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum UrlProblem {
    /// A URL starting with `//`, whose scheme is left to the page.
    #[error("it has no scheme; write `https://` or `http://`")]
    MissingScheme,
    /// A scheme other than `http` and `https`, which the page cannot fetch.
    #[error("only http and https URLs can be reached from the page")]
    Scheme,
    /// No host after the scheme.
    #[error("it has no host")]
    MissingHost,
    /// A user name or password before the host.
    #[error("it holds a user name or password; leave them out of the URL")]
    UserInfo,
    /// A percent-encoded host.
    #[error("its host is percent-encoded; write it without `%`")]
    PercentEncoded,
    /// A host with non-ASCII characters.
    #[error("its host is not ASCII; write it in punycode, such as `xn--bcher-kva.example`")]
    NonAsciiHost,
    /// A host with a character no host name or IP address has.
    #[error("its host holds a character no host name has")]
    InvalidHost,
    /// A port that is not a number from 0 to 65535.
    #[error("its port is not a number from 0 to 65535")]
    InvalidPort,
}
