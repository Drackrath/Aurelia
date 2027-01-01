use super::*;
use steam_vent_proto::steammessages_store_steamclient::{
    CStore_GetDiscoveryQueue_Request, CStore_GetDiscoveryQueue_Response,
    CStore_SkipDiscoveryQueueItem_Request, CStore_SkipDiscoveryQueueItem_Response,
};

#[derive(Debug, Clone, Default)]
pub struct DiscoveryQueue {
    pub app_ids: Vec<u32>,
    pub skipped: u32,
    pub exhausted: bool,
}

impl SteamClient {
    pub async fn discovery_queue(&self, country: &str) -> Result<DiscoveryQueue> {
        let connection = self.require_connection()?;
        let mut request = CStore_GetDiscoveryQueue_Request::new();
        request.set_country_code(country.to_string());
        request.set_rebuild_queue_if_stale(true);
        let response: CStore_GetDiscoveryQueue_Response = connection
            .service_method(request)
            .await
            .context("failed calling Store.GetDiscoveryQueue")?;
        Ok(DiscoveryQueue {
            skipped: u32::try_from(response.skipped()).unwrap_or(0),
            exhausted: response.exhausted(),
            app_ids: response.appids,
        })
    }

    pub async fn skip_discovery_queue_item(&self, app_id: u32) -> Result<()> {
        let connection = self.require_connection()?;
        let mut request = CStore_SkipDiscoveryQueueItem_Request::new();
        request.set_appid(app_id);
        let _: CStore_SkipDiscoveryQueueItem_Response = connection
            .service_method(request)
            .await
            .context("failed calling Store.SkipDiscoveryQueueItem")?;
        Ok(())
    }
}
