//! Why a page could not be loaded, as far as it changes what the user is told
//! (docs/superpowers/specs/2026-12-26-ui-audit.md, item 8).

use jellyfin_api::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadProblem {
    /// No connection, or none in time.
    NoAnswer,
    /// The server answered with an error or with something unreadable.
    Server,
    /// 403.
    NotAllowed,
    /// 404.
    Gone,
}

pub fn load_problem(e: &Error) -> LoadProblem {
    match (e.status().map(|s| s.as_u16()), e) {
        (Some(403), _) => LoadProblem::NotAllowed,
        (Some(404), _) => LoadProblem::Gone,
        // An answer that broke off while it was read has no status either.
        (None, Error::Http(_) | Error::NoAnswer | Error::Url(_) | Error::WebSocket(_)) => LoadProblem::NoAnswer,
        _ => LoadProblem::Server,
    }
}

/// The worst of several failed requests: the one the user can do something about comes first.
pub fn worst(a: LoadProblem, b: LoadProblem) -> LoadProblem {
    use LoadProblem::*;
    let rank = |p| match p {
        NoAnswer => 0,
        Server => 1,
        NotAllowed => 2,
        Gone => 3,
    };
    if rank(b) < rank(a) { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::StatusCode;

    #[test]
    fn problems_by_status() {
        for (status, want) in [
            (400, LoadProblem::Server),
            (401, LoadProblem::Server),
            (403, LoadProblem::NotAllowed),
            (404, LoadProblem::Gone),
            (500, LoadProblem::Server),
            (503, LoadProblem::Server),
        ] {
            let e = Error::Status { status: StatusCode::from_u16(status).unwrap(), body: String::new() };
            assert_eq!(load_problem(&e), want, "{status}");
        }
    }

    #[test]
    fn problems_without_a_status() {
        let decode = serde_json::from_str::<i32>("<html>").unwrap_err();
        assert_eq!(load_problem(&Error::Decode(decode)), LoadProblem::Server);
        assert_eq!(load_problem(&Error::NoAnswer), LoadProblem::NoAnswer);
        assert_eq!(load_problem(&Error::Other("Invalid request".into())), LoadProblem::Server);
        assert_eq!(load_problem(&Error::WebSocket("closed".into())), LoadProblem::NoAnswer);
    }

    #[test]
    fn no_answer_is_told_first() {
        assert_eq!(worst(LoadProblem::Gone, LoadProblem::Server), LoadProblem::Server);
        assert_eq!(worst(LoadProblem::NoAnswer, LoadProblem::Server), LoadProblem::NoAnswer);
    }
}
