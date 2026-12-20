//! `SteamClient` methods for the Steam Workshop: published-file metadata
//! (`PublishedFile.GetDetails`), collection expansion, subscription enumeration
//! (`PublishedFile.GetUserFiles`) and (un)subscribe.
//!
//! Only metadata + subscription state live here; downloading a Workshop item's
//! content (its SteamPipe depot manifest) is the install pipeline's job.
//!
//! Shares the parent's imports via `use super::*`.
use super::*;

use crate::core::models::{
    WorkshopAppRelation, WorkshopChange, WorkshopComment, WorkshopCommentPage, WorkshopItem,
    WorkshopItemKind, WorkshopItemPage, WorkshopMedia,
};
use steam_vent_proto::enums::ECommentThreadType;
use steam_vent_proto::steammessages_community_steamclient::{
    CCommunity_GetCommentThread_Request, CCommunity_GetCommentThread_Response,
    CCommunity_PostCommentToThread_Request, CCommunity_PostCommentToThread_Response,
};
use steam_vent_proto::steammessages_publishedfile_steamclient::{
    CPublishedFile_AreFilesInSubscriptionList_Request,
    CPublishedFile_AreFilesInSubscriptionList_Response, CPublishedFile_GetAppRelationships_Request,
    CPublishedFile_GetAppRelationships_Response, CPublishedFile_GetChangeHistory_Request,
    CPublishedFile_GetChangeHistory_Response, CPublishedFile_GetDetails_Request,
    CPublishedFile_GetDetails_Response, CPublishedFile_GetUserFiles_Request,
    CPublishedFile_GetUserFiles_Response, CPublishedFile_GetUserVoteSummary_Request,
    CPublishedFile_GetUserVoteSummary_Response, CPublishedFile_QueryFiles_Request,
    CPublishedFile_QueryFiles_Response, CPublishedFile_Subscribe_Request,
    CPublishedFile_Subscribe_Response, CPublishedFile_Unsubscribe_Request,
    CPublishedFile_Unsubscribe_Response, CPublishedFile_Vote_Request, CPublishedFile_Vote_Response,
    PublishedFileDetails,
};

/// Maximum depth `expand_collections` will recurse into nested collections
/// before giving up, as a backstop in addition to the visited-set cycle guard.
const MAX_COLLECTION_DEPTH: usize = 8;

/// `k_EWorkshopFileTypeCollection`.
const FILE_TYPE_COLLECTION: u32 = 2;

/// Expand one frontier; returns the next.
fn expand_frontier(
    frontier: Vec<u64>,
    mut info: HashMap<u64, (WorkshopItemKind, Vec<u64>)>,
    visited: &mut HashSet<u64>,
    seen_leaf: &mut HashSet<u64>,
    result: &mut Vec<u64>,
) -> Vec<u64> {
    let mut next = Vec::new();
    for id in frontier {
        match info.remove(&id) {
            Some((WorkshopItemKind::Collection, children)) => {
                for child in children {
                    if visited.insert(child) {
                        next.push(child);
                    }
                }
            }
            // Items, unknown ids: keep as leaves.
            other => {
                if let Some((_, required)) = other.filter(|(_, c)| !c.is_empty()) {
                    tracing::debug!("workshop item {id} requires {required:?}");
                }
                if seen_leaf.insert(id) {
                    result.push(id);
                }
            }
        }
    }
    next
}

/// Unset result counts as OK.
fn listed_detail_ok(detail: &PublishedFileDetails) -> bool {
    detail.publishedfileid() != 0 && (!detail.has_result() || detail.result() == 1)
}

/// Map a `PublishedFileDetails` (from GetDetails or QueryFiles) into our
/// [`WorkshopItem`]. `fallback_app_id` is used when the detail carries no
/// `consumer_appid` (QueryFiles results sometimes omit it — we know the app we
/// queried). The caller is responsible for skipping non-OK / zero-id details.
fn detail_to_workshop_item(detail: &PublishedFileDetails, fallback_app_id: u32) -> WorkshopItem {
    let children: Vec<u64> = detail
        .children
        .iter()
        .map(|c| c.publishedfileid())
        .filter(|&cid| cid != 0)
        .collect();
    // Item children are required items.
    let kind = if detail.file_type() == FILE_TYPE_COLLECTION {
        WorkshopItemKind::Collection
    } else {
        WorkshopItemKind::Item
    };
    let app_id = match detail.consumer_appid() {
        0 => fallback_app_id,
        a => a,
    };
    WorkshopItem {
        id: detail.publishedfileid(),
        app_id,
        creator: detail.creator(),
        title: detail.title().to_string(),
        hcontent_file: detail.hcontent_file(),
        file_url: detail.file_url().to_string(),
        file_size: detail.file_size(),
        time_created: i64::from(detail.time_created()),
        // proto field is `uint32`; widen to the model's `i64`.
        time_updated: i64::from(detail.time_updated()),
        kind,
        children,
        creator_id: detail.creator().to_string(),
        creator_name: String::new(),
        preview_url: detail.preview_url().to_string(),
        previews: image_previews(detail),
        short_description: detail.short_description().to_string(),
        tags: detail
            .tags
            .iter()
            .map(|t| t.tag().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        subscriptions: detail.subscriptions(),
        lifetime_subscriptions: detail.lifetime_subscriptions(),
        favorited: detail.favorited(),
        views: detail.views(),
        votes_up: detail.vote_data.votes_up(),
        votes_down: detail.vote_data.votes_down(),
        vote_score: detail.vote_data.score(),
        mature: detail.maybe_inappropriate_sex() || detail.maybe_inappropriate_violence(),
    }
}

/// `k_EItemPreviewType_Image`.
const PREVIEW_TYPE_IMAGE: u32 = 0;
/// `k_EItemPreviewType_YouTubeVideo`.
const PREVIEW_TYPE_YOUTUBE: u32 = 1;

/// Subscriptions list; unset subscribes to nothing.
const LIST_SUBSCRIBED: u32 = 1;

/// Favourites list (probed live: 1 is subscriptions).
const LIST_FAVORITED: u32 = 2;

/// Subscribed items per page.
const SUBSCRIBED_PAGE_SIZE: u32 = 100;

/// Stops a list that never ends.
const SUBSCRIBED_PAGES: u32 = 100;

fn subscribe_request(id: u64, app_id: u32) -> CPublishedFile_Subscribe_Request {
    let mut request = CPublishedFile_Subscribe_Request::new();
    request.set_publishedfileid(id);
    request.set_list_type(LIST_SUBSCRIBED);
    request.set_appid(app_id as i32);
    request.set_notify_client(true);
    request
}

fn unsubscribe_request(id: u64, app_id: u32) -> CPublishedFile_Unsubscribe_Request {
    let mut request = CPublishedFile_Unsubscribe_Request::new();
    request.set_publishedfileid(id);
    request.set_list_type(LIST_SUBSCRIBED);
    request.set_appid(app_id as i32);
    request.set_notify_client(true);
    request
}

/// One page of our subscriptions.
fn subscribed_request(
    steam_id: u64,
    app_id: u32,
    page: u32,
) -> CPublishedFile_GetUserFiles_Request {
    let mut request = CPublishedFile_GetUserFiles_Request::new();
    request.set_steamid(steam_id);
    request.set_appid(app_id);
    request.set_type("mysubscriptions".to_string());
    request.set_page(page);
    request.set_numperpage(SUBSCRIBED_PAGE_SIZE);
    request.set_return_vote_data(false);
    request.set_return_kv_tags(false);
    request.set_return_short_description(false);
    request
}

/// Collects new ids; false ends it.
fn add_subscribed_page(
    ids: &mut Vec<u64>,
    response: &CPublishedFile_GetUserFiles_Response,
) -> bool {
    let before = ids.len();
    for id in response
        .publishedfiledetails
        .iter()
        .map(|d| d.publishedfileid())
    {
        if id != 0 && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.len() > before && ids.len() < response.total() as usize
}

/// Main preview, then images and videos.
fn detail_media(detail: &PublishedFileDetails) -> Vec<WorkshopMedia> {
    let mut media = Vec::new();
    if !detail.preview_url().is_empty() {
        media.push(WorkshopMedia {
            kind: "image".into(),
            url: detail.preview_url().to_string(),
            youtube_id: String::new(),
        });
    }
    let mut previews: Vec<_> = detail.previews.iter().collect();
    previews.sort_by_key(|p| p.sortorder());
    for p in previews {
        match p.preview_type() {
            PREVIEW_TYPE_IMAGE if !p.url().is_empty() => media.push(WorkshopMedia {
                kind: "image".into(),
                url: p.url().to_string(),
                youtube_id: String::new(),
            }),
            PREVIEW_TYPE_YOUTUBE if !p.youtubevideoid().is_empty() => media.push(WorkshopMedia {
                kind: "video".into(),
                url: String::new(),
                youtube_id: p.youtubevideoid().to_string(),
            }),
            _ => {}
        }
    }
    media
}

/// Extra preview images, in Steam's order.
fn image_previews(detail: &PublishedFileDetails) -> Vec<String> {
    let mut previews: Vec<_> = detail
        .previews
        .iter()
        .filter(|p| p.preview_type() == PREVIEW_TYPE_IMAGE && !p.url().is_empty())
        .collect();
    previews.sort_by_key(|p| p.sortorder());
    previews.into_iter().map(|p| p.url().to_string()).collect()
}

impl SteamClient {
    /// Fill `creator_name` in one batched lookup. Best effort.
    pub async fn resolve_workshop_creators(&self, items: &mut [WorkshopItem]) {
        let mut ids: Vec<u64> = items
            .iter()
            .map(|i| i.creator)
            .filter(|&c| c != 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return;
        }
        match self.persona_summaries(&ids).await {
            Ok(people) => {
                for item in items.iter_mut() {
                    if let Some(p) = people.get(&item.creator) {
                        item.creator_name = p.name.clone();
                    }
                }
            }
            Err(e) => tracing::debug!("resolving Workshop creators failed: {e}"),
        }
    }

    /// One item with full BBCode description.
    async fn fetch_full_detail(&self, id: u64) -> Result<PublishedFileDetails> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetDetails_Request::new();
        request.publishedfileids = vec![id];
        request.set_includechildren(true);
        request.set_includetags(true);
        request.set_includeadditionalpreviews(true);
        request.set_includevotes(true);
        let response: CPublishedFile_GetDetails_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetDetails")?;
        response
            .publishedfiledetails
            .into_iter()
            .find(|d| d.result() == 1 && d.publishedfileid() == id)
            .with_context(|| format!("Workshop item {id} not found or not visible"))
    }

    /// Change notes, newest first.
    pub async fn workshop_change_history(
        &self,
        id: u64,
        start: u32,
        count: u32,
    ) -> Result<(Vec<WorkshopChange>, u32)> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetChangeHistory_Request::new();
        request.set_publishedfileid(id);
        request.set_startindex(start);
        request.set_count(count.clamp(1, 100));
        let response: CPublishedFile_GetChangeHistory_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed fetching change notes for Workshop item {id}"))?;
        let changes = response
            .changes
            .iter()
            .map(|c| WorkshopChange {
                timestamp: i64::from(c.timestamp()),
                description: c.change_description().to_string(),
            })
            .collect();
        Ok((changes, response.total()))
    }

    /// Our vote: `Some(true)` up, `Some(false)` down.
    pub async fn workshop_user_vote(&self, id: u64) -> Result<Option<bool>> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetUserVoteSummary_Request::new();
        request.publishedfileids = vec![id];
        let response: CPublishedFile_GetUserVoteSummary_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetUserVoteSummary")?;
        Ok(response
            .summaries
            .iter()
            .find(|v| v.publishedfileid() == id)
            .and_then(|v| {
                if v.vote_for() {
                    Some(true)
                } else if v.vote_against() {
                    Some(false)
                } else {
                    None
                }
            }))
    }

    /// Apps/DLC the item is tied to.
    pub async fn workshop_app_relationships(&self, id: u64) -> Result<Vec<WorkshopAppRelation>> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetAppRelationships_Request::new();
        request.set_publishedfileid(id);
        let response: CPublishedFile_GetAppRelationships_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetAppRelationships")?;
        Ok(response
            .app_relationships
            .iter()
            .map(|r| WorkshopAppRelation {
                app_id: r.appid(),
                relationship: r.relationship(),
            })
            .collect())
    }

    /// Our favourited items for `app_id`.
    pub async fn favorite_workshop_items(&self, app_id: u32) -> Result<Vec<WorkshopItem>> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetUserFiles_Request::new();
        request.set_steamid(u64::from(connection.steam_id()));
        request.set_appid(app_id);
        request.set_type("myfavorites".to_string());
        request.set_numperpage(100);
        request.set_return_previews(true);
        request.set_return_tags(true);
        request.set_return_vote_data(true);
        request.set_return_short_description(true);
        request.set_strip_description_bbcode(true);
        let response: CPublishedFile_GetUserFiles_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetUserFiles")?;
        Ok(response
            .publishedfiledetails
            .iter()
            .filter(|d| d.publishedfileid() != 0)
            .map(|d| detail_to_workshop_item(d, app_id))
            .collect())
    }

    /// One page of a user's published files.
    pub async fn user_workshop_files(
        &self,
        steam_id: u64,
        app_id: u32,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<WorkshopItem>, u32)> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_GetUserFiles_Request::new();
        request.set_steamid(steam_id);
        request.set_appid(app_id);
        request.set_type("myfiles".to_string());
        request.set_page(page.max(1));
        request.set_numperpage(per_page.clamp(1, 100));
        request.set_return_previews(true);
        request.set_return_tags(true);
        request.set_return_vote_data(true);
        request.set_return_children(true);
        request.set_return_short_description(true);
        request.set_strip_description_bbcode(true);
        let response: CPublishedFile_GetUserFiles_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetUserFiles")?;
        let items = response
            .publishedfiledetails
            .iter()
            .filter(|d| listed_detail_ok(d))
            .map(|d| detail_to_workshop_item(d, app_id))
            .collect();
        Ok((items, response.total()))
    }

    /// Whether the item is in our favourites.
    pub async fn is_workshop_favorite(&self, id: u64, app_id: u32) -> Result<bool> {
        let connection = self.require_connection()?;
        let mut request = CPublishedFile_AreFilesInSubscriptionList_Request::new();
        request.set_appid(app_id);
        request.publishedfileids = vec![id];
        request.set_listtype(LIST_FAVORITED);
        let response: CPublishedFile_AreFilesInSubscriptionList_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.AreFilesInSubscriptionList")?;
        Ok(response
            .files
            .iter()
            .any(|f| f.publishedfileid() == id && f.inlist()))
    }

    /// Add to or remove from favourites.
    pub async fn set_workshop_favorite(&self, id: u64, app_id: u32, favorite: bool) -> Result<()> {
        let connection = self.require_connection()?;
        if favorite {
            let mut request = CPublishedFile_Subscribe_Request::new();
            request.set_publishedfileid(id);
            request.set_appid(app_id as i32);
            request.set_list_type(LIST_FAVORITED);
            let _: CPublishedFile_Subscribe_Response = connection
                .service_method(request)
                .await
                .with_context(|| format!("failed favouriting Workshop item {id}"))?;
        } else {
            let mut request = CPublishedFile_Unsubscribe_Request::new();
            request.set_publishedfileid(id);
            request.set_appid(app_id as i32);
            request.set_list_type(LIST_FAVORITED);
            let _: CPublishedFile_Unsubscribe_Response =
                connection
                    .service_method(request)
                    .await
                    .with_context(|| format!("failed unfavouriting Workshop item {id}"))?;
        }
        Ok(())
    }

    /// Everything for an item's detail page. Extras are best effort.
    pub async fn workshop_item_page(&self, id: u64) -> Result<WorkshopItemPage> {
        let detail = self.fetch_full_detail(id).await?;
        let mut item = detail_to_workshop_item(&detail, 0);
        let media = detail_media(&detail);
        let description = detail.file_description().to_string();
        let comments_total = detail.num_comments_public();

        // Item children = requirements, collection children = members
        let children = if item.children.is_empty() {
            Vec::new()
        } else {
            let mut fetched = Vec::with_capacity(item.children.len());
            for chunk in item.children.chunks(100) {
                match self.fetch_published_file_details(chunk).await {
                    Ok(mut part) => fetched.append(&mut part),
                    Err(e) => tracing::debug!("child details failed: {e}"),
                }
            }
            fetched
        };
        let mut everyone = vec![item.clone()];
        everyone.extend(children);
        self.resolve_workshop_creators(&mut everyone).await;
        item = everyone.remove(0);
        let (required_items, collection_items) = if item.kind == WorkshopItemKind::Collection {
            (Vec::new(), everyone)
        } else {
            (everyone, Vec::new())
        };

        let user_vote = self
            .workshop_user_vote(id)
            .await
            .unwrap_or_else(|e| {
                tracing::debug!("vote summary failed: {e}");
                None
            })
            .map(|up| if up { "up" } else { "down" }.to_string());
        let favorited = self
            .is_workshop_favorite(id, item.app_id)
            .await
            .unwrap_or_else(|e| {
                tracing::debug!("favourite check failed: {e}");
                false
            });
        let (changes, changes_total) = self
            .workshop_change_history(id, 0, 20)
            .await
            .unwrap_or_else(|e| {
                tracing::debug!("change history failed: {e}");
                (Vec::new(), 0)
            });
        let app_relationships = self
            .workshop_app_relationships(id)
            .await
            .unwrap_or_else(|e| {
                tracing::debug!("app relationships failed: {e}");
                Vec::new()
            });

        Ok(WorkshopItemPage {
            item,
            description,
            media,
            required_items,
            collection_items,
            app_relationships,
            user_vote,
            favorited,
            changes,
            changes_total,
            comments_total,
        })
    }

    /// Fetch metadata for a batch of Workshop published files in a single
    /// `PublishedFile.GetDetails` call. Ids that the service returns no data for
    /// (deleted/private/invalid) are skipped with a warning rather than failing
    /// the whole batch.
    pub async fn fetch_published_file_details(&self, ids: &[u64]) -> Result<Vec<WorkshopItem>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let connection = self.require_connection()?;

        let mut request = CPublishedFile_GetDetails_Request::new();
        // `publishedfileids` is a `repeated fixed64` → a plain `Vec<u64>`.
        request.publishedfileids = ids.to_vec();
        // We need collection membership to classify/expand collections.
        request.set_includechildren(true);
        // Art, tags and stats for front-ends.
        request.set_includetags(true);
        request.set_includeadditionalpreviews(true);
        request.set_includevotes(true);
        request.set_short_description(true);
        request.set_strip_description_bbcode(true);

        let response: CPublishedFile_GetDetails_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.GetDetails")?;

        let mut out = Vec::with_capacity(response.publishedfiledetails.len());
        for detail in &response.publishedfiledetails {
            // `result` is an EResult; 1 == OK. A non-OK result (or a zeroed
            // publishedfileid) means Steam had nothing for that id.
            let id = detail.publishedfileid();
            if detail.result() != 1 || id == 0 {
                tracing::warn!(
                    "PublishedFile.GetDetails returned no usable data for id {id} (result {})",
                    detail.result()
                );
                continue;
            }
            out.push(detail_to_workshop_item(detail, 0));
        }

        Ok(out)
    }

    /// Browse/search a game's Workshop via `PublishedFile.QueryFiles`. Returns one
    /// page of results plus the total match count and a `next_cursor` for paging.
    ///
    /// - `query_type` is an `EPublishedFileQueryType` (e.g. 3 = RankedByTrend,
    ///   0 = RankedByVote, 1 = RankedByPublicationDate, 9 = TotalUniqueSubscriptions,
    ///   12 = RankedByTextSearch, 21 = RankedByLastUpdatedDate).
    /// - `cursor` is `"*"` for the first page, or a previous page's `next_cursor`.
    /// - `numperpage` is clamped to Steam's 1..=100 range.
    pub async fn query_workshop_files(
        &self,
        app_id: u32,
        search_text: Option<&str>,
        query_type: u32,
        cursor: &str,
        numperpage: u32,
        required_tags: &[String],
    ) -> Result<crate::core::models::WorkshopQueryPage> {
        let connection = self.require_connection()?;

        let mut request = CPublishedFile_QueryFiles_Request::new();
        request.set_appid(app_id);
        request.set_query_type(query_type);
        request.set_cursor(cursor.to_string());
        request.set_numperpage(numperpage.clamp(1, 100));
        if let Some(text) = search_text.filter(|t| !t.is_empty()) {
            request.set_search_text(text.to_string());
        }
        if !required_tags.is_empty() {
            request.requiredtags = required_tags.to_vec();
        }
        // Ask for full per-item details (title/size/manifest/consumer app) and
        // collection children so results map to complete `WorkshopItem`s.
        request.set_return_details(true);
        request.set_return_children(true);
        request.set_return_previews(true);
        request.set_return_tags(true);
        request.set_return_vote_data(true);
        request.set_return_short_description(true);
        request.set_strip_description_bbcode(true);

        let response: CPublishedFile_QueryFiles_Response = connection
            .service_method(request)
            .await
            .context("failed calling PublishedFile.QueryFiles")?;

        let items: Vec<WorkshopItem> = response
            .publishedfiledetails
            .iter()
            // Hidden/deleted files come back non-OK
            .filter(|d| listed_detail_ok(d))
            .map(|d| detail_to_workshop_item(d, app_id))
            .collect();

        Ok(crate::core::models::WorkshopQueryPage {
            items,
            total: response.total(),
            next_cursor: response.next_cursor().to_string(),
        })
    }

    /// Resolve `ids` to a flat, de-duplicated, first-seen-ordered list of leaf
    /// (non-collection) item ids, recursing into nested collections. Plain item
    /// ids pass through unchanged. Cycles are broken with a visited set and
    /// recursion is capped at `MAX_COLLECTION_DEPTH`.
    pub async fn expand_collections(&self, ids: &[u64]) -> Result<Vec<u64>> {
        let mut result: Vec<u64> = Vec::new();
        let mut seen_leaf: HashSet<u64> = HashSet::new();
        // Ids whose details we've already resolved/queued, to avoid re-fetching
        // and to break collection cycles.
        let mut visited: HashSet<u64> = HashSet::new();

        // Work queue of (id, depth). We resolve a whole frontier per depth level
        // in one batched GetDetails call.
        let mut frontier: Vec<u64> = Vec::new();
        for &id in ids {
            if visited.insert(id) {
                frontier.push(id);
            }
        }

        let mut depth = 0usize;
        while !frontier.is_empty() {
            if depth > MAX_COLLECTION_DEPTH {
                tracing::warn!(
                    "expand_collections hit max depth {MAX_COLLECTION_DEPTH}; {} ids left unexpanded, treating as leaves",
                    frontier.len()
                );
                for id in frontier.drain(..) {
                    if seen_leaf.insert(id) {
                        result.push(id);
                    }
                }
                break;
            }

            let details = self.fetch_published_file_details(&frontier).await?;
            // Map id -> kind/children for this frontier so we preserve the
            // first-seen order of `frontier` rather than the response order.
            let info: HashMap<u64, (WorkshopItemKind, Vec<u64>)> = details
                .into_iter()
                .map(|d| (d.id, (d.kind, d.children)))
                .collect();
            let current = std::mem::take(&mut frontier);
            frontier = expand_frontier(current, info, &mut visited, &mut seen_leaf, &mut result);

            depth += 1;
        }

        Ok(result)
    }

    /// The logged-in user's subscribed Workshop items for `app_id`.
    ///
    /// The UCM enumerate message answers with an empty list.
    pub async fn fetch_subscribed_items(&self, app_id: u32) -> Result<Vec<u64>> {
        let connection = self.require_connection()?;
        let mut ids: Vec<u64> = Vec::new();
        for page in 1..=SUBSCRIBED_PAGES {
            let request = subscribed_request(u64::from(connection.steam_id()), app_id, page);
            let response: CPublishedFile_GetUserFiles_Response = connection
                .service_method(request)
                .await
                .context("failed listing subscribed Workshop items")?;
            if !add_subscribed_page(&mut ids, &response) {
                break;
            }
        }
        tracing::debug!(
            "user has {} subscribed Workshop items for app {app_id}",
            ids.len()
        );
        Ok(ids)
    }

    /// Subscribe the logged-in user to a Workshop item.
    pub async fn subscribe_published_file(&self, id: u64, app_id: u32) -> Result<()> {
        let connection = self.require_connection()?;

        let request = subscribe_request(id, app_id);

        let _response: CPublishedFile_Subscribe_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed subscribing to Workshop item {id}"))?;

        tracing::info!("subscribed to Workshop item {id} (app {app_id})");
        Ok(())
    }

    /// Unsubscribe the logged-in user from a Workshop item.
    pub async fn unsubscribe_published_file(&self, id: u64, app_id: u32) -> Result<()> {
        let connection = self.require_connection()?;

        let request = unsubscribe_request(id, app_id);

        let _response: CPublishedFile_Unsubscribe_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed unsubscribing from Workshop item {id}"))?;

        tracing::info!("unsubscribed from Workshop item {id} (app {app_id})");
        Ok(())
    }

    /// Rate a Workshop item — `up` for thumbs-up, `false` for thumbs-down
    /// (`PublishedFile.Vote`).
    pub async fn vote_workshop_item(&self, id: u64, up: bool) -> Result<()> {
        let connection = self.require_connection()?;

        let mut request = CPublishedFile_Vote_Request::new();
        request.set_publishedfileid(id);
        request.set_vote_up(up);

        let _response: CPublishedFile_Vote_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed voting on Workshop item {id}"))?;

        tracing::info!(
            "voted {} on Workshop item {id}",
            if up { "up" } else { "down" }
        );
        Ok(())
    }

    /// Resolve the SteamID64 of a published file's creator — needed to address its
    /// comment thread (the thread is keyed by owner steamid + publishedfileid).
    async fn workshop_item_creator(&self, id: u64) -> Result<u64> {
        let items = self.fetch_published_file_details(&[id]).await?;
        let creator = items
            .first()
            .map(|i| i.creator)
            .filter(|&c| c != 0)
            .with_context(|| format!("could not resolve the creator of Workshop item {id}"))?;
        Ok(creator)
    }

    /// Read a page of comments on a Workshop item's public comment thread
    /// (`Community.GetCommentThread`), newest first, with author names.
    pub async fn workshop_comments(
        &self,
        id: u64,
        start: i32,
        count: i32,
    ) -> Result<WorkshopCommentPage> {
        let connection = self.require_connection()?;
        let owner = self.workshop_item_creator(id).await?;

        let mut request = CCommunity_GetCommentThread_Request::new();
        request.set_steamid(owner);
        request
            .set_comment_thread_type(ECommentThreadType::k_ECommentThreadTypePublishedFile_Public);
        request.set_gidfeature(id);
        request.set_start(start.max(0));
        request.set_count(count.clamp(1, 100));

        let response: CCommunity_GetCommentThread_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed fetching comments for Workshop item {id}"))?;

        let mut comments: Vec<WorkshopComment> = response
            .comments
            .iter()
            .filter(|c| !c.deleted() && !c.hidden())
            .map(|c| WorkshopComment {
                id: c.gidcomment(),
                author: c.steamid(),
                author_id: c.steamid().to_string(),
                author_name: String::new(),
                author_avatar: String::new(),
                timestamp: i64::from(c.timestamp()),
                text: c.text().to_string(),
                upvotes: c.upvotes(),
            })
            .collect();

        let mut ids: Vec<u64> = comments.iter().map(|c| c.author).collect();
        ids.sort_unstable();
        ids.dedup();
        match self.persona_summaries(&ids).await {
            Ok(people) => {
                for c in &mut comments {
                    if let Some(p) = people.get(&c.author) {
                        c.author_name = p.name.clone();
                        c.author_avatar = p.avatar_url.clone().unwrap_or_default();
                    }
                }
            }
            Err(e) => tracing::debug!("resolving comment authors failed: {e}"),
        }

        Ok(WorkshopCommentPage {
            comments,
            total: response.total_count(),
            can_post: response.can_post(),
        })
    }

    /// Post a comment to a Workshop item's public comment thread
    /// (`Community.PostCommentToThread`). Returns the new comment's `gidcomment`.
    pub async fn post_workshop_comment(&self, id: u64, text: &str) -> Result<u64> {
        let connection = self.require_connection()?;
        let owner = self.workshop_item_creator(id).await?;

        let mut request = CCommunity_PostCommentToThread_Request::new();
        request.set_steamid(owner);
        request
            .set_comment_thread_type(ECommentThreadType::k_ECommentThreadTypePublishedFile_Public);
        request.set_gidfeature(id);
        request.set_text(text.to_string());

        let response: CCommunity_PostCommentToThread_Response = connection
            .service_method(request)
            .await
            .with_context(|| format!("failed posting a comment to Workshop item {id}"))?;

        let gid = response.gidcomment();
        tracing::info!("posted comment {gid} to Workshop item {id}");
        Ok(gid)
    }

    /// Download a Workshop item's content into
    /// `steamapps/workshop/content/<appid>/<id>/` and register it in
    /// `appworkshop_<appid>.acf`. Returns a progress receiver, mirroring
    /// `install_game` so the CLI can drive it with the same `drive_progress`.
    ///
    /// v1 supports SteamPipe items only (those with a non-zero `hcontent_file`);
    /// legacy `file_url` UGC returns an error. Workshop content is served on the
    /// app's workshop depot, whose id equals the consumer app id.
    pub async fn install_workshop_item(
        &self,
        item: &WorkshopItem,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        if item.hcontent_file == 0 {
            bail!(
                "Workshop item {} has no SteamPipe content (legacy file_url UGC is not yet supported)",
                item.id
            );
        }

        let cfg = load_launcher_config().await?;
        let library_root = PathBuf::from(&cfg.steam_library_path);
        let app_id = item.app_id;
        let depot_id = app_id; // workshop content lives on the app's workshop depot
        let manifest_id = item.hcontent_file;
        let published_file_id = item.id;
        let time_updated = item.time_updated;
        let title = item.title.clone();

        let dest = super::workshop_manifest::workshop_content_dir(
            &library_root,
            app_id,
            published_file_id,
        );
        std::fs::create_dir_all(&dest)
            .with_context(|| format!("failed creating {}", dest.display()))?;
        let manifest_path = super::workshop_manifest::workshop_manifest_path(&library_root, app_id);

        let (tx, rx) = tokio::sync::mpsc::channel(128);
        let client = self.clone();

        tokio::spawn(async move {
            emit_queued(&tx, "").await;

            if let Ok(mut state) = shared_state.write() {
                state.begin(
                    app_id,
                    format!("Workshop item {published_file_id} ({title})"),
                    0,
                    format!("Downloading Workshop item {published_file_id} ..."),
                );
            }

            // Forward the live byte counters the download updates into progress
            // messages, on a timer — same pattern as `install_game`.
            let ticker = spawn_progress_reporter(
                tx.clone(),
                shared_state.clone(),
                DownloadProgressState::Downloading,
            );

            let outcome = client
                .download_depot_to(app_id, depot_id, manifest_id, &dest, shared_state.clone())
                .await;

            // Stop the ticker before emitting the terminal message.
            if let Ok(mut state) = shared_state.write() {
                state.is_downloading = false;
            }
            let _ = ticker.await;

            match outcome {
                Ok(size) => {
                    let record = super::workshop_manifest::InstalledWorkshopItem {
                        published_file_id,
                        manifest_id,
                        size,
                        time_updated,
                    };
                    if let Err(e) = super::workshop_manifest::upsert_installed_item(
                        &manifest_path,
                        app_id,
                        record,
                    ) {
                        emit_failed_err(
                            &tx,
                            "content downloaded but failed updating workshop manifest",
                            &e,
                        )
                        .await;
                        return;
                    }
                    emit_completed(&tx, "").await;
                }
                Err(e) => {
                    let context = format!("failed downloading Workshop item {published_file_id}");
                    emit_failed_err(&tx, &context, &e).await;
                }
            }
        });

        Ok(rx)
    }

    /// Read the installed Workshop items recorded in `appworkshop_<appid>.acf`.
    /// Purely local — no network, no session required.
    pub async fn read_installed_workshop(
        &self,
        app_id: u32,
    ) -> Result<Vec<crate::core::models::WorkshopInstalledInfo>> {
        let cfg = load_launcher_config().await?;
        let library_root = PathBuf::from(&cfg.steam_library_path);
        let path = super::workshop_manifest::workshop_manifest_path(&library_root, app_id);
        let items = super::workshop_manifest::read_workshop_manifest(&path)?;
        Ok(items
            .into_iter()
            .map(|i| crate::core::models::WorkshopInstalledInfo {
                id: i.published_file_id,
                manifest_id: i.manifest_id,
                size: i.size,
                time_updated: i.time_updated,
            })
            .collect())
    }

    /// Remove an installed Workshop item's content directory and its entry in
    /// `appworkshop_<appid>.acf`. Succeeds quietly if nothing is installed.
    pub async fn uninstall_workshop_item(&self, published_file_id: u64, app_id: u32) -> Result<()> {
        let cfg = load_launcher_config().await?;
        let library_root = PathBuf::from(&cfg.steam_library_path);
        let dir = super::workshop_manifest::workshop_content_dir(
            &library_root,
            app_id,
            published_file_id,
        );
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("failed removing {}", dir.display()))?;
        }
        let path = super::workshop_manifest::workshop_manifest_path(&library_root, app_id);
        super::workshop_manifest::remove_installed_item(&path, app_id, published_file_id)?;
        tracing::info!("uninstalled Workshop item {published_file_id} (app {app_id})");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
