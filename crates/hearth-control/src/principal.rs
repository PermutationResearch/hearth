use uuid::Uuid;

use crate::{Error, Result};

/// How long a browser sign-in counts as recent, for the decisions that widen a
/// person's authority the most (docs/decisions/decisions-need-a-browser.md).
pub const RECENT_SIGN_IN_SECS: i64 = 600;

/// How a person's request reached the control plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// A browser session: a cookie, sent with a matching Origin and CSRF header.
    Browser { session_age_secs: i64 },
    /// A bearer token from `hearth login`. Anything holding the token file
    /// holds this, so a token never decides for a person.
    Token,
    /// No request: the control plane acting for a person it already has a
    /// decision from, such as a routine firing.
    Internal,
}

/// Who is asking. `User` comes from a verified session; `LocalAdmin` is the
/// `hearth-control` CLI run by root on the control plane host; `System` is
/// the control plane acting on its own (the idle sweep). `System` passes no
/// authorization check: only internal code paths that never take a request
/// use it, and everything it does is audited as `system`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User {
        id: Uuid,
        instance_admin: bool,
        via: Via,
    },
    LocalAdmin,
    System,
}

impl Principal {
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Principal::User { id, .. } => Some(*id),
            Principal::LocalAdmin | Principal::System => None,
        }
    }

    /// Whether this is a bearer token, which may not decide for a person.
    pub fn is_token(&self) -> bool {
        matches!(
            self,
            Principal::User {
                via: Via::Token,
                ..
            }
        )
    }

    /// The session kind the audit chain records; `None` when no session is behind it.
    pub fn session_kind(&self) -> Option<&'static str> {
        match self {
            Principal::User {
                via: Via::Browser { .. },
                ..
            } => Some("web"),
            Principal::User {
                via: Via::Token, ..
            } => Some("cli"),
            _ => None,
        }
    }

    /// Refuse a bearer token. `what` finishes "... needs a browser: ".
    pub fn require_browser(&self, what: &str) -> Result<()> {
        if self.is_token() {
            return Err(Error::BrowserRequired(format!(
                "{what} needs a browser: a CLI token cannot do this. Do it in the console."
            )));
        }
        Ok(())
    }

    /// Refuse a bearer token, and a browser session older than
    /// [`RECENT_SIGN_IN_SECS`]. Raises the bar against a stolen cookie; it
    /// does not stop one used inside the window.
    pub fn require_recent_sign_in(&self, what: &str) -> Result<()> {
        self.require_browser(what)?;
        if let Principal::User {
            via: Via::Browser { session_age_secs },
            ..
        } = self
            && *session_age_secs > RECENT_SIGN_IN_SECS
        {
            return Err(Error::RecentSignInRequired(format!(
                "{what} needs a recent sign-in: sign in again, then retry."
            )));
        }
        Ok(())
    }

    /// The mode a new thread or standing job gets when a token asks: `ask`
    /// unless named, and never `auto`. Other callers keep what they asked for.
    pub fn mode_for_token(&self, requested: Option<String>) -> Result<Option<String>> {
        if !self.is_token() {
            return Ok(requested);
        }
        match requested.as_deref() {
            Some("auto") => Err(Error::BrowserRequired(
                "Auto mode needs a browser: a CLI token cannot do this. Do it in the console."
                    .into(),
            )),
            None => Ok(Some("ask".into())),
            Some(_) => Ok(requested),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(via: Via) -> Principal {
        Principal::User {
            id: Uuid::nil(),
            instance_admin: false,
            via,
        }
    }

    #[test]
    fn only_a_token_is_refused_a_browser_decision() {
        assert!(matches!(
            person(Via::Token).require_browser("this"),
            Err(Error::BrowserRequired(_))
        ));
        let fresh = person(Via::Browser {
            session_age_secs: 0,
        });
        assert!(fresh.require_browser("this").is_ok());
        assert!(person(Via::Internal).require_browser("this").is_ok());
        assert!(Principal::LocalAdmin.require_browser("this").is_ok());
        assert!(Principal::System.require_browser("this").is_ok());
    }

    #[test]
    fn a_recent_sign_in_ends_at_the_limit() {
        let at = |session_age_secs| {
            person(Via::Browser { session_age_secs }).require_recent_sign_in("this")
        };
        assert!(at(RECENT_SIGN_IN_SECS).is_ok());
        assert!(matches!(
            at(RECENT_SIGN_IN_SECS + 1),
            Err(Error::RecentSignInRequired(_))
        ));
        assert!(matches!(
            person(Via::Token).require_recent_sign_in("this"),
            Err(Error::BrowserRequired(_))
        ));
    }

    #[test]
    fn a_token_gets_ask_and_never_auto() {
        let token = person(Via::Token);
        assert_eq!(token.mode_for_token(None).unwrap().as_deref(), Some("ask"));
        assert_eq!(
            token.mode_for_token(Some("ask".into())).unwrap().as_deref(),
            Some("ask")
        );
        assert!(token.mode_for_token(Some("auto".into())).is_err());
        let browser = person(Via::Browser {
            session_age_secs: 0,
        });
        assert_eq!(browser.mode_for_token(None).unwrap(), None);
    }

    #[test]
    fn the_audit_log_can_tell_a_browser_from_a_token() {
        assert_eq!(person(Via::Token).session_kind(), Some("cli"));
        assert_eq!(
            person(Via::Browser {
                session_age_secs: 0
            })
            .session_kind(),
            Some("web")
        );
        assert_eq!(person(Via::Internal).session_kind(), None);
        assert_eq!(Principal::System.session_kind(), None);
    }
}
