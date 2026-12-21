//! `SteamClient` methods: lifecycle, connection, auth, login, account.
//!
//! Shares the parent's imports via `use super::*`.
use super::*;
use crate::core::error::{ErrorKind, TypedError};
use steam_vent_proto::steammessages_clientserver_friends::CMsgClientPersonaState;
use tokio_stream::StreamExt;

/// Receives the confirmation methods Steam allows for a password login.
pub type ConfirmationHook = Arc<dyn Fn(&[ConfirmationPrompt]) + Send + Sync>;

/// Reports Steam's allowed confirmation methods, then defers to `inner`.
struct ReportingHandler<H> {
    inner: H,
    hook: Option<ConfirmationHook>,
}

impl<H: AuthConfirmationHandler + Send> AuthConfirmationHandler for ReportingHandler<H> {
    fn handle_confirmation<'this>(
        &'this mut self,
        allowed_confirmations: &[ConfirmationMethod],
    ) -> Box<dyn std::future::Future<Output = Option<ConfirmationAction>> + Send + 'this> {
        if let Some(hook) = &self.hook {
            let prompts: Vec<_> = allowed_confirmations.iter().map(map_confirmation).collect();
            hook(&prompts);
        }
        self.inner.handle_confirmation(allowed_confirmations)
    }
}

/// One input line; `None` at EOF.
pub type CodeReader =
    std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Option<String>>> + Send>>;

/// Run `work`; feed one line in.
pub(crate) async fn feed_code_while<F: std::future::Future>(
    work: F,
    read_code: CodeReader,
    mut writer: tokio::io::DuplexStream,
) -> F::Output {
    tokio::pin!(work);
    // Same task keeps task-locals.
    let feed = async move {
        if let Ok(Some(line)) = read_code.await {
            let _ = writer
                .write_all(format!("{}\n", line.trim()).as_bytes())
                .await;
        }
        // EOF/drop ends the reader.
    };
    tokio::select! {
        out = &mut work => out,
        () = feed => work.await,
    }
}

impl SteamClient {
    pub fn new() -> Result<Self> {
        Ok(Self {
            connection: None,
            state: LoginState::Connected,
            connected_at: None,
            active_cm: None,
            server_list: None,
            pending_confirmations: Vec::new(),
            confirmation_hook: None,
            restore_error: None,
            steam_files: Default::default(),
            device_name: default_device_name(),
        })
    }

    /// Build a client that **reuses an already-authenticated [`Connection`]** — no
    /// CM connect, no logon. This is how the daemon serves commands: it holds one
    /// live session and hands each request a cheap clone-backed client over the same
    /// connection (steam-vent multiplexes jobs and keeps the session alive), so the
    /// per-invocation re-logon that triggers Steam's rate limits never happens.
    pub fn from_shared(connection: Connection) -> Self {
        Self {
            connection: Some(connection),
            state: LoginState::Complete,
            connected_at: Some(Instant::now()),
            active_cm: None,
            server_list: None,
            pending_confirmations: Vec::new(),
            confirmation_hook: None,
            restore_error: None,
            steam_files: Default::default(),
            device_name: default_device_name(),
        }
    }

    /// Report the confirmation methods Steam allows during later password logins.
    pub fn set_confirmation_hook(&mut self, hook: ConfirmationHook) {
        self.confirmation_hook = Some(hook);
    }

    /// Device name Steam shows for sign-ins.
    ///
    /// Blank names keep the default.
    pub fn set_device_name(&mut self, name: &str) {
        if let Some(name) = sanitize_device_name(name) {
            self.device_name = name;
        }
    }

    /// Name the next login sends.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn is_authenticated(&self) -> bool {
        self.connection.is_some()
    }

    /// Remember why a restore failed, for typed reporting.
    pub fn set_restore_error(&mut self, err: anyhow::Error) {
        self.restore_error = Some(Arc::new(err));
    }

    pub fn restore_error(&self) -> Option<&anyhow::Error> {
        self.restore_error.as_deref()
    }

    pub fn is_offline(&self) -> bool {
        self.state == LoginState::Offline
    }

    pub fn connection(&self) -> Option<&Connection> {
        self.connection.as_ref()
    }

    /// Lightweight round-trip that confirms the shared connection is *actually*
    /// alive. steam-vent keeps a [`Connection`] usable in its API even after the
    /// underlying socket dies (its heartbeat task only logs send failures and never
    /// tears the connection down), so a dropped session is invisible until a real
    /// request fails. The daemon's liveness loop calls this to surface that
    /// proactively. Uses `GetFamilyGroupForUser` — a single cheap service method —
    /// bounded by an explicit timeout so a dead socket is detected promptly.
    pub async fn probe_alive(&self) -> Result<()> {
        let connection = self.require_connection()?;
        let mut req = CFamilyGroups_GetFamilyGroupForUser_Request::new();
        req.set_steamid(u64::from(connection.steam_id()));
        let _: CFamilyGroups_GetFamilyGroupForUser_Response =
            tokio::time::timeout(PROBE_TIMEOUT, connection.service_method(req))
                .await
                .context("liveness probe timed out")?
                .context("liveness probe failed")?;
        Ok(())
    }

    /// Build a Steam Cloud client over the current connection (for save sync).
    pub fn cloud_client(&self) -> Result<crate::library::cloud_sync::CloudClient> {
        let connection = self.require_connection_owned()?;
        Ok(crate::library::cloud_sync::CloudClient::new(connection))
    }

    /// SteamID64 of the logged-in account, if connected.
    pub fn steam_id(&self) -> Option<u64> {
        self.connection
            .as_ref()
            .map(|connection| u64::from(connection.steam_id()))
    }

    /// Download region Steam assigned at login.
    pub fn cell_id(&self) -> Option<u32> {
        self.connection
            .as_ref()
            .map(|connection| connection.cell_id())
            .filter(|&cell| cell != 0)
    }

    /// Revoke a refresh token at Steam.
    pub async fn revoke_refresh_token(&mut self, token: &str) -> Result<()> {
        use steam_vent_proto::steammessages_auth_steamclient::{
            CAuthentication_Token_Revoke_Request, CAuthentication_Token_Revoke_Response,
            EAuthTokenRevokeAction,
        };
        let mut request = CAuthentication_Token_Revoke_Request::new();
        request.set_token(token.to_string());
        request.set_revoke_action(EAuthTokenRevokeAction::k_EAuthTokenRevokePermanent);
        if let Some(connection) = &self.connection {
            let _: CAuthentication_Token_Revoke_Response = connection
                .service_method(request)
                .await
                .context("failed calling Authentication.RevokeToken")?;
            return Ok(());
        }
        // Not logged on: anonymous.
        let server_list = self.resolve_server_list().await?;
        let anon = Connection::anonymous(&server_list)
            .await
            .map_err(|e| anyhow!(e))
            .context("failed to open anonymous Steam connection")?;
        let _: CAuthentication_Token_Revoke_Response = anon
            .service_method(request)
            .await
            .context("failed calling Authentication.RevokeToken")?;
        Ok(())
    }

    pub async fn logout(&mut self) -> Result<()> {
        self.connection = None;
        self.state = LoginState::Connected;
        delete_session().await?;
        Ok(())
    }

    pub async fn get_app_ticket(&self, appid: u32) -> Result<Vec<u8>> {
        app_ticket(self.require_connection()?, appid).await
    }

    /// Ownership ticket; cache when offline.
    pub async fn ownership_ticket(&self, appid: u32) -> Result<Vec<u8>> {
        use super::ticket_cache::{TicketCache, TicketSource, now_rtime};
        let source = if let Some(steam_id) = self.steam_id() {
            TicketSource::Online {
                steam_id,
                fetched: self.get_app_ticket(appid).await,
            }
        } else if self.is_offline() {
            TicketSource::Offline {
                steam_id: load_session().await?.steam_id,
            }
        } else {
            bail!("not logged in; no ownership ticket for app {appid}");
        };
        tokio::task::spawn_blocking(move || {
            TicketCache::open()?.resolve(source, appid, now_rtime())
        })
        .await
        .context("ticket cache task failed")?
    }

    /// Request an encrypted app ticket.
    pub async fn request_encrypted_app_ticket(&self, appid: u32) -> Result<EncryptedTicketOutcome> {
        self.request_encrypted_app_ticket_with_data(appid, &[])
            .await
    }

    /// Encrypted ticket carrying game data.
    pub async fn request_encrypted_app_ticket_with_data(
        &self,
        appid: u32,
        userdata: &[u8],
    ) -> Result<EncryptedTicketOutcome> {
        let connection = self.require_connection()?;

        let mut request = CMsgClientRequestEncryptedAppTicket::new();
        request.set_app_id(appid);
        if !userdata.is_empty() {
            request.set_userdata(userdata.to_vec());
        }

        let response: steam_vent_proto::steammessages_clientserver::CMsgClientRequestEncryptedAppTicketResponse =
            connection
                .job(request)
                .await
                .context("failed requesting encrypted app ticket")?;
        extract_encrypted_ticket(&response, appid)
    }

    pub async fn get_account_data(&self) -> AccountData {
        let Some(connection) = self.connection.as_ref() else {
            return AccountData::default();
        };

        let mut data = AccountData {
            steam_id: u64::from(connection.steam_id()),
            country: connection.ip_country_code().to_string(),
            ..Default::default()
        };

        // Attempt to populate from persistent session info
        if let Ok(session) = load_session().await
            && let Some(name) = session.account_name
        {
            data.account_name = name;
        }

        if data.account_name.is_empty() {
            data.account_name = "Steam User".to_string();
        }

        data.email = "Hidden".to_string();
        data.email_validated = true;

        data
    }

    /// Fetch the logged-in account's own persona (display) name directly over the
    /// CM connection — no web request. Subscribes to persona state, announces the
    /// configured presence so Steam delivers persona data, requests our own
    /// SteamID's state, and reads `player_name` from the reply. Best-effort:
    /// returns `None` if the connection isn't up or Steam doesn't answer in time.
    ///
    /// Steam withholds persona state from a refresh-token ("offline") logon until a
    /// persona is announced *with* `need_persona_response` (the mechanism
    /// `collect_friends` relies on); that response includes our own persona (Steam
    /// sends self first) alongside the friends burst, which we scan for our own ID.
    pub async fn own_persona_name(&self) -> Option<String> {
        let connection = self.connection.as_ref()?;
        let own_id = u64::from(connection.steam_id());
        // Subscribe before announcing/requesting so the reply can't be missed.
        let mut persona_stream = connection.on::<CMsgClientPersonaState>();

        if let Err(e) = self.announce_configured_presence().await {
            tracing::debug!("own_persona_name: announce failed: {e}");
        }
        if let Err(e) = self.request_friend_data(&[own_id]).await {
            tracing::debug!("own_persona_name: request failed: {e}");
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
        let mut seen = 0usize;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                tracing::debug!("own_persona_name: timed out after {seen} persona message(s)");
                return None;
            }
            match tokio::time::timeout(remaining, persona_stream.next()).await {
                Ok(Some(Ok(state))) => {
                    seen += 1;
                    for fr in &state.friends {
                        if fr.friendid() == own_id && !fr.player_name().is_empty() {
                            return Some(fr.player_name().to_string());
                        }
                    }
                }
                Ok(Some(Err(_))) => continue, // lagged — keep waiting
                _ => {
                    tracing::debug!("own_persona_name: stream ended after {seen} message(s)");
                    return None;
                }
            }
        }
    }

    pub fn pending_confirmations(&self) -> &[ConfirmationPrompt] {
        &self.pending_confirmations
    }

    /// Whether an error indicates the CM connection was dropped/closed rather than a
    /// logical failure. Steam commonly drops a long-idle connection — e.g. while a big
    /// depot download monopolises it — so a request issued afterwards fails with
    /// "closed connection". Callers use this to reconnect and retry once.
    pub fn is_closed_connection_text(message: &str) -> bool {
        let msg = message.to_ascii_lowercase();
        msg.contains("closed connection")
            || msg.contains("connection closed")
            || msg.contains("connection reset")
            || msg.contains("broken pipe")
    }

    pub async fn connect(&mut self) -> Result<()> {
        tracing::debug!("Connecting to Steam: resolving CM server list ...");
        match self.resolve_server_list().await {
            Ok(server_list) => {
                self.active_cm = Some(server_list.pick());
                self.connected_at = Some(Instant::now());
                self.state = LoginState::Connected;
                Ok(())
            }
            Err(err) => {
                if self.try_enter_offline_mode().await? {
                    tracing::warn!("Steam unavailable; entering offline mode");
                    return Ok(());
                }
                Err(err)
            }
        }
    }

    pub(crate) async fn resolve_server_list(&mut self) -> Result<ServerList> {
        if let Some(existing) = &self.server_list {
            return Ok(existing.clone());
        }

        tracing::debug!("Discovering Steam CM servers ...");
        match ServerList::discover().await {
            Ok(list) => {
                tracing::debug!("Discovered Steam CM server list");
                self.server_list = Some(list.clone());
                Ok(list)
            }
            Err(_) => {
                tracing::debug!("CM discovery failed; falling back to bootstrap endpoints");
                let tcp_servers = get_cm_endpoints().await;
                if tcp_servers.is_empty() {
                    bail!(
                        "failed to discover Steam CM servers and no fallback endpoints were available"
                    )
                }

                let ws_servers = tcp_servers
                    .iter()
                    .map(|entry| format!("{}:{}", entry.ip(), entry.port()))
                    .collect();

                let list = ServerList::new(tcp_servers, ws_servers)
                    .context("failed constructing fallback server list")?;
                self.server_list = Some(list.clone());
                Ok(list)
            }
        }
    }

    pub(crate) async fn try_enter_offline_mode(&mut self) -> Result<bool> {
        let cache_path = library_cache_path()?;
        if cache_path.exists() {
            self.state = LoginState::Offline;
            self.connection = None;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn restore_session(&mut self) -> Result<SessionState> {
        let persisted = load_session().await?;
        let account_name = persisted
            .account_name
            .clone()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| anyhow!("no persisted account_name found"))?;
        let refresh_token = persisted
            .refresh_token
            .clone()
            .filter(|value| !value.expose().trim().is_empty())
            .ok_or_else(|| anyhow!("no persisted refresh_token found"))?;

        self.connect().await?;
        if self.is_offline() {
            return Err(offline_error("offline mode: using cached library"));
        }
        self.state = LoginState::AwaitingAccessTokenLogon;

        let server_list = self.resolve_server_list().await?;
        let connection =
            access_with_retry(&server_list, &account_name, refresh_token.expose()).await?;

        self.connection = Some(connection);
        let mut session = self
            .session_from_connection(account_name)
            .context("refresh token login succeeded but no token was available for persistence")?;
        // Keep the persisted persona across restores.
        session.persona_name = persisted.persona_name.clone();
        session.client_instance_id = persisted.client_instance_id;
        session.web_token = persisted.web_token.clone();
        // Rewrites make the daemon log on.
        if session.refresh_token != persisted.refresh_token
            || session.account_name != persisted.account_name
            || session.steam_id != persisted.steam_id
        {
            save_session(&session).await?;
        }
        self.state = LoginState::Complete;
        self.pending_confirmations.clear();
        Ok(session)
    }

    /// Log in with account credentials.
    ///
    /// * `guard_code` — a Steam Guard code supplied up front (non-interactive).
    /// * `interactive_pin` — Guard code source.
    pub async fn login(
        &mut self,
        account_name: String,
        password: crate::core::secret::Secret,
        guard_code: Option<String>,
        interactive_pin: Option<CodeReader>,
    ) -> Result<SessionState> {
        self.connect().await?;
        if self.is_offline() {
            return Err(offline_error("offline mode: using cached library"));
        }

        self.state = LoginState::AwaitingCredentialSession;
        let server_list = self.resolve_server_list().await?;

        self.state = LoginState::AwaitingGuardConfirmation;
        self.state = LoginState::AwaitingPollResult;
        self.state = LoginState::AwaitingAccessTokenLogon;

        let guard_path = crate::core::config::guard_data_path()?;
        let hook = self.confirmation_hook.clone();
        let client_info = ClientInfo::new(self.device_name.clone());
        // One login, three guard handlers.
        async fn login_with<H: AuthConfirmationHandler + Send>(
            guard_path: &std::path::Path,
            client_info: &ClientInfo,
            server_list: &ServerList,
            account_name: &str,
            password: &str,
            handler: H,
            hook: Option<ConfirmationHook>,
        ) -> std::result::Result<Connection, ConnectionError> {
            Connection::login_with_logon_id(
                server_list,
                account_name,
                password,
                FileGuardDataStore::new(guard_path.to_path_buf()),
                ReportingHandler {
                    inner: handler,
                    hook,
                },
                client_info,
                super::logon_id(),
            )
            .await
        }

        let login_result = if let Some(code) = guard_code.filter(|v| !v.trim().is_empty()) {
            let (mut writer, reader) = duplex(64);
            writer
                .write_all(format!("{}\n", code.trim()).as_bytes())
                .await
                .context("failed to prepare guard code input")?;
            drop(writer);

            let handler = (
                UserProvidedAuthConfirmationHandler::new(reader, sink()),
                DeviceConfirmationHandler,
            );

            login_with(
                &guard_path,
                &client_info,
                &server_list,
                &account_name,
                password.expose(),
                handler,
                hook,
            )
            .await
        } else if let Some(read_code) = interactive_pin {
            // Read the Steam Guard code from stdin when Steam asks for it; fall back
            // to mobile-app approval if the account only allows that.
            tracing::info!("Login method awaited: Steam Guard code — enter it when prompted below");
            let (writer, reader) = duplex(256);
            let handler = (
                UserProvidedAuthConfirmationHandler::new(reader, tokio::io::stderr()),
                DeviceConfirmationHandler,
            );
            let login = login_with(
                &guard_path,
                &client_info,
                &server_list,
                &account_name,
                password.expose(),
                handler,
                hook,
            );
            feed_code_while(login, read_code, writer).await
        } else {
            login_with(
                &guard_path,
                &client_info,
                &server_list,
                &account_name,
                password.expose(),
                DeviceConfirmationHandler,
                hook,
            )
            .await
        };

        let connection = match login_result {
            Ok(connection) => connection,
            Err(ConnectionError::UnsupportedConfirmationAction(methods)) => {
                self.pending_confirmations = methods.iter().map(map_confirmation).collect();
                bail!("Steam Guard confirmation required")
            }
            Err(other) => return Err(anyhow!(other)).context("steam-vent login flow failed"),
        };

        self.connection = Some(connection);
        let session = self
            .session_from_connection(account_name)
            .context("login succeeded but no token was available for persistence")?;
        save_session(&session).await?;
        self.state = LoginState::Complete;
        self.pending_confirmations.clear();
        Ok(session)
    }

    /// Log in by having the user scan a QR code with the Steam Mobile app.
    ///
    /// Drives Steam's `Authentication.BeginAuthSessionViaQR` / `PollAuthSessionStatus`
    /// flow over an anonymous connection (these are unauthenticated service methods).
    /// `on_event` receives [`QrEvent::Challenge`] with the URL to display — initially
    /// and again whenever Steam rotates or regenerates the code — plus a one-shot
    /// [`QrEvent::Scanned`] once the user scans the code, so the caller can swap the
    /// QR for a "waiting for approval" spinner.
    ///
    /// Fails typed: see `qr_poll_step`.
    pub async fn login_qr<F>(&mut self, timeout: Duration, mut on_event: F) -> Result<SessionState>
    where
        F: FnMut(QrEvent),
    {
        use steam_vent_proto::steammessages_auth_steamclient::{
            CAuthentication_BeginAuthSessionViaQR_Request,
            CAuthentication_BeginAuthSessionViaQR_Response,
            CAuthentication_PollAuthSessionStatus_Request,
            CAuthentication_PollAuthSessionStatus_Response, EAuthTokenPlatformType,
        };

        self.connect().await?;
        if self.is_offline() {
            return Err(offline_error("offline mode: cannot start QR login"));
        }
        let server_list = self.resolve_server_list().await?;

        // The QR begin/poll calls don't require a logged-in session, so route them
        // over an anonymous connection.
        let anon = Connection::anonymous(&server_list)
            .await
            .map_err(|e| anyhow!(e))
            .context("failed to open anonymous Steam connection for QR login")?;

        // Steam expires a whole QR auth session after a short while (well before the
        // overall deadline). Rather than surfacing that as an error, transparently
        // begin a fresh session and re-emit its challenge URL — mirroring the official
        // Steam client, which silently regenerates the code — so the QR stays scannable
        // for as long as the dialog is open (or until the caller aborts).
        let deadline = Instant::now() + timeout;
        let timed_out = || {
            anyhow!(TypedError::new(
                ErrorKind::Timeout,
                format!(
                    "QR login timed out after {}s without approval",
                    timeout.as_secs()
                ),
            ))
        };
        let mut last_emitted_url = String::new();
        let mut scanned = false;
        'session: loop {
            if Instant::now() >= deadline {
                return Err(timed_out());
            }

            let mut begin = CAuthentication_BeginAuthSessionViaQR_Request::new();
            begin.set_device_friendly_name(self.device_name.clone());
            begin.set_platform_type(EAuthTokenPlatformType::k_EAuthTokenPlatformType_SteamClient);
            begin.set_website_id("Client".to_string());

            let begin_resp: CAuthentication_BeginAuthSessionViaQR_Response = anon
                .service_method(begin)
                .await
                .map_err(|e| anyhow!(e))
                .context("Authentication.BeginAuthSessionViaQR failed")?;

            let mut client_id = begin_resp.client_id();
            let request_id = begin_resp.request_id().to_vec();
            // Steam suggests a poll interval; clamp to a sane floor.
            let poll_interval = Duration::from_secs_f32(begin_resp.interval().max(2.0));
            let mut challenge_url = begin_resp.challenge_url().to_string();

            if challenge_url != last_emitted_url {
                last_emitted_url = challenge_url.clone();
                on_event(QrEvent::Challenge(&challenge_url));
            }
            tracing::info!("Login method awaited: QR code — scan it with the Steam Mobile app");

            loop {
                // Never sleep past the deadline.
                tokio::time::sleep(
                    poll_interval.min(deadline.saturating_duration_since(Instant::now())),
                )
                .await;
                if Instant::now() >= deadline {
                    return Err(timed_out());
                }

                let mut poll = CAuthentication_PollAuthSessionStatus_Request::new();
                poll.set_client_id(client_id);
                poll.set_request_id(request_id.clone());

                let resp: CAuthentication_PollAuthSessionStatus_Response =
                    match tokio::time::timeout(CM_CONNECT_TIMEOUT, anon.service_method(poll)).await
                    {
                        Ok(Ok(resp)) => resp,
                        Ok(Err(steam_vent::NetworkError::ApiError(result))) => {
                            match qr_poll_step(result, scanned) {
                                Some(QrPollStep::Regenerate) => {
                                    tracing::info!(
                                        ?result,
                                        "QR auth session ended unscanned; regenerating code"
                                    );
                                    continue 'session;
                                }
                                Some(QrPollStep::Fail(e)) => return Err(anyhow!(e)),
                                None => {
                                    return Err(anyhow!(steam_vent::NetworkError::ApiError(
                                        result
                                    )))
                                    .context("Authentication.PollAuthSessionStatus failed");
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            return Err(anyhow!(e))
                                .context("Authentication.PollAuthSessionStatus failed");
                        }
                        Err(_) => {
                            tracing::warn!("QR status poll timed out; retrying ...");
                            continue;
                        }
                    };

                // Once the user scans the code, tell the caller so it can show a
                // "waiting for approval" spinner in place of the QR.
                if resp.had_remote_interaction() && !scanned {
                    scanned = true;
                    tracing::info!("QR code scanned; awaiting approval in the Steam Mobile app");
                    on_event(QrEvent::Scanned);
                }

                // Rotation also moves the poll target.
                if resp.has_new_client_id() && resp.new_client_id() != 0 {
                    client_id = resp.new_client_id();
                }

                // Steam periodically rotates the QR; re-render only on an actual change.
                if resp.has_new_challenge_url() && resp.new_challenge_url() != challenge_url {
                    challenge_url = resp.new_challenge_url().to_string();
                    last_emitted_url = challenge_url.clone();
                    on_event(QrEvent::Challenge(&challenge_url));
                }

                let refresh_token = resp.refresh_token();
                if !refresh_token.is_empty() {
                    let account_name = resp.account_name().to_string();
                    tracing::info!(account = %account_name, "QR login approved");

                    // Exchange the issued refresh token for a live connection.
                    let connection =
                        access_with_retry(&server_list, &account_name, refresh_token).await?;
                    let steam_id = Some(u64::from(connection.steam_id()));
                    self.connection = Some(connection);

                    let session = SessionState {
                        account_name: Some(account_name),
                        persona_name: None,
                        steam_id,
                        refresh_token: Some(refresh_token.into()),
                        client_instance_id: None,
                        // A full client session supersedes any pasted web token
                        // (web tokens are minted fresh off the CM session instead).
                        web_token: None,
                    };
                    save_session(&session).await?;
                    self.state = LoginState::Complete;
                    self.pending_confirmations.clear();
                    return Ok(session);
                }
            }
        }
    }

    pub(crate) fn session_from_connection(&self, account_name: String) -> Option<SessionState> {
        let connection = self.connection.as_ref()?;
        let steam_id = u64::from(connection.steam_id());
        Some(SessionState {
            account_name: Some(account_name),
            persona_name: None,
            steam_id: Some(steam_id),
            refresh_token: Some(connection.refresh_token().token().into()),
            client_instance_id: None,
            web_token: None,
        })
    }
}

/// Steam unreachable; cached data only.
fn offline_error(message: &str) -> anyhow::Error {
    anyhow!(TypedError::new(ErrorKind::Offline, message))
}

/// What a failed QR status poll means.
#[derive(Debug)]
pub(crate) enum QrPollStep {
    /// Begin a fresh auth session.
    Regenerate,
    /// End the login with this outcome.
    Fail(TypedError),
}

/// Next step for a poll EResult.
pub(crate) fn qr_poll_step(result: steam_vent::EResult, scanned: bool) -> Option<QrPollStep> {
    use steam_vent::EResult;
    Some(match result {
        EResult::Expired if scanned => QrPollStep::Fail(TypedError::new(
            ErrorKind::LoginExpired,
            "QR code was scanned but not approved before it expired",
        )),
        // An in-app deny looks like this.
        EResult::FileNotFound | EResult::Cancelled if scanned => QrPollStep::Fail(TypedError::new(
            ErrorKind::LoginDenied,
            "QR sign-in was declined or cancelled by Steam",
        )),
        // Unscanned sessions regenerate silently.
        EResult::Expired | EResult::FileNotFound | EResult::Cancelled => QrPollStep::Regenerate,
        _ => return None,
    })
}

/// Whole serialized envelope; consumers need it.
pub(crate) fn extract_encrypted_ticket(
    response: &steam_vent_proto::steammessages_clientserver::CMsgClientRequestEncryptedAppTicketResponse,
    appid: u32,
) -> Result<EncryptedTicketOutcome> {
    let eresult = response.eresult();
    if eresult != 1 {
        return Ok(EncryptedTicketOutcome::Refused(eresult));
    }
    let envelope = response
        .encrypted_app_ticket
        .as_ref()
        .context("encrypted ticket response carried no ticket")?;
    if envelope.encrypted_ticket().is_empty() {
        bail!("Steam returned an empty encrypted app ticket for app {appid}");
    }
    let bytes = envelope
        .write_to_bytes()
        .context("failed serializing encrypted app ticket")?;
    Ok(EncryptedTicketOutcome::Issued(bytes))
}

/// App ownership ticket over `connection`.
pub(crate) async fn app_ticket(connection: &Connection, appid: u32) -> Result<Vec<u8>> {
    let mut request = CMsgClientGetAppOwnershipTicket::new();
    request.set_app_id(appid);

    let response: steam_vent_proto::steammessages_clientserver::CMsgClientGetAppOwnershipTicketResponse =
        connection
            .job(request)
            .await
            .context("failed requesting app ownership ticket")?;

    // Keep Steam's code for error classification.
    let code = response.eresult();
    if code != 1 {
        let result =
            steam_vent::EResult::try_from(code as i32).unwrap_or(steam_vent::EResult::Fail);
        return Err(
            anyhow::Error::new(steam_vent::NetworkError::ApiError(result)).context(format!(
                "Steam refused the app ownership ticket for app {appid} ({result:?})"
            )),
        );
    }
    let ticket = response.ticket().to_vec();
    if ticket.is_empty() {
        bail!("Steam returned an empty app ownership ticket for app {appid}");
    }
    Ok(ticket)
}
