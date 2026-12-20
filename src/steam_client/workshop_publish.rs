//! Publishes Workshop items: content, previews, details.
//!
//! Content goes up as a depot build.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use protobuf::{Message, UnknownValueRef};
use sha1::{Digest, Sha1};
use steam_vent::ConnectionTrait;
use steam_vent::connection::Connection;
use steam_vent_proto::steammessages_clientserver_ucm::cmsg_client_ucmupdate_published_file::{
    AdditionalPreview, KeyValueTag,
};
use steam_vent_proto::steammessages_clientserver_ucm::{
    CMsgClientUCMPublishFile, CMsgClientUCMPublishFileResponse, CMsgClientUCMUpdatePublishedFile,
    CMsgClientUCMUpdatePublishedFileResponse,
};
use steam_vent_proto::steammessages_cloud_steamclient::{
    CCloud_BeginHTTPUpload_Request, CCloud_BeginHTTPUpload_Response,
    CCloud_CommitHTTPUpload_Request, CCloud_CommitHTTPUpload_Response,
};
use steam_vent_proto::steammessages_depotbuilder_steamclient::{
    CContentBuilder_FinishDepotUpload_Request, CContentBuilder_FinishDepotUpload_Response,
    CContentBuilder_GetMissingDepotChunks_Request, CContentBuilder_GetMissingDepotChunks_Response,
    CContentBuilder_InitDepotBuild_Request, CContentBuilder_InitDepotBuild_Response,
    CContentBuilder_StartDepotUpload_Request, CContentBuilder_StartDepotUpload_Response,
};
use tokio::task::JoinSet;

use super::SteamClient;
use super::depot_build::{self, BuildKeys, BuiltDepot};

const ERESULT_OK: i32 = 1;
/// Steam names its chunk format; ours.
const METHOD_ZSTD: u64 = 7;
const PARALLEL_UPLOADS: usize = 4;
/// Missing lists come in pages.
const MAX_ROUNDS: usize = 1000;
const ATTEMPTS: u32 = 3;
/// Doubles with each attempt.
const RETRY_DELAY: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 1000 });
const HTTP_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_PREVIEW: u64 = 64 << 20;

/// Fields newer than the known message.
mod init_field {
    pub const METHOD: u32 = 12;
    pub const MANIFEST_HOST: u32 = 15;
    pub const CHUNK_HOST: u32 = 16;
}

/// `EItemUpdateStatus` while publishing.
pub mod stage {
    pub const PREPARING_CONTENT: u32 = 2;
    pub const UPLOADING_CONTENT: u32 = 3;
    pub const UPLOADING_PREVIEW: u32 = 4;
    pub const COMMITTING: u32 = 5;
}

/// `ERemoteStoragePublishedFileVisibility`.
pub const VISIBILITY_PRIVATE: u32 = 2;

/// Where an extra preview comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewSource {
    File(PathBuf),
    /// YouTube or similar ID.
    Id(String),
}

/// One extra preview to set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewChange {
    /// Existing one to replace.
    pub index: Option<u32>,
    /// `EItemPreviewType`, when known.
    pub kind: Option<u32>,
    pub source: PreviewSource,
}

/// Everything one submit may change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemChanges {
    pub id: u64,
    /// `ELanguage` of title and text.
    pub language: Option<i32>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<String>,
    pub note: Option<String>,
    pub visibility: Option<u32>,
    pub tags: Option<Vec<String>>,
    pub admin_tags: bool,
    pub content: Option<PathBuf>,
    pub preview: Option<PathBuf>,
    pub clear_pairs: bool,
    pub removed_pairs: Vec<String>,
    pub pairs: Vec<(String, String)>,
    pub previews: Vec<PreviewChange>,
    pub removed_previews: Vec<u32>,
    pub descriptors: Vec<u32>,
    pub removed_descriptors: Vec<u32>,
    pub branch_min: Option<String>,
    pub branch_max: Option<String>,
}

/// Steam's answer to a submit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Published {
    pub eresult: i32,
    pub needs_agreement: bool,
    /// Zero without new content.
    pub manifest: u64,
}

/// Called with status, bytes done, total.
pub type Progress<'a> = dyn Fn(u32, u64, u64) + Send + Sync + 'a;

/// Names of uploaded preview files.
#[derive(Debug, Default)]
struct Uploaded {
    main: Option<String>,
    /// One per file preview, in order.
    extra: Vec<String>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn update_message(
    app_id: u32,
    changes: &ItemChanges,
    manifest: Option<u64>,
    uploaded: Uploaded,
) -> CMsgClientUCMUpdatePublishedFile {
    let c = changes.clone();
    let mut msg = CMsgClientUCMUpdatePublishedFile::new();
    msg.set_app_id(app_id);
    msg.set_published_file_id(c.id);
    msg.language = c.language;
    msg.change_description = c.note;
    msg.update_title = c.title.is_some().then_some(true);
    msg.title = c.title;
    msg.update_description = c.description.is_some().then_some(true);
    msg.description = c.description;
    msg.update_metadata = c.metadata.is_some().then_some(true);
    msg.metadata = c.metadata;
    msg.update_visibility = c.visibility.is_some().then_some(true);
    msg.visibility = c.visibility.map(u32::cast_signed);
    msg.update_tags = c.tags.is_some().then_some(true);
    msg.tags = c.tags.unwrap_or_default();
    msg.allow_admin_tags = c.admin_tags.then_some(true);
    msg.update_content_manifest = manifest.is_some().then_some(true);
    msg.content_manifest = manifest;
    msg.update_preview_file = uploaded.main.is_some().then_some(true);
    msg.preview_file_name = uploaded.main;
    msg.remove_all_kvtags = c.clear_pairs.then_some(true);
    msg.removed_kvtags = c.removed_pairs;
    msg.kvtags = c
        .pairs
        .into_iter()
        .map(|(key, value)| {
            let mut tag = KeyValueTag::new();
            tag.set_key(key);
            tag.set_value(value);
            tag
        })
        .collect();
    let mut names = uploaded.extra.into_iter();
    for change in c.previews {
        let mut preview = AdditionalPreview::new();
        match change.source {
            PreviewSource::File(path) => {
                preview.set_original_file_name(file_name(&path));
                preview.internal_file_name = names.next();
            }
            PreviewSource::Id(id) => preview.set_videoid(id),
        }
        preview.preview_type = change.kind;
        let index = change.index.and_then(|i| i32::try_from(i).ok());
        preview.set_update_index(index.unwrap_or(-1));
        msg.previews.push(preview);
    }
    let signed = |list: Vec<u32>| list.into_iter().map(u32::cast_signed).collect();
    msg.previews_to_remove = signed(c.removed_previews);
    msg.content_descriptors_to_add = signed(c.descriptors);
    msg.content_descriptors_to_remove = signed(c.removed_descriptors);
    msg.game_branch_min = c.branch_min;
    msg.game_branch_max = c.branch_max;
    msg.set_clear_in_progress(true);
    msg
}

/// What a build needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BuildPlan {
    aes: [u8; 32],
    signing: Vec<u8>,
    chunk_size: usize,
    baseline: u64,
    manifest_host: String,
    chunk_host: String,
}

fn unknown<'a>(msg: &'a impl Message, field: u32) -> Option<UnknownValueRef<'a>> {
    let fields = msg.special_fields().unknown_fields();
    fields.iter().find(|(n, _)| *n == field).map(|(_, v)| v)
}

fn unknown_text(msg: &impl Message, field: u32) -> Option<String> {
    match unknown(msg, field)? {
        UnknownValueRef::LengthDelimited(b) if !b.is_empty() => {
            Some(String::from_utf8_lossy(b).into_owned())
        }
        _ => None,
    }
}

fn plan(init: &CContentBuilder_InitDepotBuild_Response) -> Result<BuildPlan> {
    let aes = init
        .aes_key()
        .try_into()
        .map_err(|_| anyhow!("Steam sent no usable depot key for the upload"))?;
    if let Some(UnknownValueRef::Varint(method)) = unknown(init, init_field::METHOD)
        && method != METHOD_ZSTD
    {
        bail!("Steam asks for chunk format {method}, which is not supported");
    }
    let named = Some(init.url_host().to_owned()).filter(|h| !h.is_empty());
    let manifest = unknown_text(init, init_field::MANIFEST_HOST);
    let chunk = unknown_text(init, init_field::CHUNK_HOST);
    let any = named.or(manifest.clone()).or(chunk.clone());
    let host = |own: Option<String>| {
        own.or(any.clone())
            .context("Steam named no server to upload to")
    };
    Ok(BuildPlan {
        aes,
        signing: init.rsa_key().to_vec(),
        chunk_size: init.chunk_size() as usize,
        baseline: init.baseline_manifestid(),
        manifest_host: host(manifest)?,
        chunk_host: host(chunk)?,
    })
}

/// Hosts come without a scheme.
fn base_url(host: &str) -> String {
    let host = host.trim_end_matches('/');
    if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    }
}

/// Steam's side of a depot upload.
trait UploadService {
    fn init(
        &self,
        app_id: u32,
        item: u64,
    ) -> impl Future<Output = Result<CContentBuilder_InitDepotBuild_Response>> + Send;
    /// Returns the build handle.
    fn start(
        &self,
        app_id: u32,
        item: u64,
        baseline: u64,
        manifest_size: u32,
    ) -> impl Future<Output = Result<u64>> + Send;
    fn missing(
        &self,
        app_id: u32,
        handle: u64,
    ) -> impl Future<Output = Result<CContentBuilder_GetMissingDepotChunks_Response>> + Send;
    /// Returns the manifest ID.
    fn finish(&self, app_id: u32, handle: u64) -> impl Future<Output = Result<u64>> + Send;
}

impl UploadService for Connection {
    async fn init(
        &self,
        app_id: u32,
        item: u64,
    ) -> Result<CContentBuilder_InitDepotBuild_Response> {
        let mut request = CContentBuilder_InitDepotBuild_Request::new();
        request.set_appid(app_id);
        // Workshop depots share the app's ID.
        request.set_depotid(app_id);
        request.set_workshop_itemid(item);
        self.service_method(request)
            .await
            .context("failed calling ContentBuilder.InitDepotBuild")
    }

    async fn start(
        &self,
        app_id: u32,
        item: u64,
        baseline: u64,
        manifest_size: u32,
    ) -> Result<u64> {
        let mut request = CContentBuilder_StartDepotUpload_Request::new();
        request.set_appid(app_id);
        request.set_depotid(app_id);
        request.set_workshop_itemid(item);
        request.set_baseline_manifestid(baseline);
        request.set_manifest_size(manifest_size);
        let response: CContentBuilder_StartDepotUpload_Response = self
            .service_method(request)
            .await
            .context("failed calling ContentBuilder.StartDepotUpload")?;
        Ok(response.depot_build_handle())
    }

    async fn missing(
        &self,
        app_id: u32,
        handle: u64,
    ) -> Result<CContentBuilder_GetMissingDepotChunks_Response> {
        let mut request = CContentBuilder_GetMissingDepotChunks_Request::new();
        request.set_appid(app_id);
        request.set_depot_build_handle(handle);
        self.service_method(request)
            .await
            .context("failed calling ContentBuilder.GetMissingDepotChunks")
    }

    async fn finish(&self, app_id: u32, handle: u64) -> Result<u64> {
        let mut request = CContentBuilder_FinishDepotUpload_Request::new();
        request.set_appid(app_id);
        request.set_depot_build_handle(handle);
        let response: CContentBuilder_FinishDepotUpload_Response = self
            .service_method(request)
            .await
            .context("failed calling ContentBuilder.FinishDepotUpload")?;
        Ok(response.manifestid())
    }
}

/// Sends a body, retrying short failures.
async fn send(request: reqwest::RequestBuilder, body: Vec<u8>, what: &str) -> Result<()> {
    let body = bytes::Bytes::from(body);
    let mut attempt = 1;
    loop {
        let request = request.try_clone().context("request cannot be repeated")?;
        let problem = match request.body(body.clone()).send().await {
            Ok(reply) if reply.status().is_success() => return Ok(()),
            Ok(reply) => {
                let status = reply.status();
                let why: String = reply
                    .text()
                    .await
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect();
                let error = anyhow!("{what}: HTTP {status} {why}");
                if !status.is_server_error() {
                    return Err(error);
                }
                error
            }
            // URLs may carry signatures.
            Err(e) => anyhow!("{what}: {}", e.without_url()),
        };
        if attempt == ATTEMPTS {
            return Err(problem);
        }
        tracing::warn!("{problem:#}, attempt {attempt}");
        tokio::time::sleep(RETRY_DELAY * (1 << attempt)).await;
        attempt += 1;
    }
}

async fn send_chunks(
    http: &reqwest::Client,
    service: &impl UploadService,
    (app_id, handle): (u32, u64),
    host: &str,
    mut built: BuiltDepot,
    progress: &Progress<'_>,
) -> Result<()> {
    let base = base_url(host);
    let (mut done, mut sent) = (0u64, std::collections::HashSet::new());
    for _ in 0..MAX_ROUNDS {
        let missing = service.missing(app_id, handle).await?;
        if missing.missing_chunks.is_empty() {
            return Ok(());
        }
        let total = done + missing.total_missing_bytes();
        let mut uploads = JoinSet::new();
        let mut fresh = false;
        for chunk in &missing.missing_chunks {
            let sha: [u8; 20] = chunk
                .sha()
                .try_into()
                .map_err(|_| anyhow!("Steam named a malformed chunk"))?;
            let stored = *built
                .chunks
                .get(&sha)
                .with_context(|| format!("Steam asks for unknown chunk {}", hex::encode(sha)))?;
            fresh |= sent.insert(sha);
            if uploads.len() == PARALLEL_UPLOADS {
                done += uploads.join_next().await.expect("not empty")??;
                progress(stage::UPLOADING_CONTENT, done, total.max(done));
            }
            let data = built.read(stored)?;
            let name = hex::encode(sha);
            let request = http
                .put(format!("{base}/chunkupload/{name}"))
                .query(&[("appid", app_id), ("depotid", app_id)])
                .query(&[("buildid", handle)])
                .query(&[
                    ("compressed_crc", stored.crc),
                    ("compressed_size", stored.len),
                ])
                .header("Content-Type", "application/octet-stream");
            uploads.spawn(async move {
                let size = data.len() as u64;
                send(request, data, &format!("uploading chunk {name} failed"))
                    .await
                    .map(|()| size)
            });
        }
        while let Some(finished) = uploads.join_next().await {
            done += finished??;
            progress(stage::UPLOADING_CONTENT, done, total.max(done));
        }
        if !fresh {
            bail!("Steam keeps asking for chunks it was sent");
        }
    }
    bail!("Steam asked for chunks too many times")
}

/// Uploads a folder; returns its manifest.
async fn upload_content(
    http: &reqwest::Client,
    service: &impl UploadService,
    app_id: u32,
    item: u64,
    dir: PathBuf,
    spool: PathBuf,
    progress: &Progress<'_>,
) -> Result<u64> {
    progress(stage::PREPARING_CONTENT, 0, 0);
    let plan = plan(&service.init(app_id, item).await?)?;
    let keys = BuildKeys {
        aes: plan.aes,
        signing: plan.signing,
    };
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let now = u32::try_from(now.as_secs()).unwrap_or(0);
    let mut built = tokio::task::spawn_blocking(move || {
        depot_build::build(&dir, &spool, app_id, &keys, plan.chunk_size, now)
    })
    .await
    .context("the content build stopped")??;
    let manifest = std::mem::take(&mut built.manifest);
    let size = u32::try_from(manifest.len()).context("the manifest is too large")?;
    let handle = service.start(app_id, item, plan.baseline, size).await?;
    progress(stage::UPLOADING_CONTENT, 0, 0);
    let request = http
        .post(format!("{}/manifestupload", base_url(&plan.manifest_host)))
        .query(&[("appid", app_id)])
        .query(&[("buildid", handle)])
        .header("Content-Type", "application/octet-stream");
    send(request, manifest, "uploading the manifest failed").await?;
    let build = (app_id, handle);
    send_chunks(http, service, build, &plan.chunk_host, built, progress).await?;
    match service.finish(app_id, handle).await? {
        0 => bail!("Steam finished the upload without a manifest"),
        manifest => Ok(manifest),
    }
}

/// Cloud name that hits no save.
fn preview_name(item: u64, path: &Path, sha: &str) -> String {
    let ext: String = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    let ext = if ext.is_empty() { "img".into() } else { ext };
    format!("workshop_preview_{item}_{}.{ext}", &sha[..12])
}

fn upload_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .http1_only()
        .timeout(HTTP_TIMEOUT)
        .user_agent("Valve/Steam HTTP Client 1.0")
        .build()
        .context("creating the upload client failed")
}

impl SteamClient {
    /// Creates an empty, unfinished item.
    ///
    /// True when the agreement is missing.
    pub async fn create_workshop_item(&self, app_id: u32, file_type: u32) -> Result<(u64, bool)> {
        let connection = self.require_connection()?;
        let mut msg = CMsgClientUCMPublishFile::new();
        msg.set_app_id(app_id);
        msg.set_consumer_app_id(app_id);
        msg.set_workshop_file(true);
        msg.set_file_type(file_type);
        msg.set_visibility(VISIBILITY_PRIVATE.cast_signed());
        msg.set_in_progress(true);
        let reply: CMsgClientUCMPublishFileResponse = connection
            .job(msg)
            .await
            .context("failed creating a Workshop item")?;
        match (reply.eresult(), reply.published_file_id()) {
            (ERESULT_OK, id) if id != 0 && id != u64::MAX => {
                Ok((id, reply.needs_workshop_legal_agreement_acceptance()))
            }
            (eresult, _) => bail!("Steam created no Workshop item (EResult {eresult})"),
        }
    }

    async fn upload_preview(&self, app_id: u32, item: u64, path: &Path) -> Result<String> {
        let connection = self.require_connection()?;
        let shown = path.display();
        let meta = tokio::fs::metadata(path)
            .await
            .with_context(|| format!("reading the preview {shown} failed"))?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PREVIEW {
            bail!("{shown} is not a usable preview file");
        }
        let data = tokio::fs::read(path)
            .await
            .with_context(|| format!("reading the preview {shown} failed"))?;
        let sha = hex::encode(Sha1::digest(&data));
        let name = preview_name(item, path, &sha);
        let mut begin = CCloud_BeginHTTPUpload_Request::new();
        begin.set_appid(app_id);
        begin.set_file_size(u32::try_from(data.len())?);
        begin.set_filename(name.clone());
        begin.set_file_sha(sha.clone());
        begin.set_is_public(true);
        begin.platforms_to_sync.push("all".into());
        let begin: CCloud_BeginHTTPUpload_Response = connection
            .service_method(begin)
            .await
            .context("failed calling Cloud.BeginHTTPUpload")?;
        let scheme = if begin.use_https() { "https" } else { "http" };
        let url = format!("{scheme}://{}{}", begin.url_host(), begin.url_path());
        let mut request = upload_client()?.put(url);
        for header in &begin.request_headers {
            request = request.header(header.name(), header.value());
        }
        let sent = send(request, data, "uploading the preview failed").await;
        // Failed uploads are reported too.
        let mut commit = CCloud_CommitHTTPUpload_Request::new();
        commit.set_transfer_succeeded(sent.is_ok());
        commit.set_appid(app_id);
        commit.set_file_sha(sha);
        commit.set_filename(name.clone());
        let commit: Result<CCloud_CommitHTTPUpload_Response> = connection
            .service_method(commit)
            .await
            .context("failed calling Cloud.CommitHTTPUpload");
        sent?;
        if !commit?.file_committed() {
            bail!("Steam did not keep the preview {shown}");
        }
        Ok(name)
    }

    /// Uploads files, then applies the changes.
    pub async fn publish_workshop_changes(
        &self,
        app_id: u32,
        changes: &ItemChanges,
        progress: &Progress<'_>,
    ) -> Result<Published> {
        let connection = self.require_connection()?;
        let manifest = match &changes.content {
            Some(dir) => {
                let spool = crate::core::config::data_dir()?;
                std::fs::create_dir_all(&spool)?;
                let http = upload_client()?;
                let (dir, id) = (dir.clone(), changes.id);
                let upload = upload_content(&http, connection, app_id, id, dir, spool, progress);
                Some(upload.await?)
            }
            None => None,
        };
        let mut uploaded = Uploaded::default();
        if let Some(path) = &changes.preview {
            progress(stage::UPLOADING_PREVIEW, 0, 0);
            uploaded.main = Some(self.upload_preview(app_id, changes.id, path).await?);
        }
        for change in &changes.previews {
            if let PreviewSource::File(path) = &change.source {
                progress(stage::UPLOADING_PREVIEW, 0, 0);
                let name = self.upload_preview(app_id, changes.id, path).await?;
                uploaded.extra.push(name);
            }
        }
        progress(stage::COMMITTING, 0, 0);
        let reply: CMsgClientUCMUpdatePublishedFileResponse = connection
            .job(update_message(app_id, changes, manifest, uploaded))
            .await
            .context("failed updating the Workshop item")?;
        Ok(Published {
            eresult: reply.eresult(),
            needs_agreement: reply.needs_workshop_legal_agreement_acceptance(),
            manifest: manifest.unwrap_or(0),
        })
    }
}

#[cfg(test)]
mod tests;
