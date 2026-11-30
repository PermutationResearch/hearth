//! Person-bound ChatGPT plan registration for opt-in comparison routes.
use std::collections::HashMap;
use std::sync::Mutex;

use uuid::Uuid;

use crate::chatgpt_plan_auth::PendingLogin;
use crate::chatgpt_plan_store::PlanStore;
use crate::{Error, Result};

struct Pending {
    person: Uuid,
    login: PendingLogin,
}

/// One configured account slot per person, shared only by the selected routes.
pub struct Plans {
    pub(crate) store: PlanStore,
    pub(crate) slot: Uuid,
    pub(crate) routes: Vec<String>,
    host: Uuid,
    pending: Mutex<HashMap<Uuid, Pending>>,
}

impl Plans {
    pub fn new(store: PlanStore, slot: Uuid, host: Uuid, routes: Vec<String>) -> Result<Self> {
        if routes.is_empty() || routes.iter().any(|s| s.is_empty()) {
            return Err(Error::Invalid(
                "ChatGPT plan needs configured comparison routes".into(),
            ));
        }
        Ok(Self {
            store,
            slot,
            host,
            routes,
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub fn start(&self, person: Uuid, redirect: &str) -> Result<(Uuid, String)> {
        let previous = self.store.registration(person, self.slot)?;
        let (login, url) = PendingLogin::with_previous(self.host, redirect, previous)?;
        let attempt = Uuid::new_v4();
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| Error::Internal("ChatGPT sign-in unavailable".into()))?;
        pending.retain(|_, v| !v.login.expired() && v.person != person);
        pending.insert(attempt, Pending { person, login });
        Ok((attempt, url.to_string()))
    }

    pub fn status(&self, person: Uuid) -> Result<serde_json::Value> {
        if self.store.registration(person, self.slot)?.is_none() {
            return Ok(serde_json::json!({"connected": false, "routes": self.routes}));
        }
        let record = self.store.load(person, self.slot)?;
        Ok(
            serde_json::json!({"connected": !record.refresh_token.is_empty(), "email": record.email, "routes": self.routes}),
        )
    }

    pub async fn disconnect(&self, pool: &deadpool_postgres::Pool, person: Uuid) -> Result<bool> {
        self.store.disconnect(pool, person, self.slot).await
    }

    fn take_login(&self, person: Uuid, attempt: Uuid) -> Result<PendingLogin> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| Error::Internal("ChatGPT sign-in unavailable".into()))?;
        if pending.get(&attempt).is_none_or(|p| p.person != person) {
            return Err(Error::Denied(
                "ChatGPT sign-in belongs to another person or has expired".into(),
            ));
        }
        Ok(pending
            .remove(&attempt)
            .expect("attempt was just checked")
            .login)
    }

    pub async fn finish(
        &self,
        pool: &deadpool_postgres::Pool,
        person: Uuid,
        attempt: Uuid,
        callback: &str,
    ) -> Result<()> {
        let login = self.take_login(person, attempt)?;
        let grant = login.accept(callback)?.exchange().await?;
        self.store.save(pool, person, self.slot, grant).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn another_person_cannot_consume_a_sign_in_attempt() {
        let root = std::env::temp_dir().join(format!("hearth-plan-attempt-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let plans = Plans::new(
            PlanStore::open(&root).unwrap(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            vec!["route".into()],
        )
        .unwrap();
        let person = Uuid::new_v4();
        let (attempt, _) = plans
            .start(person, "http://127.0.0.1:31415/auth/callback")
            .unwrap();
        assert!(plans.take_login(Uuid::new_v4(), attempt).is_err());
        assert!(plans.pending.lock().unwrap().contains_key(&attempt));
        assert!(
            plans
                .take_login(person, attempt)
                .unwrap()
                .accept("bad")
                .is_err()
        );
        assert!(!plans.pending.lock().unwrap().contains_key(&attempt));
        std::fs::remove_dir_all(root).unwrap();
    }
}
