//! Retained outcome lookup is evidence, never permission to forward a request.
use super::*;
impl GatewayAccounting {
    /// Read actual retained evidence for this owner's receipt. None means the
    /// attempt has no finalization; it never permits forwarding or revival.
    pub async fn finalization(&self, reservation: &Reservation) -> Result<Option<Finalization>> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        locked_reservation(&*tx, reservation, &self.owner).await?;
        let result = super::finalization(&*tx, reservation.id)
            .await?
            .as_ref()
            .map(result_from_row)
            .transpose()?;
        tx.commit().await?;
        Ok(result)
    }
}
