/// Why a job went red: its code (the step, the first error, the log's tail) or the CI's own infrastructure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    Code {
        step: Option<String>,
        first_error: String,
        tail: String,
    },
    Infra(String),
}

impl Cause {
    /// `code` or `infra`, as events carry it.
    pub fn word(&self) -> &'static str {
        match self {
            Cause::Code { .. } => "code",
            Cause::Infra(_) => "infra",
        }
    }

    /// A red job whose log could not be read: its cause is unknown, `err` says why.
    pub fn unread(step: Option<String>, err: &str) -> Cause {
        Cause::Code {
            step,
            first_error: format!("unknown (log not read: {err})"),
            tail: String::new(),
        }
    }

    /// The first error, or the infrastructure's reason.
    pub fn why(&self) -> &str {
        match self {
            Cause::Code { first_error, .. } => first_error,
            Cause::Infra(why) => why,
        }
    }
}

const TAIL: usize = 60;

const INFRA: [&str; 10] = [
    "503 service unavailable",
    "tls handshake timeout",
    "connection reset by peer",
    "toomanyrequests",
    "lost communication with the server",
    "runner system failure",
    "no agent found",
    "the runner has received a shutdown signal",
    "could not resolve host",
    "i/o timeout",
];

fn error_line(l: &str) -> bool {
    let low = l.to_ascii_lowercase();
    low.contains("error") || low.contains("panicked at") || low.starts_with("fatal:") || low.contains(" failed:")
}

/// A red job's log read: infra when a registry, network or runner failure shows before any error of its own, else code.
pub fn classify(log: &str, step: Option<String>) -> Cause {
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return Cause::Infra("the job ended with no log".into());
    }
    let mut first_error = None;
    for l in &lines {
        let low = l.to_ascii_lowercase();
        if let Some(p) = INFRA.iter().find(|p| low.contains(*p)) {
            if first_error.is_none() {
                return Cause::Infra(format!("{p}: {}", l.trim()));
            }
        }
        if first_error.is_none() && error_line(l) {
            first_error = Some(l.trim().to_string());
        }
    }
    let skip = lines.len().saturating_sub(TAIL);
    let tail: Vec<&str> = lines.iter().skip(skip).copied().collect();
    let last = tail.last().map_or("", |l| l.trim()).to_string();
    Cause::Code {
        step,
        first_error: first_error.unwrap_or(last),
        tail: tail.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_error_before_any_build_error_is_infra() {
        let log = "Step 1/9\nerror pulling image: toomanyrequests: rate limit\nerror: build failed\n";
        assert!(matches!(classify(log, None), Cause::Infra(w) if w.starts_with("toomanyrequests")));
    }

    #[test]
    fn the_first_error_line_is_the_code_cause() {
        let log = "Compiling a\nerror: package `newcrate` is not a member of the workspace\nERROR: Job failed\n";
        let c = classify(log, Some("docker build".into()));
        assert_eq!(c.why(), "error: package `newcrate` is not a member of the workspace");
        assert_eq!(c.word(), "code");
    }

    #[test]
    fn an_empty_log_is_infra_and_no_error_line_takes_the_last() {
        assert_eq!(classify("\n\n", None).word(), "infra");
        assert_eq!(classify("one\ntwo\nexit 2\n", None).why(), "exit 2");
    }

    #[test]
    fn an_infra_word_after_the_first_error_stays_code() {
        let log = "error[E0425]: cannot find value\nconnection reset by peer\n";
        assert_eq!(classify(log, None).word(), "code");
    }
}
