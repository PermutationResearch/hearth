//! What a client serves: one repository or one organization.

use url::Url;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Organization { org: String },
    Repository { owner: String, repo: String },
}

/// A validated GitHub URL, such as `https://github.com/acme/app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    url: String,
    host: String,
    scope: Scope,
}

impl Target {
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim_matches('/');
        let invalid = |why: &str| Error::Invalid(format!("target {trimmed:?}: {why}"));
        let url = Url::parse(trimmed).map_err(|e| invalid(&e.to_string()))?;
        if !matches!(url.scheme(), "https" | "http") {
            return Err(invalid("must be http or https"));
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid("must have no credentials, query or fragment"));
        }
        let host = url
            .host_str()
            .ok_or_else(|| invalid("has no host"))?
            .to_string();
        let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
        if !parts.iter().all(|p| valid_name(p)) {
            return Err(invalid("must name an organization or a repository"));
        }
        let scope = match parts.as_slice() {
            ["enterprises", _] => return Err(invalid("GitHub Apps cannot serve an enterprise")),
            [org] => Scope::Organization {
                org: (*org).to_string(),
            },
            [owner, repo] => Scope::Repository {
                owner: (*owner).to_string(),
                repo: (*repo).to_string(),
            },
            _ => return Err(invalid("must name an organization or a repository")),
        };
        Ok(Self {
            url: trimmed.to_string(),
            host,
            scope,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The REST API for github.com. Any other host must name its own.
    pub(crate) fn default_api_base(&self) -> Option<Url> {
        let host = self.host.to_ascii_lowercase();
        (host == "github.com" || host == "www.github.com")
            .then(|| Url::parse("https://api.github.com").expect("constant URL"))
    }

    pub(crate) fn registration_token_path(&self) -> String {
        match &self.scope {
            Scope::Organization { org } => {
                format!("/orgs/{org}/actions/runners/registration-token")
            }
            Scope::Repository { owner, repo } => {
                format!("/repos/{owner}/{repo}/actions/runners/registration-token")
            }
        }
    }
}

fn valid_name(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_and_organization_targets_parse() {
        let repo = Target::parse("https://github.com/acme/app/").unwrap();
        assert_eq!(repo.url(), "https://github.com/acme/app");
        assert_eq!(
            repo.registration_token_path(),
            "/repos/acme/app/actions/runners/registration-token"
        );
        let org = Target::parse("https://github.com/acme").unwrap();
        assert_eq!(
            org.registration_token_path(),
            "/orgs/acme/actions/runners/registration-token"
        );
    }

    #[test]
    fn unusable_targets_are_refused() {
        for bad in [
            "https://github.com",
            "https://github.com/a/b/c",
            "https://github.com/enterprises/acme",
            "https://user:pw@github.com/acme/app",
            "https://github.com/acme/app?x=1",
            "ssh://github.com/acme/app",
            "https://github.com/acme/..",
            "not a url",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn only_github_com_has_a_default_api() {
        let api = |t: &str| Target::parse(t).unwrap().default_api_base();
        assert_eq!(
            api("https://GitHub.com/acme/app").unwrap().as_str(),
            "https://api.github.com/"
        );
        assert!(api("https://ghe.example/acme/app").is_none());
    }
}
