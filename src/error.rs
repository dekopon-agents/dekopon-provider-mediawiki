use dekopon_provider_sdk::provider::{Code, Failure, HttpError, HttpErrorCode};

#[derive(Debug)]
pub enum ProviderError {
    Fixed(Code, &'static str),
    Transport(HttpErrorCode),
    Status(u16),
    Unavailable(u64),
    RateLimited(Option<u64>),
    Maxlag(Option<u64>),
    Api(String),
    Stopped {
        message: String,
        cause: Box<Self>,
        output: serde_json::Value,
    },
}

#[cfg(test)]
impl ProviderError {
    // Older fixture assertions use snake_case for the SDK's kebab-case codes.
    pub(crate) fn code(&self) -> String {
        Failure::code(self).as_str().replace('-', "_")
    }

    pub(crate) fn message(&self) -> String {
        self.to_string()
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let wait = match self {
            Self::Fixed(_, message) => return f.write_str(message),
            Self::Stopped { message, .. } => return f.write_str(message),
            Self::Transport(code) => return write!(f, "couldn't reach Wikipedia ({code})"),
            Self::Api(code) => return write!(f, "Wikipedia refused the request: {code}"),
            Self::Status(403) => {
                return f.write_str(
                    "Wikipedia refused this request (403); sending it again won't help",
                );
            }
            Self::Status(status @ 500..=599) => {
                return write!(f, "Wikipedia answered {status}; try again later");
            }
            Self::Status(status) => return write!(f, "Wikipedia answered {status}"),
            Self::Unavailable(seconds) => {
                f.write_str("Wikipedia is unavailable (503)")?;
                Some(*seconds)
            }
            Self::RateLimited(wait) => {
                f.write_str("Wikipedia rate-limited the request")?;
                *wait
            }
            Self::Maxlag(wait) => {
                f.write_str("Wikipedia is busy (maxlag)")?;
                *wait
            }
        };
        match wait {
            Some(1) => f.write_str("; try again after 1 second"),
            Some(seconds) => write!(f, "; try again after {seconds} seconds"),
            None => f.write_str("; try again later"),
        }
    }
}

impl Failure for ProviderError {
    fn code(&self) -> Code {
        match self {
            Self::Fixed(code, _) => *code,
            Self::RateLimited(_) => Code::new("rate-limited").exiting(75),
            Self::Unavailable(_) => Code::new("unavailable").exiting(75),
            Self::Maxlag(_) => Code::new("maxlag").exiting(75),
            Self::Transport(_) | Self::Status(_) | Self::Api(_) => UPSTREAM_ERROR,
            Self::Stopped { cause, .. } => Failure::code(cause.as_ref()),
        }
    }
}

const UPSTREAM_ERROR: Code = Code::new("upstream-error");
const NO_SUCH_SECTION: Code = Code::new("no-such-section");

pub(crate) fn output_closed() -> ProviderError {
    ProviderError::Fixed(
        Code::new("output-closed").exiting(141),
        "wikipedia: stdout reader closed",
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Operation {
    Search,
    Page,
    Outline,
    Section,
    Links,
}

pub(crate) fn invalid_input() -> ProviderError {
    ProviderError::Fixed(
        Code::INVALID_INPUT,
        "input does not match the closed capability contract; correct the fields and bounds",
    )
}

pub(crate) fn invalid_query() -> ProviderError {
    ProviderError::Fixed(
        Code::new("invalid-query"),
        "query must be 1-256 non-control characters and must not contain insource:",
    )
}

pub(crate) fn invalid_cursor() -> ProviderError {
    ProviderError::Fixed(
        Code::new("invalid-cursor"),
        "cursor is invalid or does not match this request; rerun the same command without --cursor",
    )
}

pub(crate) fn invalid_title() -> ProviderError {
    ProviderError::Fixed(
        Code::new("invalid-title"),
        "title must be nonblank, control-free UTF-8 of at most 255 bytes; copy one from `wikipedia search`",
    )
}

pub(crate) fn invalid_section_index() -> ProviderError {
    ProviderError::Fixed(
        Code::INVALID_INPUT,
        "--section-index must be copied unchanged from `wikipedia outline`",
    )
}

pub(crate) const SECTION_INDEX_COUNT: &str =
    "give --section-index 1 to 10 times; read further sections with another call";

pub(crate) fn section_index_count() -> ProviderError {
    ProviderError::Fixed(Code::INVALID_INPUT, SECTION_INDEX_COUNT)
}

pub(crate) fn repeated_section_index() -> ProviderError {
    ProviderError::Fixed(
        NO_SUCH_SECTION,
        "--section-index was given twice; give each index from `wikipedia outline` once",
    )
}

pub(crate) fn not_found() -> ProviderError {
    ProviderError::Fixed(
        Code::new("not-found"),
        "Wikipedia has no matching main-namespace page; find the canonical title with `wikipedia search`",
    )
}

pub(crate) fn no_such_section() -> ProviderError {
    ProviderError::Fixed(
        NO_SUCH_SECTION,
        "--section-index was not found; run `wikipedia outline` again and copy a current index",
    )
}

pub(crate) fn parse_failed() -> ProviderError {
    ProviderError::Fixed(
        Code::new("parse-failed"),
        "Wikipedia did not return a valid parsed page; rerun `wikipedia outline` or choose another page",
    )
}

pub(crate) fn timeout() -> ProviderError {
    ProviderError::Fixed(
        Code::new("timeout").exiting(124),
        "the broker-mediated Wikipedia request timed out; retry once or narrow the request",
    )
}

pub(crate) fn response_too_large() -> ProviderError {
    ProviderError::Fixed(
        Code::new("response-too-large"),
        "the Wikipedia response exceeded a safe size; narrow the query, text limit, or page size",
    )
}

pub(crate) fn upstream_error() -> ProviderError {
    ProviderError::Fixed(
        UPSTREAM_ERROR,
        "Wikipedia returned an unusable response; retry later or choose another page",
    )
}

#[cfg(test)]
pub(crate) fn unknown_capability() -> ProviderError {
    ProviderError::Fixed(
        Code::INVALID_INPUT,
        "unknown MediaWiki capability; run `wikipedia --help` for the five commands",
    )
}

pub(crate) fn invalid_request() -> ProviderError {
    ProviderError::Fixed(
        UPSTREAM_ERROR,
        "the provider could not construct the fixed Wikipedia request",
    )
}

pub(crate) fn transport(error: &HttpError) -> ProviderError {
    match error.code {
        HttpErrorCode::Timeout => timeout(),
        HttpErrorCode::ResponseTooLarge => response_too_large(),
        HttpErrorCode::Denied => ProviderError::Fixed(
            UPSTREAM_ERROR,
            "The broker refused this request before it was sent.",
        ),
        code => ProviderError::Transport(code),
    }
}

pub(crate) fn status(status: u16, wait: Option<u64>) -> ProviderError {
    match (status, wait) {
        (429, _) => ProviderError::RateLimited(wait),
        (503, Some(seconds)) => ProviderError::Unavailable(seconds),
        _ => ProviderError::Status(status),
    }
}

pub(crate) fn malformed(operation: Operation) -> ProviderError {
    match operation {
        Operation::Outline | Operation::Section => parse_failed(),
        Operation::Search | Operation::Page | Operation::Links => upstream_error(),
    }
}

pub(crate) fn api(
    code: &str,
    operation: Operation,
    had_cursor: bool,
    wait: Option<u64>,
) -> ProviderError {
    match code {
        "maxlag" => ProviderError::Maxlag(wait),
        "ratelimited" | "cirrussearch-too-busy-error" => ProviderError::RateLimited(wait),
        "badcontinue" | "invalidcontinue" if had_cursor => invalid_cursor(),
        "missingtitle" | "invalidtitle" => match operation {
            Operation::Section => no_such_section(),
            Operation::Outline | Operation::Page | Operation::Links => not_found(),
            Operation::Search => upstream_error(),
        },
        "nosuchsection" if operation == Operation::Section => no_such_section(),
        "cirrussearch-query-too-long" | "search-invalid-query"
            if operation == Operation::Search =>
        {
            invalid_query()
        }
        _ if !code.is_empty()
            && code.len() <= 64
            && code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            ProviderError::Api(code.to_owned())
        }
        _ => malformed(operation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(code: HttpErrorCode) -> ProviderError {
        transport(&HttpError {
            code,
            message: "private route".to_owned(),
        })
    }

    fn assert_failure(error: ProviderError, message: &str, status: u8) {
        assert_eq!(error.to_string(), message);
        assert_eq!(Failure::code(&error).status().get(), status);
    }

    /// A model reaches this provider only through `wikipedia <verb>`, and a bare capability id is
    /// not a command it can run, so no message may send it to one.
    #[test]
    fn no_message_names_a_capability_id() {
        for error in [
            invalid_input(),
            invalid_query(),
            invalid_cursor(),
            invalid_title(),
            invalid_section_index(),
            not_found(),
            no_such_section(),
            parse_failed(),
            failed(HttpErrorCode::Denied),
            failed(HttpErrorCode::Dns),
            status(403, None),
            status(400, None),
            status(429, Some(30)),
            status(503, Some(30)),
            status(503, None),
            api("maxlag", Operation::Page, false, None),
            api("unknown", Operation::Section, false, None),
            timeout(),
            response_too_large(),
            upstream_error(),
            unknown_capability(),
            invalid_request(),
        ] {
            assert!(
                !error.message().contains("wikipedia_"),
                "{}: {}",
                error.code(),
                error.message()
            );
        }
    }

    #[test]
    fn maps_transport_and_status_without_exposing_details() {
        use HttpErrorCode::*;
        for code in [Dns, Connect, Tls, Protocol] {
            assert_failure(
                failed(code),
                &format!("couldn't reach Wikipedia ({code})"),
                1,
            );
        }
        assert_failure(
            failed(Denied),
            "The broker refused this request before it was sent.",
            1,
        );
        assert_failure(
            failed(Timeout),
            "the broker-mediated Wikipedia request timed out; retry once or narrow the request",
            124,
        );
        assert_eq!(failed(ResponseTooLarge).code(), "response_too_large");
        assert_failure(
            status(403, None),
            "Wikipedia refused this request (403); sending it again won't help",
            1,
        );
        assert_failure(status(400, None), "Wikipedia answered 400", 1);
        assert_failure(
            status(500, None),
            "Wikipedia answered 500; try again later",
            1,
        );
        assert_failure(
            status(503, None),
            "Wikipedia answered 503; try again later",
            1,
        );
        assert_failure(
            status(503, Some(30)),
            "Wikipedia is unavailable (503); try again after 30 seconds",
            75,
        );
        assert_failure(
            status(429, None),
            "Wikipedia rate-limited the request; try again later",
            75,
        );
    }

    #[test]
    fn maps_api_errors_by_operation() {
        use Operation::*;
        for code in ["ratelimited", "cirrussearch-too-busy-error"] {
            assert_failure(
                api(code, Search, false, Some(30)),
                "Wikipedia rate-limited the request; try again after 30 seconds",
                75,
            );
        }
        assert_failure(
            api("maxlag", Page, false, Some(5)),
            "Wikipedia is busy (maxlag); try again after 5 seconds",
            75,
        );
        assert_failure(
            api("maxlag", Page, false, None),
            "Wikipedia is busy (maxlag); try again later",
            75,
        );
        for (code, operation, expected) in [
            ("badcontinue", Links, invalid_cursor()),
            ("missingtitle", Outline, not_found()),
            ("missingtitle", Section, no_such_section()),
            ("nosuchsection", Section, no_such_section()),
            ("search-invalid-query", Search, invalid_query()),
        ] {
            assert_eq!(
                api(code, operation, operation == Links, None).message(),
                expected.message()
            );
        }
        for operation in [Outline, Search] {
            assert_failure(
                api("internal_api_error_DBQueryError", operation, false, None),
                "Wikipedia refused the request: internal_api_error_DBQueryError",
                1,
            );
            for code in ["bad code", "bad\ncode", &"x".repeat(65)] {
                assert_eq!(
                    api(code, operation, false, None).message(),
                    malformed(operation).message()
                );
            }
        }
        let code = "X-1_".repeat(16);
        assert_failure(
            api(&code, Page, false, None),
            &format!("Wikipedia refused the request: {code}"),
            1,
        );
    }
}
