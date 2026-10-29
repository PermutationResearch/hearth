//! Billing operations and authorization for the control plane.
use serde_json::Value;

use super::{Control, Target};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry;
use crate::{Error, Result};

impl<R: HostRpc> Control<R> {
    /// Prices for billing statements (`[billing]`).
    pub fn with_billing(mut self, prices: crate::billing::Prices) -> Self {
        self.prices = prices;
        self
    }

    /// Meter this minute's usage (every instance runs it; a minute counts
    /// once).
    pub async fn meter_usage(&self) -> Result<u64> {
        let client = self.pool.get().await?;
        crate::billing::sample(&*client, self.placement.assumed_disk_gib).await
    }

    /// One team's statement for `month`: team admins and owners, and
    /// instance admins.
    pub async fn team_statement(
        &self,
        who: &Principal,
        slug: &str,
        month: crate::billing::Month,
    ) -> Result<Value> {
        let team = if self
            .require_quietly(who, Action::ManageCapacity, Target::default())
            .await?
        {
            let client = self.pool.get().await?;
            registry::team_by_slug(&*client, slug)
                .await?
                .ok_or_else(|| Error::NotFound(format!("no team {slug}")))?
        } else {
            let team = self.visible_team(who, slug).await?;
            let target = Target {
                team: Some(team.id),
                ..Target::default()
            };
            self.require(who, Action::ViewAudit, target).await?;
            team
        };
        let client = self.pool.get().await?;
        let metered = crate::billing::meter(&*client, team.id, month).await?;
        Ok(crate::billing::statement(
            &team.slug,
            month,
            &metered,
            &self.prices,
        ))
    }

    /// Every team's statement for `month`: instance admins.
    pub async fn statements(
        &self,
        who: &Principal,
        month: crate::billing::Month,
    ) -> Result<Vec<Value>> {
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let teams = client
            .query("SELECT id, slug FROM teams ORDER BY slug", &[])
            .await?;
        let mut out = Vec::new();
        for row in teams {
            let metered = crate::billing::meter(&*client, row.get(0), month).await?;
            out.push(crate::billing::statement(
                row.get(1),
                month,
                &metered,
                &self.prices,
            ));
        }
        Ok(out)
    }
}
