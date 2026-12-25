use super::*;
use anyhow::bail;
use aurelia::steam_client::workshop_ugc::UgcPreview;
use tokio::io::DuplexStream;

mod auth_sessions;
mod coordinator;
mod game_calls;
mod http;

/// Rich presence pairs.
type Pairs = Vec<(String, String)>;

/// Leaderboard name and create args.
type Find = (String, Option<(i32, i32)>);
/// App, board, method, score, details.
type Upload = (u32, i32, i32, i32, Vec<u8>);

/// Scriptable daemon state.
#[derive(Default)]
struct Fake {
    hosting: game_servers::Hosting,
    publish: bool,
    ugc_updates: Mutex<Vec<(u32, ItemChanges)>>,
    steam_id: Mutex<Option<u64>>,
    conflict: bool,
    started: Mutex<Vec<(u32, Option<u32>)>>,
    stopped: Mutex<Vec<u64>>,
    cancelled: Mutex<Vec<u32>>,
    /// Listed peer tickets.
    begun: Mutex<Vec<(u64, Vec<u8>)>>,
    ended: Mutex<Vec<u32>>,
    events: Mutex<Vec<TicketAuthEvent>>,
    offline_id: Option<u64>,
    cached: HashMap<u32, Vec<u8>>,
    left: Mutex<Vec<u64>>,
    lobby_tx: Mutex<Option<mpsc::UnboundedSender<LobbyEvent>>>,
    persona_tx: Mutex<Option<mpsc::UnboundedSender<PersonaEvent>>>,
    lobby_calls: Mutex<Vec<String>>,
    writes: bool,
    stored: Mutex<Vec<(u32, u32, bool, StatChanges)>>,
    presence: Mutex<Vec<(u32, Pairs)>>,
    opened: Mutex<Vec<String>>,
    queries: Mutex<Vec<UgcQuery>>,
    subscribed: Mutex<Vec<u64>>,
    invites: Mutex<Vec<String>>,
    signals: Mutex<Vec<(u32, u64, Vec<u8>)>>,
    signal_tx: Mutex<Option<mpsc::UnboundedSender<SignalEvent>>>,
    finds: Mutex<Vec<Find>>,
    uploads: Mutex<Vec<Upload>>,
    certs: Mutex<Vec<u32>>,
    /// Peer is not a stand-in launch.
    foreign_peer: bool,
    /// Launch app, else the hello's.
    launched_app: Option<u32>,
    branch_sets: Mutex<Vec<(u32, String)>>,
    dlc_sets: Mutex<Vec<(u32, u32, bool)>>,
    game_calls: Mutex<Vec<(u32, GameCall)>>,
    stats_dir: Option<tempfile::TempDir>,
    shots: Mutex<Vec<(u64, u32, Shot)>>,
    gc_sent: Mutex<Vec<(u32, GcMessage)>>,
    gc_tx: Mutex<Option<mpsc::UnboundedSender<GcMessage>>>,
}

const SID: u64 = 76_561_197_960_287_930;
/// Family member lending the game.
const LENDER: u64 = 76_561_197_960_287_999;

impl Fake {
    fn logged_in() -> Arc<Self> {
        Arc::new(Self {
            steam_id: Mutex::new(Some(SID)),
            ..Self::default()
        })
    }
}

impl Backend for Fake {
    type Server = game_servers::FakeServer;

    async fn log_on_server(
        &self,
        logon: ServerLogon,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<game_servers::FakeServer, i32> {
        game_servers::log_on(self, logon, events)
    }

    async fn game_call(&self, app_id: u32, call: GameCall) -> Result<Outcome> {
        let reply = game_calls::scripted(&call)?;
        self.game_calls.lock().unwrap().push((app_id, call));
        Ok(reply)
    }

    async fn check_peer(&self, _pid: Option<u32>, app_id: u32) -> PeerCheck {
        if self.foreign_peer {
            return PeerCheck::NotStandIn;
        }
        // Default: launched as asked.
        peer_check(Some(self.launched_app.unwrap_or(app_id)), app_id)
    }

    async fn online(&self) -> Option<(u64, i32)> {
        self.steam_id.lock().unwrap().map(|id| (id, 1))
    }

    async fn reconnect(&self) {}

    async fn send_gc(&self, app_id: u32, message: GcMessage) -> Result<()> {
        self.gc_sent.lock().unwrap().push((app_id, message));
        Ok(())
    }

    async fn gc_messages(&self, _app: u32) -> Option<mpsc::UnboundedReceiver<GcMessage>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.gc_tx.lock().unwrap() = Some(tx);
        Some(rx)
    }

    async fn save_screenshot(&self, account: u64, app_id: u32, shot: Shot) -> Result<()> {
        self.shots.lock().unwrap().push((account, app_id, shot));
        Ok(())
    }

    fn stats_store(&self, account: u64) -> Option<StatsStore> {
        let dir = self.stats_dir.as_ref()?;
        Some(StatsStore::new(dir.path(), account))
    }

    async fn steam_id(&self) -> Option<u64> {
        *self.steam_id.lock().unwrap()
    }

    async fn start(&self, app_id: u32, pid: Option<u32>) -> Result<u64> {
        if self.conflict {
            bail!("another client is playing");
        }
        self.started.lock().unwrap().push((app_id, pid));
        Ok(7)
    }

    async fn stop(&self, launch: u64) {
        self.stopped.lock().unwrap().push(launch);
    }

    async fn ownership_ticket(&self, app_id: u32) -> Result<Vec<u8>> {
        if matches!(app_id, 480 | isteamapps::OWNED_DLC) {
            Ok(vec![0xAA, 0xBB])
        } else {
            bail!("app {app_id} not owned")
        }
    }

    async fn app_owner(&self, app_id: u32) -> Result<Option<u64>> {
        match app_id {
            480 => Ok(Some(LENDER)),
            481 => Ok(None),
            _ => bail!("family groups unavailable"),
        }
    }

    async fn create_auth_ticket(
        &self,
        app_id: u32,
        pipe: u32,
        kind: TicketKind,
    ) -> Result<AuthSessionTicket> {
        let handle = match kind {
            TicketKind::Session => 100 + pipe,
            TicketKind::WebApi(Some(_)) => 200,
            TicketKind::WebApi(None) => 300,
        };
        Ok(AuthSessionTicket {
            handle,
            app_id,
            crc: 0xDEAD_BEEF,
            ticket: vec![1, 2, 3],
            acknowledged: true,
        })
    }

    async fn cancel_auth_ticket(&self, handle: u32) -> Result<bool> {
        self.cancelled.lock().unwrap().push(handle);
        Ok(true)
    }

    async fn ticket_events(&self) -> Vec<TicketAuthEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    fn ticket_key(&self) -> rsa::PublicKey {
        auth_sessions::test_key()
    }

    async fn begin_auth_session(
        &self,
        app_id: u32,
        _pipe: u32,
        steam_id: u64,
        auth_part: Vec<u8>,
    ) -> Result<PeerSession> {
        if app_id == 481 {
            bail!("Steam did not list the ticket");
        }
        let mut begun = self.begun.lock().unwrap();
        begun.push((steam_id, auth_part));
        Ok(PeerSession {
            handle: 500 + u32::try_from(begun.len()).unwrap(),
            acknowledged: true,
        })
    }

    async fn end_auth_session(&self, handle: u32) -> Result<bool> {
        self.ended.lock().unwrap().push(handle);
        Ok(true)
    }

    async fn offline_steam_id(&self) -> Option<u64> {
        self.offline_id
    }

    async fn cached_ownership_ticket(&self, steam_id: u64, app_id: u32) -> Result<Vec<u8>> {
        match self.cached.get(&app_id) {
            Some(ticket) if steam_id == SID => Ok(ticket.clone()),
            _ => bail!("no unexpired cached ownership ticket for app {app_id}"),
        }
    }

    async fn encrypted_app_ticket(
        &self,
        app_id: u32,
        userdata: Vec<u8>,
    ) -> Result<EncryptedTicketOutcome> {
        Ok(match app_id {
            480 => EncryptedTicketOutcome::Issued(userdata),
            70 => EncryptedTicketOutcome::Refused(15),
            _ => bail!("Steam timed out"),
        })
    }

    async fn dlcs(&self, app_id: u32) -> Result<Vec<DlcInfo>> {
        if app_id != 480 {
            bail!("no appinfo for {app_id}");
        }
        Ok(vec![
            DlcInfo {
                app_id: 1001,
                name: Some("Soundtrack".into()),
                content_ready: true,
                disabled: false,
            },
            DlcInfo {
                app_id: 1002,
                name: None,
                content_ready: false,
                disabled: true,
            },
        ])
    }

    async fn app_info(&self, app_id: u32) -> Result<AppInstallInfo> {
        Ok(match app_id {
            480 => AppInstallInfo {
                build_id: 77,
                install_dir: Some("/games/Spacewar".into()),
                language: Some("german".into()),
                beta: Some("experimental".into()),
                depots: vec![481, 482],
            },
            _ => AppInstallInfo {
                language: Some("english".into()),
                ..AppInstallInfo::default()
            },
        })
    }

    async fn session_info(&self) -> Result<(u32, String)> {
        Ok((1_800_000_000, "DE".into()))
    }

    async fn friends(&self) -> Result<FriendsSnapshot> {
        Ok(FriendsSnapshot {
            name: "Me".into(),
            state: 1,
            friends: vec![Friend {
                steam_id: SID + 1,
                relationship: 3,
                persona_name: Some("Pal".into()),
                persona_state: Some(3),
                game_app_id: Some(480),
                game_name: None,
                avatar_hash: Some("ab01".into()),
                game_lobby_id: None,
            }],
        })
    }

    async fn set_rich_presence(&self, app_id: u32, pairs: Vec<(String, String)>) -> Result<()> {
        if pairs.iter().any(|(key, _)| key == "slow") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.presence.lock().unwrap().push((app_id, pairs));
        Ok(())
    }

    async fn friend_rich_presence(
        &self,
        app_id: u32,
        steam_id: u64,
    ) -> Result<Vec<(String, String)>> {
        if app_id == 480 && steam_id == SID + 1 {
            Ok(vec![("status".into(), "Lobby".into())])
        } else {
            bail!("Steam sent no rich presence for {steam_id}")
        }
    }

    async fn avatar(&self, steam_id: u64, size: AvatarSize) -> Result<Arc<Avatar>> {
        if steam_id != SID + 1 {
            bail!("Steam sent no avatar for {steam_id}");
        }
        let side = if size == AvatarSize::Small { 2 } else { 3 };
        Ok(Arc::new(Avatar {
            width: side,
            height: side,
            rgba: vec![7; (side * side * 4) as usize],
        }))
    }

    async fn open_url(&self, url: String) -> Result<bool> {
        self.opened.lock().unwrap().push(url);
        Ok(true)
    }

    async fn game_invite(&self, app_id: u32, friend: u64, connect: String) -> Result<()> {
        if friend == 13 {
            bail!("not a friend");
        }
        let line = format!("game {app_id} {friend} {connect}");
        self.invites.lock().unwrap().push(line);
        Ok(())
    }

    async fn lobby_invite(&self, app_id: u32, lobby: u64, friend: u64) -> Result<()> {
        let line = format!("lobby {app_id} {lobby} {friend}");
        self.invites.lock().unwrap().push(line);
        Ok(())
    }

    async fn cloud_info(&self, steam_id: u64, app_id: u32) -> Result<RemoteStorageInfo> {
        if app_id == 70 {
            bail!("no home directory");
        }
        Ok(RemoteStorageInfo {
            enabled: true,
            writable: false,
            remote_dir: format!("/cloud/{steam_id}/{app_id}/remote").into(),
        })
    }

    async fn create_lobby(&self, _app: u32, lobby_type: i32, max: i32) -> Result<(i32, u64)> {
        self.lobby_calls
            .lock()
            .unwrap()
            .push(format!("create {lobby_type} {max}"));
        Ok((1, LOBBY))
    }

    async fn join_lobby(&self, _app: u32, lobby: u64) -> Result<JoinedLobby> {
        if lobby != LOBBY {
            bail!("no such lobby");
        }
        Ok(JoinedLobby {
            enter_response: 1,
            state: sample_lobby(),
        })
    }

    async fn leave_lobby(&self, _app: u32, lobby: u64) -> Result<i32> {
        self.left.lock().unwrap().push(lobby);
        Ok(1)
    }

    async fn lobby_list(
        &self,
        _app: u32,
        count: i32,
        filters: Vec<LobbyFilter>,
    ) -> Result<(i32, Vec<LobbyState>)> {
        self.lobby_calls
            .lock()
            .unwrap()
            .push(format!("list {count} {filters:?}"));
        Ok((1, vec![sample_lobby()]))
    }

    async fn set_lobby_data(&self, _app: u32, update: LobbyUpdate) -> Result<()> {
        self.lobby_calls.lock().unwrap().push(format!("{update:?}"));
        Ok(())
    }

    async fn send_lobby_chat(&self, _app: u32, lobby: u64, message: Vec<u8>) -> Result<()> {
        self.lobby_calls
            .lock()
            .unwrap()
            .push(format!("chat {lobby} {message:?}"));
        Ok(())
    }

    async fn request_lobby_data(&self, _app: u32, lobby: u64) -> Result<()> {
        self.lobby_calls
            .lock()
            .unwrap()
            .push(format!("request {lobby}"));
        Ok(())
    }

    async fn persona_events(&self) -> Option<mpsc::UnboundedReceiver<PersonaEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.persona_tx.lock().unwrap() = Some(tx);
        Some(rx)
    }

    async fn send_p2p_signal(&self, app_id: u32, to: u64, rendezvous: Vec<u8>) -> Result<()> {
        if to == LENDER {
            bail!("CM dropped the signal");
        }
        self.signals.lock().unwrap().push((app_id, to, rendezvous));
        Ok(())
    }

    async fn p2p_signal_events(&self, _app: u32) -> Option<mpsc::UnboundedReceiver<SignalEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.signal_tx.lock().unwrap() = Some(tx);
        Some(rx)
    }

    async fn languages(&self, app_id: u32, online: bool) -> Result<(String, String)> {
        if app_id == 70 {
            bail!("no languages");
        }
        let list = if online { "english,german" } else { "german" };
        Ok(("english".into(), list.into()))
    }

    async fn network_config(&self, app_id: u32) -> Result<NetworkConfig> {
        if app_id != 480 {
            bail!("GetSDRConfig unreachable");
        }
        Ok(NetworkConfig {
            revision: 9,
            ice_enable: 6,
            stun: "stun.example:3478".into(),
            certs: vec!["Q0E=".into()],
        })
    }

    async fn lobby_events(&self, _app: u32) -> Option<mpsc::UnboundedReceiver<LobbyEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.lobby_tx.lock().unwrap() = Some(tx);
        Some(rx)
    }
    async fn ugc_query(&self, app_id: u32, query: UgcQuery) -> Result<UgcPage> {
        if app_id != 480 {
            bail!("no workshop for {app_id}");
        }
        self.queries.lock().unwrap().push(query);
        Ok(sample_page())
    }

    async fn ugc_subscribe(&self, _app_id: u32, id: u64, subscribe: bool) -> Result<()> {
        let mut subs = self.subscribed.lock().unwrap();
        subs.retain(|s| *s != id);
        if subscribe {
            subs.push(id);
        }
        Ok(())
    }

    async fn ugc_subscribed(&self, _app_id: u32) -> Result<Vec<u64>> {
        Ok(self.subscribed.lock().unwrap().clone())
    }

    async fn workshop_publishing(&self) -> bool {
        self.publish
    }

    async fn ugc_create(&self, app_id: u32, file_type: u32) -> Result<(u64, bool)> {
        if file_type > 20 {
            bail!("bad file type");
        }
        Ok((u64::from(app_id) * 1000 + u64::from(file_type), true))
    }

    async fn ugc_publish(
        &self,
        app_id: u32,
        changes: ItemChanges,
        progress: Box<Progress<'static>>,
    ) -> Result<Published> {
        progress(2, 0, 0);
        progress(3, 1, 10);
        progress(3, 2, 10);
        let eresult = if changes.id == 15 { 15 } else { 1 };
        self.ugc_updates.lock().unwrap().push((app_id, changes));
        Ok(Published {
            eresult,
            needs_agreement: true,
            manifest: 99,
        })
    }

    async fn ugc_state(&self, _app_id: u32, id: u64) -> Result<UgcInstall> {
        Ok(if id == 42 {
            UgcInstall {
                installed: true,
                needs_update: true,
                size: 10,
                timestamp: 20,
                folder: "/w/42".into(),
            }
        } else {
            UgcInstall::default()
        })
    }

    async fn ugc_download(
        &self,
        _app_id: u32,
        id: u64,
        progress: Arc<std::sync::RwLock<DownloadState>>,
    ) -> Result<()> {
        progress.write().unwrap().total_bytes = 100;
        if id == 13 {
            bail!("no content");
        }
        Ok(())
    }

    async fn user_stats(&self, app_id: u32, steam_id: Option<u64>) -> Result<UserStats> {
        if app_id != 480 {
            bail!("no stats for {app_id}");
        }
        Ok(sample_stats(steam_id.unwrap_or(SID)))
    }

    async fn stats_writes(&self) -> bool {
        self.writes
    }

    async fn store_stats(
        &self,
        app_id: u32,
        crc: u32,
        reset: bool,
        changes: Vec<(u32, u32)>,
    ) -> Result<StoreOutcome> {
        let reverted = changes
            .iter()
            .filter(|(id, _)| *id == 99)
            .map(|(id, _)| (*id, 0))
            .collect();
        self.stored
            .lock()
            .unwrap()
            .push((app_id, crc, reset, changes));
        Ok(StoreOutcome {
            eresult: 1,
            crc: crc + 1,
            reverted,
        })
    }

    async fn global_stats(&self, app_id: u32, days: u32) -> Result<GlobalStats> {
        use aurelia::steam_client::global_stats::GlobalDay;
        if app_id != 480 {
            bail!("no global stats for {app_id}");
        }
        Ok(GlobalStats {
            eresult: 1,
            day_current: 100,
            days: (0..days.min(2))
                .map(|d| GlobalDay {
                    day_id: 100 - d,
                    stats: vec![(1, -5 - i64::from(d))],
                })
                .collect(),
        })
    }

    async fn achievement_info(&self, app_id: u32) -> Result<Vec<AchievementInfo>> {
        if app_id != 480 {
            bail!("no achievements for {app_id}");
        }
        Ok(vec![AchievementInfo {
            name: "ACH_A".into(),
            percent: 12.5,
            icon: "https://cdn/a.jpg".into(),
            icon_gray: String::new(),
        }])
    }

    async fn achievement_icon(
        &self,
        _app_id: u32,
        name: String,
        achieved: bool,
    ) -> Result<Arc<Avatar>> {
        if name != "ACH_A" || !achieved {
            bail!("no icon");
        }
        Ok(Arc::new(Avatar {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4],
        }))
    }

    async fn find_leaderboard(
        &self,
        _app_id: u32,
        name: String,
        create: Option<(i32, i32)>,
    ) -> Result<Leaderboard> {
        self.finds.lock().unwrap().push((name.clone(), create));
        Ok(Leaderboard {
            eresult: 1,
            id: 77,
            entries: 3,
            sort: 2,
            display: 1,
            name,
        })
    }

    async fn leaderboard_entries(
        &self,
        _app_id: u32,
        request: EntriesRequest,
    ) -> Result<LeaderboardEntries> {
        use aurelia::steam_client::global_stats::LeaderboardEntry;
        if request.leaderboard != 77 {
            bail!("no board");
        }
        let entries = request
            .users
            .iter()
            .map(|&steam_id| LeaderboardEntry {
                steam_id,
                rank: request.start,
                score: request.end,
                ugc: 0,
                details: vec![9, 0, 0, 0],
            })
            .collect();
        Ok(LeaderboardEntries {
            eresult: 1,
            total: 3,
            entries,
        })
    }

    async fn upload_leaderboard_score(
        &self,
        app_id: u32,
        board: i32,
        method: i32,
        score: i32,
        details: Vec<u8>,
    ) -> Result<ScoreUpload> {
        self.uploads
            .lock()
            .unwrap()
            .push((app_id, board, method, score, details));
        Ok(ScoreUpload {
            eresult: 1,
            entries: 4,
            changed: true,
            rank_new: 1,
            rank_previous: 2,
        })
    }

    async fn cloud_quota(&self, app_id: u32) -> Result<Option<CloudQuota>> {
        Ok((app_id == 480).then_some(CloudQuota {
            bytes: 1_000_000_000,
            max_files: 1000,
        }))
    }

    async fn offline_app_info(&self, app_id: u32) -> Result<AppInstallInfo> {
        Ok(AppInstallInfo {
            build_id: app_id + 1,
            install_dir: Some("/games/offline".into()),
            language: Some("french".into()),
            beta: None,
            depots: Vec::new(),
        })
    }

    async fn purchase_time(&self, app_id: u32) -> Result<Option<u32>> {
        Ok((app_id == 480).then_some(isteamapps::BOUGHT))
    }

    async fn betas(&self, _app_id: u32) -> Result<Vec<BetaBranch>> {
        Ok(isteamapps::branches())
    }

    async fn set_beta(&self, app_id: u32, name: String) -> Result<()> {
        if !isteamapps::branches().iter().any(|b| b.name == name) {
            bail!("no branch {name}");
        }
        self.branch_sets.lock().unwrap().push((app_id, name));
        Ok(())
    }

    async fn set_dlc(&self, app_id: u32, dlc: u32, enable: bool) -> Result<()> {
        self.dlc_sets.lock().unwrap().push((app_id, dlc, enable));
        Ok(())
    }

    async fn networking_cert(&self, app_id: u32) -> Result<CertGrant> {
        self.certs.lock().unwrap().push(app_id);
        if app_id == 70 {
            bail!("CM refused the key");
        }
        Ok(CertGrant {
            expiry: 1_800_086_400,
            signed: zeroize::Zeroizing::new(format!("signed-{app_id}").into_bytes()),
        })
    }

    async fn offline_dlcs(&self, app_id: u32) -> Result<Option<Vec<DlcInfo>>> {
        Ok((app_id == 480).then(|| {
            vec![DlcInfo {
                app_id: 1001,
                name: Some("Saved".into()),
                content_ready: true,
                disabled: false,
            }]
        }))
    }
}

/// Stats keyed to the asked account.
fn sample_stats(steam_id: u64) -> UserStats {
    use aurelia::steam_client::user_stats::{Achievement, Stat};
    UserStats {
        eresult: 1,
        crc: 0xC0,
        stats: vec![Stat {
            id: 1,
            name: "Kills".into(),
            kind: 1,
            value: (steam_id % 100) as u32,
        }],
        achievements: vec![Achievement {
            block: 4,
            bit: 2,
            name: "ACH_X".into(),
            display_name: "X".into(),
            description: "Do X".into(),
            hidden: true,
            unlock_time: 7,
        }],
    }
}

fn with_writes() -> Arc<Fake> {
    Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        writes: true,
        ..Fake::default()
    })
}

/// Offline daemon with cached tickets.
fn offline(cached: &[(u32, Vec<u8>)]) -> Arc<Fake> {
    Arc::new(Fake {
        offline_id: Some(SID),
        cached: cached.iter().cloned().collect(),
        ..Fake::default()
    })
}

fn sample_item() -> UgcDetails {
    UgcDetails {
        id: 42,
        result: 1,
        title: "Map".into(),
        tags: "Maps".into(),
        file: 999,
        score: 0.5,
        metadata: "{\"v\":2}".into(),
        kv_tags: vec![("mode".into(), "ctf".into())],
        previews: vec![UgcPreview {
            url: "dQw4w9WgXcQ".into(),
            file_name: String::new(),
            kind: 1,
        }],
        ..UgcDetails::default()
    }
}

fn sample_page() -> UgcPage {
    UgcPage {
        total: 7,
        next_cursor: "next".into(),
        items: vec![sample_item()],
    }
}

/// Query body like the .so sends.
fn ugc_query_body(kind: u8, page: u32, cursor: &str, tags: &[&str], ids: &[u64]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&page.to_le_bytes());
    put_blob(&mut out, cursor.as_bytes());
    put_blob(&mut out, b"castle");
    out.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for t in tags {
        put_blob(&mut out, t.as_bytes());
    }
    out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for id in ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
    out
}

fn hello(app_id: u32) -> Vec<u8> {
    let mut out = PROTOCOL_VERSION.to_le_bytes().to_vec();
    out.extend_from_slice(&app_id.to_le_bytes());
    out.extend_from_slice(&4242u32.to_le_bytes());
    out
}

fn request(id: u32, command: u8, body: &[u8]) -> Vec<u8> {
    request_for(id, 0, command, body)
}

fn request_for(id: u32, app_id: u32, command: u8, body: &[u8]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend_from_slice(&app_id.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.push(command);
    out.extend_from_slice(body);
    out
}

struct Game {
    stream: DuplexStream,
    server: tokio::task::JoinHandle<Result<()>>,
}

impl Game {
    /// Connects; returns welcome payload.
    async fn connect(
        backend: Arc<Fake>,
        router: Arc<Router>,
        hello: Vec<u8>,
        peer_pid: Option<u32>,
    ) -> (Self, Vec<u8>) {
        Self::connect_as(backend, router, hello, Admit::Peer(peer_pid)).await
    }

    /// Connects with any admission.
    async fn connect_as(
        backend: Arc<Fake>,
        router: Arc<Router>,
        hello: Vec<u8>,
        admit: Admit,
    ) -> (Self, Vec<u8>) {
        let (mut stream, daemon) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let (mut reader, writer) = proto::split_shared(daemon);
            let (kind, payload) = proto::read_frame(&mut reader).await?.unwrap();
            assert_eq!(kind, proto::C_SW_HELLO);
            serve(reader, writer, &payload, admit, backend, router).await
        });
        proto::write_frame(&mut stream, proto::C_SW_HELLO, &hello)
            .await
            .unwrap();
        let (kind, welcome) = proto::read_frame(&mut stream).await.unwrap().unwrap();
        assert_eq!(kind, proto::C_SW_WELCOME);
        (Self { stream, server }, welcome)
    }

    async fn ask(&mut self, id: u32, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
        self.ask_for(id, 0, command, body).await
    }

    async fn ask_for(&mut self, id: u32, app_id: u32, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
        let req = request_for(id, app_id, command, body);
        proto::write_frame(&mut self.stream, proto::C_SW_REQUEST, &req)
            .await
            .unwrap();
        let (kind, payload) = self.next().await;
        assert_eq!(kind, proto::C_SW_RESPONSE);
        let mut f = Fields::new(&payload);
        assert_eq!(f.u32(), Some(id));
        let code = f.u8().unwrap();
        (code, f.rest().to_vec())
    }

    async fn next(&mut self) -> (u8, Vec<u8>) {
        proto::read_frame(&mut self.stream).await.unwrap().unwrap()
    }

    async fn hang_up(self) {
        drop(self.stream);
        self.server.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn welcome_reports_session_and_starts_launch() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (game, welcome) = Game::connect(fake.clone(), router, hello(480), Some(99)).await;
    assert_eq!(welcome, welcome_payload(welcome::OK, SID, ""));
    // Peer credentials beat hello pid.
    assert_eq!(*fake.started.lock().unwrap(), vec![(480, Some(99))]);
    game.hang_up().await;
    assert_eq!(*fake.stopped.lock().unwrap(), vec![7]);
}

#[tokio::test]
async fn hello_pid_used_without_credentials() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    assert_eq!(*fake.started.lock().unwrap(), vec![(480, Some(4242))]);
    game.hang_up().await;
}

#[tokio::test]
async fn token_admits_its_app_without_pid() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (game, welcome) =
        Game::connect_as(fake.clone(), router, hello(480), Admit::Token(480)).await;
    assert_eq!(welcome, welcome_payload(welcome::OK, SID, ""));
    // Wine pid never reaches Steam.
    assert_eq!(*fake.started.lock().unwrap(), vec![(480, None)]);
    game.hang_up().await;
}

#[tokio::test]
async fn token_for_other_app_is_refused() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (game, welcome) =
        Game::connect_as(fake.clone(), router, hello(480), Admit::Token(570)).await;
    assert_eq!(welcome[0], welcome::REFUSED);
    assert!(fake.started.lock().unwrap().is_empty());
    game.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn no_session_refuses_without_launch() {
    let fake = Arc::new(Fake::default());
    let router = Arc::new(Router::default());
    let (game, welcome) = Game::connect(fake.clone(), router, hello(480), None).await;
    assert_eq!(welcome[0], welcome::NO_SESSION);
    assert!(fake.started.lock().unwrap().is_empty());
    game.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn bad_hellos_are_refused() {
    let router = Arc::new(Router::default());
    let mut old = hello(480);
    old[0] = 9;
    for bad in [hello(0), old, vec![1, 2]] {
        let fake = Fake::logged_in();
        let (game, welcome) = Game::connect(fake.clone(), router.clone(), bad, None).await;
        assert_eq!(welcome[0], welcome::REFUSED);
        assert!(fake.started.lock().unwrap().is_empty());
        game.server.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn playing_conflict_is_refused() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        conflict: true,
        ..Fake::default()
    });
    let router = Arc::new(Router::default());
    let (game, welcome) = Game::connect(fake, router, hello(480), None).await;
    let mut f = Fields::new(&welcome);
    assert_eq!(f.u8(), Some(welcome::REFUSED));
    assert_eq!(f.u64(), Some(0));
    assert_eq!(f.blob(), Some(&b"another client is playing"[..]));
    game.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn status_and_ownership_round_trip() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let mut expected = vec![1];
    expected.extend_from_slice(&SID.to_le_bytes());
    assert_eq!(game.ask(1, cmd::STATUS, &[]).await, (status::OK, expected));
    assert_eq!(
        game.ask(2, cmd::OWNERSHIP_TICKET, &[]).await,
        (status::OK, vec![0xAA, 0xBB])
    );
    assert_eq!(game.ask(3, 0x7F, &[]).await.0, status::UNSUPPORTED);
    game.hang_up().await;
}

#[tokio::test]
async fn unowned_app_fails() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(70), None).await;
    let (code, body) = game.ask(1, cmd::OWNERSHIP_TICKET, &[]).await;
    assert_eq!(code, status::FAILED);
    assert_eq!(body, b"app 70 not owned");
    game.hang_up().await;
}

#[tokio::test]
async fn lost_session_fails_closed() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    let (code, _) = game.ask(1, cmd::OWNERSHIP_TICKET, &[]).await;
    assert_eq!(code, status::NO_SESSION);
    let (code, body) = game.ask(2, cmd::STATUS, &[]).await;
    assert_eq!((code, body[0]), (status::OK, 0));
    game.hang_up().await;
}

#[tokio::test]
async fn auth_ticket_create_push_cancel() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;

    let mut body = vec![ticket_kind::SESSION];
    put_blob(&mut body, b"");
    let (code, reply) = game.ask(1, cmd::CREATE_AUTH_TICKET, &body).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&reply);
    assert_eq!(f.u32(), Some(101));
    assert_eq!(f.u32(), Some(0xDEAD_BEEF));
    assert_eq!(f.u8(), Some(1));
    assert_eq!(f.blob(), Some(&[1u8, 2, 3][..]));

    let event = TicketAuthEvent {
        handle: Some(101),
        steam_id: SID,
        owner_steam_id: SID,
        game_id: 480,
        ticket_crc: 0xDEAD_BEEF,
        estate: 3,
        response: 0,
    };
    let stray = TicketAuthEvent {
        handle: Some(555),
        ..event.clone()
    };
    fake.events.lock().unwrap().extend([stray, event.clone()]);
    router.dispatch(fake.ticket_events().await);
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(payload, ticket_auth_payload(101, &event));

    // Foreign handles are not cancelled.
    let (code, found) = game
        .ask(2, cmd::CANCEL_AUTH_TICKET, &555u32.to_le_bytes())
        .await;
    assert_eq!((code, found), (status::OK, vec![0]));
    let (code, found) = game
        .ask(3, cmd::CANCEL_AUTH_TICKET, &101u32.to_le_bytes())
        .await;
    assert_eq!((code, found), (status::OK, vec![1]));
    assert!(router.is_empty());
    assert_eq!(*fake.cancelled.lock().unwrap(), vec![101]);
    game.hang_up().await;
}

#[tokio::test]
async fn web_api_identity_and_disconnect_cleanup() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let mut body = vec![ticket_kind::WEB_API];
    put_blob(&mut body, b"svc");
    let (code, reply) = game.ask(1, cmd::CREATE_AUTH_TICKET, &body).await;
    assert_eq!((code, &reply[..4]), (status::OK, &200u32.to_le_bytes()[..]));
    let (code, _) = game.ask(2, cmd::CREATE_AUTH_TICKET, &[9]).await;
    assert_eq!(code, status::MALFORMED);
    assert!(!router.is_empty());
    game.hang_up().await;
    assert!(router.is_empty());
    assert_eq!(*fake.cancelled.lock().unwrap(), vec![200]);
    assert_eq!(*fake.stopped.lock().unwrap(), vec![7]);
}

#[tokio::test]
async fn malformed_request_keeps_connection() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    proto::write_frame(&mut game.stream, proto::C_SW_REQUEST, &[5, 0, 0, 0])
        .await
        .unwrap();
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_RESPONSE);
    assert_eq!(&payload[..5], &[5, 0, 0, 0, status::MALFORMED]);
    assert_eq!(game.ask(6, cmd::STATUS, &[]).await.0, status::OK);
    game.hang_up().await;
}

#[tokio::test]
async fn ownership_for_other_apps_uses_request_app() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(70), None).await;
    let (code, body) = game.ask_for(1, 480, cmd::OWNERSHIP_TICKET, &[]).await;
    assert_eq!((code, body), (status::OK, vec![0xAA, 0xBB]));
    assert_eq!(
        game.ask(2, cmd::OWNERSHIP_TICKET, &[]).await.0,
        status::FAILED
    );
    game.hang_up().await;
}

#[tokio::test]
async fn encrypted_ticket_issued_refused_failed() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game.ask(1, cmd::ENCRYPTED_APP_TICKET, b"data").await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.i32(), Some(1));
    assert_eq!(f.blob(), Some(&b"data"[..]));
    let (code, body) = game.ask_for(2, 70, cmd::ENCRYPTED_APP_TICKET, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.i32(), f.blob()), (Some(15), Some(&[][..])));
    let (code, body) = game.ask_for(3, 9, cmd::ENCRYPTED_APP_TICKET, &[]).await;
    assert_eq!((code, body), (status::FAILED, b"Steam timed out".to_vec()));
    game.hang_up().await;
}

#[tokio::test]
async fn dlc_app_and_session_info() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game.ask(1, cmd::DLC_LIST, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u32(), Some(2));
    let flags = dlc_flag::AVAILABLE | dlc_flag::CONTENT_READY;
    assert_eq!(
        (f.u32(), f.u8(), f.blob()),
        (Some(1001), Some(flags), Some(&b"Soundtrack"[..]))
    );
    let flags = dlc_flag::DISABLED;
    assert_eq!(
        (f.u32(), f.u8(), f.blob()),
        (Some(1002), Some(flags), Some(&[][..]))
    );
    assert!(f.rest().is_empty());
    assert_eq!(
        game.ask_for(2, 70, cmd::DLC_LIST, &[]).await.0,
        status::FAILED
    );

    let (code, body) = game.ask(3, cmd::APP_INFO, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u32(), Some(77));
    assert_eq!(f.blob(), Some(&b"/games/Spacewar"[..]));
    assert_eq!(f.blob(), Some(&b"german"[..]));
    let (_, body) = game.ask_for(4, 70, cmd::APP_INFO, &[]).await;
    let mut f = Fields::new(&body);
    assert_eq!((f.u32(), f.blob()), (Some(0), Some(&[][..])));

    let (code, body) = game.ask(5, cmd::SESSION_INFO, &[]).await;
    assert_eq!(
        (code, body),
        (status::OK, session_info_body(1_800_000_000, "DE"))
    );
    game.hang_up().await;
}

#[tokio::test]
async fn licensing_needs_a_session() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    for (id, command) in [
        cmd::ENCRYPTED_APP_TICKET,
        cmd::DLC_LIST,
        cmd::APP_INFO,
        cmd::SESSION_INFO,
        cmd::CLOUD_INFO,
    ]
    .into_iter()
    .enumerate()
    {
        let (code, _) = game.ask(id as u32, command, &[]).await;
        assert_eq!(code, status::NO_SESSION, "command {command}");
    }
    game.hang_up().await;
}

/// Same bytes the .so tests use.
#[test]
fn wire_golden_bytes() {
    assert_eq!(
        Hello::parse(&[1, 0, 0, 0, 0xE0, 1, 0, 0, 0x39, 0x30, 0, 0]),
        Some(Hello {
            version: 1,
            app_id: 480,
            pid: 12345
        })
    );
    let req = [9, 0, 0, 0, 0xE0, 1, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 2, 0xAB];
    assert_eq!(
        Request::parse(&req),
        Some(Request {
            id: 9,
            app_id: 480,
            pipe: 2,
            user: 3,
            command: cmd::OWNERSHIP_TICKET,
            body: vec![0xAB],
        })
    );
    assert_eq!(
        welcome_payload(welcome::OK, 0x0110_0001_0000_0002, "hi"),
        [0, 2, 0, 0, 0, 1, 0, 0x10, 1, 2, 0, 0, 0, b'h', b'i']
    );
    assert_eq!(
        response_payload(9, status::FAILED, b"x"),
        [9, 0, 0, 0, 1, b'x']
    );
    let ticket = AuthSessionTicket {
        handle: 5,
        app_id: 480,
        crc: 6,
        ticket: vec![7],
        acknowledged: false,
    };
    assert_eq!(
        auth_ticket_body(&ticket),
        [5, 0, 0, 0, 6, 0, 0, 0, 0, 1, 0, 0, 0, 7]
    );
    assert_eq!(
        encrypted_ticket_body(&EncryptedTicketOutcome::Issued(vec![7])),
        [1, 0, 0, 0, 1, 0, 0, 0, 7]
    );
    let dlc = DlcInfo {
        app_id: 1001,
        name: Some("A".into()),
        content_ready: true,
        disabled: false,
    };
    assert_eq!(
        dlc_list_body(&[dlc]),
        [1, 0, 0, 0, 0xE9, 3, 0, 0, 3, 1, 0, 0, 0, b'A']
    );
    let info = AppInstallInfo {
        build_id: 5,
        install_dir: Some("/g".into()),
        language: Some("de".into()),
        beta: None,
        depots: vec![7],
    };
    assert_eq!(
        app_info_body(&info),
        [
            5, 0, 0, 0, 2, 0, 0, 0, b'/', b'g', 2, 0, 0, 0, b'd', b'e', 0, 0, 0, 0, 1, 0, 0, 0, 7,
            0, 0, 0
        ]
    );
    let beta = AppInstallInfo {
        beta: Some("b".into()),
        ..info
    };
    assert_eq!(app_info_body(&beta)[16..21], [1, 0, 0, 0, b'b']);
    assert_eq!(
        session_info_body(0x0102_0304, "US"),
        [4, 3, 2, 1, 2, 0, 0, 0, b'U', b'S']
    );
}

#[tokio::test]
async fn offline_cached_ticket_admits_game() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, welcome) = Game::connect(fake.clone(), router, hello(480), None).await;
    assert_eq!(welcome, welcome_payload(welcome::OK, SID, OFFLINE_WELCOME));
    // Nothing reported to Steam.
    assert!(fake.started.lock().unwrap().is_empty());
    assert_eq!(
        game.ask(1, cmd::OWNERSHIP_TICKET, &[]).await,
        (status::OK, vec![0xCC])
    );
    let (code, body) = game.ask(2, cmd::STATUS, &[]).await;
    assert_eq!((code, body[0]), (status::OK, 0));
    game.hang_up().await;
    assert!(fake.stopped.lock().unwrap().is_empty());
}

#[tokio::test]
async fn offline_fails_closed_for_everything_else() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let mut body = vec![ticket_kind::SESSION];
    put_blob(&mut body, b"");
    assert_eq!(
        game.ask(1, cmd::CREATE_AUTH_TICKET, &body).await,
        (status::NO_SESSION, b"offline".to_vec())
    );
    let (code, _) = game
        .ask(2, cmd::CANCEL_AUTH_TICKET, &1u32.to_le_bytes())
        .await;
    assert_eq!(code, status::NO_SESSION);
    assert_eq!(game.ask(3, 0x7F, &[]).await.0, status::UNSUPPORTED);
    assert_eq!(
        game.ask(4, cmd::CLOUD_INFO, &[]).await.0,
        status::NO_SESSION
    );
    assert!(router.is_empty());
    game.hang_up().await;
    assert!(fake.cancelled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn offline_without_cached_ticket_is_refused() {
    let fake = offline(&[(70, vec![1])]);
    let router = Arc::new(Router::default());
    let (game, welcome) = Game::connect(fake.clone(), router, hello(480), None).await;
    assert_eq!(welcome[0], welcome::NO_SESSION);
    assert!(fake.started.lock().unwrap().is_empty());
    game.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn offline_other_app_needs_its_own_ticket() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let mut req = request(1, cmd::OWNERSHIP_TICKET, &[]);
    req[4..8].copy_from_slice(&70u32.to_le_bytes());
    proto::write_frame(&mut game.stream, proto::C_SW_REQUEST, &req)
        .await
        .unwrap();
    let (_, payload) = game.next().await;
    assert_eq!(payload[4], status::FAILED);
    game.hang_up().await;
}

#[tokio::test]
async fn offline_connection_stays_cache_only() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = Some(SID);
    assert_eq!(
        game.ask(1, cmd::OWNERSHIP_TICKET, &[]).await,
        (status::OK, vec![0xCC])
    );
    game.hang_up().await;
    assert!(fake.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cloud_info_round_trip() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game.ask(1, cmd::CLOUD_INFO, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u8(), Some(cloud_flag::ENABLED));
    let dir = format!("/cloud/{SID}/480/remote");
    assert_eq!(f.blob(), Some(dir.as_bytes()));
    game.hang_up().await;

    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(70), None).await;
    assert_eq!(game.ask(1, cmd::CLOUD_INFO, &[]).await.0, status::FAILED);
    game.hang_up().await;
}

const LOBBY: u64 = 109_775_240_000_000_001;

fn sample_lobby() -> LobbyState {
    LobbyState {
        lobby: LOBBY,
        owner: SID,
        max_members: 4,
        lobby_type: 2,
        flags: 0,
        num_members: 1,
        metadata: vec![("mode".into(), "ctf".into())],
        members: vec![aurelia::steam_client::lobbies::LobbyMember {
            steam_id: SID,
            name: "Owner".into(),
            metadata: Vec::new(),
        }],
    }
}

#[tokio::test]
async fn lobby_create_join_list_and_leave_on_disconnect() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let mut body = 2i32.to_le_bytes().to_vec();
    body.extend_from_slice(&4i32.to_le_bytes());
    let (code, reply) = game.ask(1, lobby::cmd::CREATE, &body).await;
    assert_eq!(code, status::OK);
    assert_eq!(reply, lobby::created_body(1, LOBBY));

    let (code, reply) = game.ask(2, lobby::cmd::JOIN, &LOBBY.to_le_bytes()).await;
    assert_eq!(code, status::OK);
    assert_eq!(reply, lobby::joined_body(1, &sample_lobby()));
    let (code, _) = game.ask(3, lobby::cmd::JOIN, &5u64.to_le_bytes()).await;
    assert_eq!(code, status::FAILED);

    let mut list = 10i32.to_le_bytes().to_vec();
    list.extend_from_slice(&1u32.to_le_bytes());
    put_blob(&mut list, b"mode");
    put_blob(&mut list, b"ctf");
    list.extend_from_slice(&0i32.to_le_bytes());
    list.extend_from_slice(&0i32.to_le_bytes());
    let (code, reply) = game.ask(4, lobby::cmd::LIST, &list).await;
    assert_eq!(code, status::OK);
    assert_eq!(reply, lobby::list_body(1, &[sample_lobby()]));
    assert_eq!(
        game.ask(5, lobby::cmd::LIST, &[1]).await.0,
        status::MALFORMED
    );
    game.hang_up().await;
    assert_eq!(*fake.left.lock().unwrap(), vec![LOBBY]);
    let calls = fake.lobby_calls.lock().unwrap().join("|");
    assert!(calls.contains("create 2 4"), "{calls}");
    assert!(calls.contains("list 10"), "{calls}");
}

#[tokio::test]
async fn lobby_data_chat_and_pushes() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let mut update = LOBBY.to_le_bytes().to_vec();
    update.extend_from_slice(&SID.to_le_bytes());
    for v in [4i32, 2, 0] {
        update.extend_from_slice(&v.to_le_bytes());
    }
    lobby::put_metadata(&mut update, &vec![("ready".into(), "1".into())]);
    assert_eq!(
        game.ask(1, lobby::cmd::SET_DATA, &update).await.0,
        status::OK
    );
    let mut chat = LOBBY.to_le_bytes().to_vec();
    chat.extend_from_slice(b"hi");
    assert_eq!(game.ask(2, lobby::cmd::CHAT, &chat).await.0, status::OK);
    let req = game
        .ask(3, lobby::cmd::REQUEST_DATA, &LOBBY.to_le_bytes())
        .await;
    assert_eq!(req.0, status::OK);
    let calls = fake.lobby_calls.lock().unwrap().join("|");
    assert!(calls.contains("member: 76561197960287930"), "{calls}");
    assert!(
        calls.contains("chat 109775240000000001 [104, 105]"),
        "{calls}"
    );

    let event = LobbyEvent::Chat {
        lobby: LOBBY,
        sender: SID,
        message: b"yo".to_vec(),
    };
    let tx = fake.lobby_tx.lock().unwrap().clone().unwrap();
    tx.send(event.clone()).unwrap();
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(payload, lobby::event_payload(&event));
    game.hang_up().await;
    assert!(fake.left.lock().unwrap().is_empty());
}

#[tokio::test]
async fn lobbies_need_a_session() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let (code, _) = game.ask(1, lobby::cmd::JOIN, &LOBBY.to_le_bytes()).await;
    assert_eq!(code, status::NO_SESSION);
    assert!(fake.lobby_tx.lock().unwrap().is_none());
    game.hang_up().await;
}

#[test]
fn cloud_info_golden_bytes() {
    let info = RemoteStorageInfo {
        enabled: true,
        writable: true,
        remote_dir: "/r".into(),
    };
    assert_eq!(cloud_info_body(&info), [3, 2, 0, 0, 0, b'/', b'r']);
}

#[test]
fn lobby_push_golden_bytes() {
    let left = LobbyEvent::Left { lobby: 1, user: 2 };
    assert_eq!(
        lobby::event_payload(&left),
        [62, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]
    );
    let state = LobbyState {
        lobby: 1,
        owner: 2,
        max_members: 3,
        lobby_type: 2,
        flags: 0,
        num_members: 0,
        metadata: vec![("k".into(), "v".into())],
        members: Vec::new(),
    };
    let mut out = Vec::new();
    lobby::put_state(&mut out, &state);
    assert_eq!(
        out,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, b'k', 1, 0, 0, 0, b'v', 0, 0, 0, 0
        ]
    );
}

#[tokio::test]
async fn user_stats_flag_writes_only_for_self() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    let (code, body) = game.ask(1, cmd::USER_STATS, &0u64.to_le_bytes()).await;
    assert_eq!(
        (code, body),
        (status::OK, user_stats_body(&sample_stats(SID), false))
    );
    let other = 76_561_197_960_287_999u64;
    let (code, body) = game.ask(2, cmd::USER_STATS, &other.to_le_bytes()).await;
    assert_eq!(
        (code, body),
        (status::OK, user_stats_body(&sample_stats(other), false))
    );
    assert_eq!(
        game.ask(3, cmd::USER_STATS, &[1]).await.0,
        status::MALFORMED
    );
    let (code, _) = game
        .ask_for(4, 70, cmd::USER_STATS, &0u64.to_le_bytes())
        .await;
    assert_eq!(code, status::FAILED);
    game.hang_up().await;

    let (mut game, _) = Game::connect(with_writes(), router, hello(480), None).await;
    let (_, body) = game.ask(1, cmd::USER_STATS, &0u64.to_le_bytes()).await;
    assert_eq!(body[8], stats_flag::WRITES);
    let (_, body) = game.ask(2, cmd::USER_STATS, &other.to_le_bytes()).await;
    assert_eq!(body[8], 0, "never for other users");
    game.hang_up().await;
}

fn store_body(crc: u32, reset: bool, changes: &[(u32, u32)]) -> Vec<u8> {
    let mut out = crc.to_le_bytes().to_vec();
    out.push(u8::from(reset));
    out.extend_from_slice(&(changes.len() as u32).to_le_bytes());
    for (id, value) in changes {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn kv_body(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut out = (pairs.len() as u32).to_le_bytes().to_vec();
    for (k, v) in pairs {
        put_blob(&mut out, k.as_bytes());
        put_blob(&mut out, v.as_bytes());
    }
    out
}

#[tokio::test]
async fn store_stats_needs_the_switch() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let body = store_body(0xC0, false, &[(1, 5)]);
    let (code, reply) = game.ask(1, cmd::STORE_STATS, &body).await;
    assert_eq!(
        (code, reply),
        (status::FAILED, b"stats writes are off".to_vec())
    );
    assert!(fake.stored.lock().unwrap().is_empty());
    game.hang_up().await;

    let fake = with_writes();
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let body = store_body(0xC0, true, &[(1, 5), (99, 3)]);
    let (code, reply) = game.ask(1, cmd::STORE_STATS, &body).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&reply);
    assert_eq!((f.i32(), f.u32(), f.u32()), (Some(1), Some(0xC1), Some(1)));
    assert_eq!((f.u32(), f.u32()), (Some(99), Some(0)));
    assert_eq!(
        *fake.stored.lock().unwrap(),
        vec![(480, 0xC0, true, vec![(1, 5), (99, 3)])]
    );
    let mut bad = store_body(0, false, &[(1, 5)]);
    bad.push(0);
    assert_eq!(
        game.ask(2, cmd::STORE_STATS, &bad).await.0,
        status::MALFORMED
    );
    let huge = [0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
    assert_eq!(
        game.ask(3, cmd::STORE_STATS, &huge).await.0,
        status::MALFORMED
    );
    game.hang_up().await;
}

#[tokio::test]
async fn friends_snapshot_on_the_wire() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game.ask(1, cmd::FRIENDS, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.blob(), Some(&b"Me"[..]));
    assert_eq!(f.u32(), Some(1));
    assert_eq!(f.u32(), Some(1));
    assert_eq!(f.u64(), Some(SID + 1));
    assert_eq!((f.u32(), f.u32(), f.u32()), (Some(3), Some(3), Some(480)));
    assert_eq!(f.blob(), Some(&b"Pal"[..]));
    assert!(f.rest().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn rich_presence_set_for_connected_app_only() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let body = kv_body(&[("status", "In menu"), ("steam_display", "#Menu")]);
    let mut req = request(1, cmd::SET_RICH_PRESENCE, &body);
    req[4..8].copy_from_slice(&70u32.to_le_bytes());
    proto::write_frame(&mut game.stream, proto::C_SW_REQUEST, &req)
        .await
        .unwrap();
    let (_, payload) = game.next().await;
    assert_eq!(payload[4], status::OK);
    let set = fake.presence.lock().unwrap().clone();
    assert_eq!(set.len(), 1);
    assert_eq!(set[0].0, 480, "other apps are not ours");
    assert_eq!(
        set[0].1[1],
        ("steam_display".to_string(), "#Menu".to_string())
    );
    game.hang_up().await;
}

#[tokio::test]
async fn rich_presence_limits_are_enforced() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let long_key = "k".repeat(65);
    let long_value = "v".repeat(257);
    let many: Vec<(String, String)> = (0..31).map(|i| (format!("k{i}"), "v".into())).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let bad = [
        kv_body(&[(&long_key, "v")]),
        kv_body(&[("k", &long_value)]),
        kv_body(&[("", "v")]),
        kv_body(&[("a", "1"), ("a", "2")]),
        kv_body(&many),
        vec![1, 0, 0, 0],
    ];
    for (i, body) in bad.iter().enumerate() {
        let (code, _) = game.ask(i as u32 + 1, cmd::SET_RICH_PRESENCE, body).await;
        assert_eq!(code, status::MALFORMED, "case {i}");
    }
    assert_eq!(
        game.ask(9, cmd::SET_RICH_PRESENCE, &kv_body(&[])).await.0,
        status::OK,
        "clearing is allowed"
    );
    assert_eq!(fake.presence.lock().unwrap().len(), 1);
    game.hang_up().await;
}

#[tokio::test]
async fn quick_updates_keep_their_order() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    for (id, key) in [(1, "slow"), (2, "fast")] {
        let req = request(id, cmd::SET_RICH_PRESENCE, &kv_body(&[(key, "x")]));
        proto::write_frame(&mut game.stream, proto::C_SW_REQUEST, &req)
            .await
            .unwrap();
    }
    for _ in 0..2 {
        game.next().await;
    }
    let set = fake.presence.lock().unwrap().clone();
    let keys: Vec<_> = set.iter().map(|(_, pairs)| pairs[0].0.as_str()).collect();
    assert_eq!(keys, ["slow", "fast"]);
    game.hang_up().await;
}

#[tokio::test]
async fn friend_rich_presence_round_trip() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game
        .ask(1, cmd::FRIEND_RICH_PRESENCE, &(SID + 1).to_le_bytes())
        .await;
    assert_eq!((code, body), (status::OK, kv_body(&[("status", "Lobby")])));
    let (code, _) = game
        .ask(2, cmd::FRIEND_RICH_PRESENCE, &(SID + 9).to_le_bytes())
        .await;
    assert_eq!(code, status::FAILED);
    assert_eq!(
        game.ask(3, cmd::FRIEND_RICH_PRESENCE, &[1]).await.0,
        status::MALFORMED
    );
    game.hang_up().await;
}

#[tokio::test]
async fn stats_need_a_session() {
    let fake = with_writes();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    let (code, _) = game.ask(1, cmd::USER_STATS, &0u64.to_le_bytes()).await;
    assert_eq!(code, status::NO_SESSION);
    let (code, _) = game
        .ask(2, cmd::STORE_STATS, &store_body(0, false, &[]))
        .await;
    assert_eq!(code, status::NO_SESSION);
    assert!(fake.stored.lock().unwrap().is_empty());
    game.hang_up().await;
}

/// Same bytes the .so tests use.
#[test]
fn stats_golden_bytes() {
    use aurelia::steam_client::user_stats::{Achievement, Stat};
    let stats = UserStats {
        eresult: 1,
        crc: 2,
        stats: vec![Stat {
            id: 3,
            name: "K".into(),
            kind: 2,
            value: 4,
        }],
        achievements: vec![Achievement {
            block: 5,
            bit: 6,
            name: "A".into(),
            display_name: "B".into(),
            description: "C".into(),
            hidden: true,
            unlock_time: 7,
        }],
    };
    assert_eq!(
        user_stats_body(&stats, true),
        [
            1, 0, 0, 0, 2, 0, 0, 0, 1, //
            1, 0, 0, 0, 3, 0, 0, 0, 2, 4, 0, 0, 0, 1, 0, 0, 0, b'K', //
            1, 0, 0, 0, 5, 0, 0, 0, 6, 7, 0, 0, 0, 1, //
            1, 0, 0, 0, b'A', 1, 0, 0, 0, b'B', 1, 0, 0, 0, b'C',
        ]
    );
    assert_eq!(
        parse_store_request(&[9, 0, 0, 0, 1, 1, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]),
        Some((9, true, vec![(3, 4)]))
    );
    let outcome = StoreOutcome {
        eresult: 1,
        crc: 2,
        reverted: vec![(3, 4)],
    };
    assert_eq!(
        store_outcome_body(&outcome),
        [1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]
    );
}

#[tokio::test]
async fn open_url_accepts_web_pages_only() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let url = |u: &str| {
        let mut out = Vec::new();
        put_blob(&mut out, u.as_bytes());
        out
    };
    let page = "https://store.steampowered.com/app/480";
    assert_eq!(
        game.ask(1, cmd::OPEN_URL, &url(page)).await,
        (status::OK, vec![1])
    );
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://a b",
        "steam://run/1",
    ] {
        assert_eq!(
            game.ask(2, cmd::OPEN_URL, &url(bad)).await.0,
            status::MALFORMED,
            "{bad}"
        );
    }
    assert_eq!(*fake.opened.lock().unwrap(), vec![page.to_string()]);
    game.hang_up().await;
}

#[tokio::test]
async fn ugc_queries_parse_and_answer() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let bodies = [
        ugc_query_body(ugc_kind::ALL_PAGE, 2, "", &["Maps"], &[]),
        ugc_query_body(ugc_kind::ALL_CURSOR, 0, "abc", &[], &[]),
        ugc_query_body(ugc_kind::DETAILS, 0, "", &[], &[42, 43]),
        ugc_query_body(ugc_kind::SUBSCRIBED, 3, "", &[], &[]),
    ];
    for (i, body) in bodies.iter().enumerate() {
        let (code, reply) = game.ask(i as u32, cmd::UGC_QUERY, body).await;
        assert_eq!((code, reply), (status::OK, ugc_page_body(&sample_page())));
    }
    assert_eq!(
        *fake.queries.lock().unwrap(),
        vec![
            UgcQuery::All {
                query_type: 3,
                page: 2,
                cursor: None,
                search: "castle".into(),
                tags: vec!["Maps".into()],
                excluded: Vec::new(),
            },
            UgcQuery::All {
                query_type: 3,
                page: 0,
                cursor: Some("abc".into()),
                search: "castle".into(),
                tags: Vec::new(),
                excluded: Vec::new(),
            },
            UgcQuery::Details(vec![42, 43]),
            UgcQuery::Subscribed { page: 3 },
        ]
    );
    let mut bad = ugc_query_body(9, 0, "", &[], &[]);
    assert_eq!(game.ask(9, cmd::UGC_QUERY, &bad).await.0, status::MALFORMED);
    bad = ugc_query_body(ugc_kind::DETAILS, 0, "", &[], &[]);
    bad.truncate(bad.len() - 4);
    bad.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        game.ask(10, cmd::UGC_QUERY, &bad).await.0,
        status::MALFORMED
    );
    let body = ugc_query_body(ugc_kind::ALL_PAGE, 1, "", &[], &[]);
    assert_eq!(
        game.ask_for(11, 70, cmd::UGC_QUERY, &body).await.0,
        status::FAILED
    );
    game.hang_up().await;
}

#[tokio::test]
async fn offline_friends_fail_closed() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    for command in [
        cmd::FRIENDS,
        cmd::SET_RICH_PRESENCE,
        cmd::FRIEND_RICH_PRESENCE,
        cmd::OPEN_URL,
    ] {
        assert_eq!(game.ask(1, command, &[]).await.0, status::NO_SESSION);
    }
    assert!(fake.presence.lock().unwrap().is_empty());
    game.hang_up().await;
}

fn purchase(order_id: u64) -> MicroTxnRequest {
    MicroTxnRequest {
        app_id: 480,
        order_id,
        trans_id: order_id + 7,
    }
}

#[test]
fn microtxn_payloads_on_the_wire() {
    let request = purchase(0x0102_0304_0506_0708);
    let mut f_bytes = microtxn_pending_payload(&request);
    assert_eq!(f_bytes.remove(0), push::MICROTXN_PENDING);
    let mut f = Fields::new(&f_bytes);
    assert_eq!(f.u32(), Some(480));
    assert_eq!(f.u64(), Some(0x0102_0304_0506_0708));
    assert_eq!(f.blob(), Some(request.approval_url().as_bytes()));
    assert_eq!(
        microtxn_result_payload(&request, true),
        [81, 0xE0, 1, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 1]
    );
}

#[tokio::test]
async fn purchase_decisions_reach_the_game() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    // Wait for registration.
    let ready = tokio::time::Instant::now() + Duration::from_secs(5);
    while router.push_to_app(480, &[0xFF]) == 0 {
        assert!(tokio::time::Instant::now() < ready, "game not registered");
        tokio::task::yield_now().await;
    }
    let (kind, probe) = game.next().await;
    assert_eq!((kind, probe), (proto::C_SW_PUSH, vec![0xFF]));

    microtxn::record(purchase(70_000_001));
    let decided = microtxn_decide(&router, 70_000_001, true).unwrap();
    assert_eq!(decided.order_id, 70_000_001);
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(
        payload,
        microtxn_result_payload(&purchase(70_000_001), true)
    );
    assert!(
        microtxn_decide(&router, 70_000_001, true).is_err(),
        "taken once"
    );

    game.hang_up().await;
    assert_eq!(router.push_to_app(480, &[0xFF]), 0);
    microtxn::record(purchase(70_000_002));
    assert!(microtxn_decide(&router, 70_000_002, false).is_err());
    assert!(
        microtxn::pending().iter().any(|p| p.order_id == 70_000_002),
        "kept for a retry"
    );
    let _ = microtxn::take(70_000_002);
}

#[tokio::test]
async fn offline_games_get_no_purchases() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    tokio::task::yield_now().await;
    assert_eq!(router.push_to_app(480, &[0xFF]), 0);
    game.hang_up().await;
}

#[tokio::test]
async fn offline_serves_local_app_info_and_saved_dlc() {
    let fake = offline(&[(480, vec![0xCC]), (70, vec![0xDD])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let info = AppInstallInfo {
        build_id: 481,
        install_dir: Some("/games/offline".into()),
        language: Some("french".into()),
        beta: None,
        depots: Vec::new(),
    };
    assert_eq!(
        game.ask(1, cmd::APP_INFO, &[]).await,
        (status::OK, app_info_body(&info))
    );
    let dlcs = vec![DlcInfo {
        app_id: 1001,
        name: Some("Saved".into()),
        content_ready: true,
        disabled: false,
    }];
    assert_eq!(
        game.ask(2, cmd::DLC_LIST, &[]).await,
        (status::OK, dlc_list_body(&dlcs))
    );
    assert_eq!(
        game.ask(3, cmd::SESSION_INFO, &[]).await.0,
        status::NO_SESSION
    );
    game.hang_up().await;

    // No saved DLC list.
    let (mut game, _) = Game::connect(fake, router, hello(70), None).await;
    assert_eq!(game.ask(1, cmd::DLC_LIST, &[]).await.0, status::NO_SESSION);
    assert_eq!(game.ask(2, cmd::APP_INFO, &[]).await.0, status::OK);
    game.hang_up().await;
}

#[tokio::test]
async fn ugc_subscriptions_and_state() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    for id in [42u64, 43] {
        let (code, _) = game.ask(1, cmd::UGC_SUBSCRIBE, &id.to_le_bytes()).await;
        assert_eq!(code, status::OK);
    }
    let (code, _) = game
        .ask(2, cmd::UGC_UNSUBSCRIBE, &43u64.to_le_bytes())
        .await;
    assert_eq!(code, status::OK);
    let (code, body) = game.ask(3, cmd::UGC_SUBSCRIBED, &[]).await;
    let mut expected = 1u32.to_le_bytes().to_vec();
    expected.extend_from_slice(&42u64.to_le_bytes());
    assert_eq!((code, body), (status::OK, expected));
    assert_eq!(
        game.ask(4, cmd::UGC_SUBSCRIBE, &[1]).await.0,
        status::MALFORMED
    );

    let (code, body) = game.ask(5, cmd::UGC_ITEM_STATE, &42u64.to_le_bytes()).await;
    let state = fake.ugc_state(480, 42).await.unwrap();
    assert_eq!((code, body), (status::OK, ugc_state_body(&state, None)));
    game.hang_up().await;
}

#[tokio::test]
async fn ugc_download_pushes_result() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let mut body = 42u64.to_le_bytes().to_vec();
    body.push(1);
    assert_eq!(game.ask(1, cmd::UGC_DOWNLOAD, &body).await.0, status::OK);
    assert_eq!(
        game.next().await,
        (proto::C_SW_PUSH, ugc_downloaded_payload(480, 42, 1))
    );
    let mut body = 13u64.to_le_bytes().to_vec();
    body.push(0);
    assert_eq!(game.ask(2, cmd::UGC_DOWNLOAD, &body).await.0, status::OK);
    assert_eq!(
        game.next().await,
        (proto::C_SW_PUSH, ugc_downloaded_payload(480, 13, 2))
    );
    assert!(UGC_DOWNLOADS.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn ugc_needs_a_session() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    for command in [
        cmd::UGC_QUERY,
        cmd::UGC_SUBSCRIBE,
        cmd::UGC_UNSUBSCRIBE,
        cmd::UGC_SUBSCRIBED,
        cmd::UGC_ITEM_STATE,
        cmd::UGC_DOWNLOAD,
    ] {
        let (code, _) = game
            .ask(u32::from(command), command, &42u64.to_le_bytes())
            .await;
        assert_eq!(code, status::NO_SESSION, "command {command}");
    }
    game.hang_up().await;
}

/// Same bytes the .so tests use.
#[test]
fn ugc_golden_bytes() {
    let mut item = Vec::new();
    put_ugc_item(&mut item, &sample_item());
    let mut expected = 42u64.to_le_bytes().to_vec();
    expected.extend_from_slice(&1i32.to_le_bytes());
    expected.extend_from_slice(&[0; 12]);
    expected.extend_from_slice(&[3, 0, 0, 0, b'M', b'a', b'p']);
    expected.extend_from_slice(&[0; 4]);
    expected.extend_from_slice(&[0; 8 + 12 + 2]);
    expected.extend_from_slice(&[4, 0, 0, 0, b'M', b'a', b'p', b's']);
    expected.extend_from_slice(&999u64.to_le_bytes());
    expected.extend_from_slice(&[0; 8 + 4 + 16 + 4 + 8]);
    expected.extend_from_slice(&0.5f32.to_bits().to_le_bytes());
    expected.extend_from_slice(&[0; 4]);
    expected.extend_from_slice(&[7, 0, 0, 0]);
    expected.extend_from_slice(b"{\"v\":2}");
    expected.extend_from_slice(&[1, 0, 0, 0, 4, 0, 0, 0, b'm', b'o', b'd', b'e']);
    expected.extend_from_slice(&[3, 0, 0, 0, b'c', b't', b'f', 1, 0, 0, 0, 11, 0, 0, 0]);
    expected.extend_from_slice(b"dQw4w9WgXcQ");
    expected.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(item, expected);
    let state = UgcInstall {
        installed: true,
        needs_update: false,
        size: 5,
        timestamp: 6,
        folder: "/f".into(),
    };
    assert_eq!(
        ugc_state_body(&state, Some((1, 2))),
        [
            5, 5, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 2, 0, 0, 0, b'/', b'f', //
            1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0,
        ]
    );
    assert_eq!(
        ugc_downloaded_payload(480, 42, 1),
        [70, 0xE0, 1, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
    );
}

#[tokio::test]
async fn avatar_round_trip_and_failures() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let ask = |id: u64, size: u8| {
        let mut body = id.to_le_bytes().to_vec();
        body.push(size);
        body
    };
    let (code, body) = game.ask(1, cmd::AVATAR, &ask(SID + 1, 0)).await;
    assert_eq!(code, status::OK);
    let mut expected = 2u32.to_le_bytes().to_vec();
    expected.extend_from_slice(&2u32.to_le_bytes());
    expected.extend_from_slice(&[7; 16]);
    assert_eq!(body, expected);
    assert_eq!(
        game.ask(2, cmd::AVATAR, &ask(SID + 1, 2)).await.1.len(),
        8 + 36
    );
    assert_eq!(
        game.ask(3, cmd::AVATAR, &ask(SID + 9, 1)).await.0,
        status::FAILED
    );
    assert_eq!(
        game.ask(4, cmd::AVATAR, &ask(SID + 1, 7)).await.0,
        status::MALFORMED
    );
    game.hang_up().await;
}

#[test]
fn persona_push_payloads() {
    let event = PersonaEvent {
        steam_id: 7,
        flags: change::NAME | change::RICH_PRESENCE,
        app_id: 480,
    };
    let payloads = persona_payloads(&event);
    assert_eq!(
        payloads,
        vec![
            vec![100, 7, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0],
            vec![101, 7, 0, 0, 0, 0, 0, 0, 0, 0xE0, 1, 0, 0],
        ]
    );
    let only_rp = PersonaEvent {
        flags: change::RICH_PRESENCE,
        ..event
    };
    assert_eq!(persona_payloads(&only_rp).len(), 1);
}

#[tokio::test]
async fn persona_changes_reach_the_game() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let tx = fake.persona_tx.lock().unwrap().clone().unwrap();
    let event = PersonaEvent {
        steam_id: SID + 1,
        flags: change::STATUS,
        app_id: 0,
    };
    tx.send(event.clone()).unwrap();
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(vec![payload], persona_payloads(&event));
    game.hang_up().await;
}

#[tokio::test]
async fn offline_avatars_fail_closed() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let mut body = (SID + 1).to_le_bytes().to_vec();
    body.push(0);
    assert_eq!(game.ask(1, cmd::AVATAR, &body).await.0, status::NO_SESSION);
    game.hang_up().await;
}

#[tokio::test]
async fn offline_games_get_no_persona_pushes() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    assert!(fake.persona_tx.lock().unwrap().is_none());
    game.hang_up().await;
}

#[tokio::test]
async fn invites_reach_steam() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let mut body = 9u64.to_le_bytes().to_vec();
    put_blob(&mut body, b"+connect a");
    assert_eq!(game.ask(1, cmd::GAME_INVITE, &body).await.0, status::OK);
    let mut bad = 13u64.to_le_bytes().to_vec();
    put_blob(&mut bad, b"");
    let (code, why) = game.ask(2, cmd::GAME_INVITE, &bad).await;
    assert_eq!((code, why), (status::FAILED, b"not a friend".to_vec()));
    let mut lobby = 5u64.to_le_bytes().to_vec();
    lobby.extend_from_slice(&9u64.to_le_bytes());
    assert_eq!(game.ask(3, cmd::LOBBY_INVITE, &lobby).await.0, status::OK);
    assert_eq!(
        game.ask(4, cmd::LOBBY_INVITE, &[1]).await.0,
        status::MALFORMED
    );
    assert_eq!(
        game.ask(5, cmd::GAME_INVITE, &[1]).await.0,
        status::MALFORMED
    );
    assert_eq!(
        *fake.invites.lock().unwrap(),
        ["game 480 9 +connect a", "lobby 480 5 9"]
    );
    *fake.steam_id.lock().unwrap() = None;
    assert_eq!(
        game.ask(6, cmd::GAME_INVITE, &body).await.0,
        status::NO_SESSION
    );
    game.hang_up().await;
}

#[tokio::test]
async fn join_reaches_running_game_only() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    let target = JoinTarget::Connect("+connect 10.0.0.1".into());
    assert_eq!(join_running(&router, 480, 9, &target), 1);
    assert_eq!(
        game.next().await,
        (proto::C_SW_PUSH, join_payload(9, &target))
    );
    let lobby = JoinTarget::Lobby(5);
    assert_eq!(join_running(&router, 480, 9, &lobby), 1);
    assert_eq!(
        game.next().await,
        (proto::C_SW_PUSH, join_payload(9, &lobby))
    );
    assert_eq!(join_running(&router, 70, 9, &lobby), 0, "not running");
    game.hang_up().await;
    assert_eq!(join_running(&router, 480, 9, &lobby), 0, "game gone");
}

/// Same bytes the .so tests use.
#[test]
fn join_golden_bytes() {
    assert_eq!(
        join_payload(9, &JoinTarget::Connect("+c".into())),
        [95, 9, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, b'+', b'c']
    );
    assert_eq!(
        join_payload(9, &JoinTarget::Lobby(5)),
        [96, 5, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]
    );
}

#[tokio::test]
async fn ownership_appends_owner_on_request() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    // Old clients send no flags.
    assert_eq!(
        game.ask(1, cmd::OWNERSHIP_TICKET, &[]).await,
        (status::OK, vec![0xAA, 0xBB])
    );
    let flag = [ownership_flag::WITH_OWNER];
    let mut expected = vec![0xAA, 0xBB];
    expected.extend_from_slice(&LENDER.to_le_bytes());
    assert_eq!(
        game.ask(2, cmd::OWNERSHIP_TICKET, &flag).await,
        (status::OK, expected)
    );
    let (code, _) = game.ask_for(3, 70, cmd::OWNERSHIP_TICKET, &flag).await;
    assert_eq!(code, status::FAILED, "not owned stays a failure");
    game.hang_up().await;
}

#[test]
fn owner_trailer_bytes() {
    assert_eq!(
        ticket_with_owner(vec![1], Some(2)),
        [1, 2, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        ticket_with_owner(vec![1], None),
        [1, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}

#[tokio::test]
async fn offline_owner_is_unknown() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game
        .ask(1, cmd::OWNERSHIP_TICKET, &[ownership_flag::WITH_OWNER])
        .await;
    assert_eq!(
        (code, body),
        (status::OK, vec![0xCC, 0, 0, 0, 0, 0, 0, 0, 0])
    );
    game.hang_up().await;
}

/// Query body with the newer trailer.
fn ugc_user_query_body(account: u32, list: u32, excluded: &[&str]) -> Vec<u8> {
    let mut out = ugc_query_body(ugc_kind::USER, 2, "", &["Maps"], &[]);
    out.extend_from_slice(&(excluded.len() as u32).to_le_bytes());
    for t in excluded {
        put_blob(&mut out, t.as_bytes());
    }
    out.extend_from_slice(&account.to_le_bytes());
    out.extend_from_slice(&list.to_le_bytes());
    out
}

#[tokio::test]
async fn ugc_user_lists_and_excluded_tags() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let body = ugc_user_query_body(77, 0, &["NSFW"]);
    assert_eq!(game.ask(1, cmd::UGC_QUERY, &body).await.0, status::OK);
    let mut all = ugc_query_body(ugc_kind::ALL_PAGE, 1, "", &[], &[]);
    all.extend_from_slice(&1u32.to_le_bytes());
    put_blob(&mut all, b"Old");
    all.extend_from_slice(&[0; 8]);
    assert_eq!(game.ask(2, cmd::UGC_QUERY, &all).await.0, status::OK);
    let queries = fake.queries.lock().unwrap().clone();
    assert_eq!(
        queries[0],
        UgcQuery::User {
            account: 77,
            list: 0,
            page: 2,
            tags: vec!["Maps".into()],
            excluded: vec!["NSFW".into()],
        }
    );
    assert!(matches!(&queries[1], UgcQuery::All { excluded, .. } if excluded == &["Old"]));
    // Trailer must be complete.
    let mut cut = ugc_user_query_body(77, 0, &[]);
    cut.truncate(cut.len() - 2);
    assert_eq!(game.ask(3, cmd::UGC_QUERY, &cut).await.0, status::MALFORMED);
    game.hang_up().await;
}

#[test]
fn ugc_item_carries_extended_fields() {
    let mut out = Vec::new();
    put_ugc_item(&mut out, &sample_item());
    let tail_len = 4 + 7 + 4 + (4 + 4) + (4 + 3) + 4 + (4 + 11) + 4 + 4;
    let tail = &out[out.len() - tail_len..];
    let mut f = Fields::new(tail);
    assert_eq!(f.blob(), Some(&b"{\"v\":2}"[..]));
    assert_eq!(f.u32(), Some(1));
    assert_eq!(
        (f.blob(), f.blob()),
        (Some(&b"mode"[..]), Some(&b"ctf"[..]))
    );
    assert_eq!(f.u32(), Some(1));
    assert_eq!(f.blob(), Some(&b"dQw4w9WgXcQ"[..]));
    assert_eq!(f.blob(), Some(&b""[..]));
    assert_eq!(f.u32(), Some(1));
    assert!(f.rest().is_empty());
}

fn update_body(id: u64, fields: u8, tags: &[&str]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.push(fields);
    put_blob(&mut out, b"New title");
    put_blob(&mut out, b"Text");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for t in tags {
        put_blob(&mut out, t.as_bytes());
    }
    out
}

#[tokio::test]
async fn workshop_publishing_is_gated() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let create = 0u32.to_le_bytes();
    assert_eq!(
        game.ask(1, cmd::UGC_CREATE, &create).await.0,
        status::FAILED
    );
    let body = update_body(5, ugc_update::TITLE, &[]);
    assert_eq!(game.ask(2, cmd::UGC_UPDATE, &body).await.0, status::FAILED);
    assert!(fake.ugc_updates.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn workshop_create_and_update() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        publish: true,
        ..Fake::default()
    });
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let mut req = request(1, cmd::UGC_CREATE, &0u32.to_le_bytes());
    req[4..8].copy_from_slice(&70u32.to_le_bytes());
    proto::write_frame(&mut game.stream, proto::C_SW_REQUEST, &req)
        .await
        .unwrap();
    let (_, payload) = game.next().await;
    assert_eq!(payload[4], status::OK);
    assert_eq!(
        &payload[5..],
        &[&480_000u64.to_le_bytes()[..], &[1]].concat(),
        "connected app only"
    );
    assert_eq!(game.ask(2, cmd::UGC_CREATE, &[]).await.0, status::MALFORMED);

    let body = update_body(5, ugc_update::TITLE | ugc_update::TAGS, &["Maps"]);
    assert_eq!(
        game.ask(3, cmd::UGC_UPDATE, &body).await,
        (status::OK, Vec::new())
    );
    assert_eq!(
        *fake.ugc_updates.lock().unwrap(),
        vec![(
            480,
            ItemChanges {
                id: 5,
                title: Some("New title".into()),
                description: None,
                visibility: None,
                tags: Some(vec!["Maps".into()]),
                ..ItemChanges::default()
            }
        )]
    );
    let zero = update_body(0, ugc_update::TITLE, &[]);
    assert_eq!(
        game.ask(4, cmd::UGC_UPDATE, &zero).await.0,
        status::MALFORMED
    );
    game.hang_up().await;
}

fn find_body(create: bool, name: &str) -> Vec<u8> {
    let mut out = vec![u8::from(create)];
    out.extend_from_slice(&2i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    put_blob(&mut out, name.as_bytes());
    out
}

#[tokio::test]
async fn global_stats_and_percents() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    let (code, body) = game
        .ask(1, global::cmd::GLOBAL_STATS, &5u32.to_le_bytes())
        .await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.i32(), f.u32(), f.u32()), (Some(1), Some(100), Some(2)));
    assert_eq!((f.u32(), f.u32(), f.u32()), (Some(100), Some(1), Some(1)));
    assert_eq!(f.u64(), Some(-5i64 as u64));
    assert_eq!(
        game.ask(2, global::cmd::GLOBAL_STATS, &[1]).await.0,
        status::MALFORMED
    );
    let (code, body) = game.ask(3, global::cmd::ACHIEVEMENT_PERCENTS, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u32(), Some(1));
    assert_eq!(f.blob(), Some(&b"ACH_A"[..]));
    assert_eq!(f.u32(), Some(12.5f32.to_bits()));
    let (code, _) = game
        .ask_for(4, 70, global::cmd::ACHIEVEMENT_PERCENTS, &[])
        .await;
    assert_eq!(code, status::FAILED);
    let mut icon = vec![1];
    put_blob(&mut icon, b"ACH_A");
    let (code, body) = game.ask(5, global::cmd::ACHIEVEMENT_ICON, &icon).await;
    assert_eq!((code, body.len()), (status::OK, 12));
    icon[0] = 0;
    assert_eq!(
        game.ask(6, global::cmd::ACHIEVEMENT_ICON, &icon).await.0,
        status::FAILED
    );
    assert_eq!(
        game.ask(7, global::cmd::ACHIEVEMENT_ICON, &[1, 0, 0, 0, 0])
            .await
            .0,
        status::MALFORMED
    );
    game.hang_up().await;

    // Offline: never asks Steam.
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    assert_eq!(
        game.ask(1, global::cmd::GLOBAL_STATS, &0u32.to_le_bytes())
            .await
            .0,
        status::NO_SESSION
    );
    game.hang_up().await;
}

#[tokio::test]
async fn leaderboards_gate_writes() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let (code, body) = game
        .ask(1, global::cmd::LEADERBOARD_FIND, &find_body(true, "Best"))
        .await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    let ints: Vec<_> = (0..5).map(|_| f.i32().unwrap()).collect();
    assert_eq!(ints, vec![1, 77, 3, 2, 1]);
    assert_eq!(f.blob(), Some(&b"Best"[..]));
    assert_eq!(
        *fake.finds.lock().unwrap(),
        vec![("Best".to_string(), None)],
        "no create without writes"
    );
    assert_eq!(
        game.ask(2, global::cmd::LEADERBOARD_FIND, &find_body(false, ""))
            .await
            .0,
        status::MALFORMED
    );

    let mut req = Vec::new();
    for v in [77i32, 3, 4, 9] {
        req.extend_from_slice(&v.to_le_bytes());
    }
    req.extend_from_slice(&1u32.to_le_bytes());
    req.extend_from_slice(&SID.to_le_bytes());
    let (code, body) = game.ask(3, global::cmd::LEADERBOARD_ENTRIES, &req).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.i32(), f.i32(), f.u32()), (Some(1), Some(3), Some(1)));
    assert_eq!((f.u64(), f.i32(), f.i32()), (Some(SID), Some(4), Some(9)));
    assert_eq!((f.u64(), f.blob()), (Some(0), Some(&[9, 0, 0, 0][..])));
    let mut many = req[..16].to_vec();
    many.extend_from_slice(&101u32.to_le_bytes());
    assert_eq!(
        game.ask(4, global::cmd::LEADERBOARD_ENTRIES, &many).await.0,
        status::MALFORMED
    );

    let mut upload = Vec::new();
    for v in [77i32, 1, 500] {
        upload.extend_from_slice(&v.to_le_bytes());
    }
    put_blob(&mut upload, &[1, 0, 0, 0]);
    assert_eq!(
        game.ask(5, global::cmd::LEADERBOARD_UPLOAD, &upload).await,
        (status::FAILED, b"stats writes are off".to_vec())
    );
    assert!(fake.uploads.lock().unwrap().is_empty());
    game.hang_up().await;

    let fake = with_writes();
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    game.ask(1, global::cmd::LEADERBOARD_FIND, &find_body(true, "Best"))
        .await;
    assert_eq!(
        *fake.finds.lock().unwrap(),
        vec![("Best".to_string(), Some((2, 1)))]
    );
    let (code, body) = game.ask(2, global::cmd::LEADERBOARD_UPLOAD, &upload).await;
    assert_eq!(code, status::OK);
    assert_eq!(
        body,
        global::upload_body(&ScoreUpload {
            eresult: 1,
            entries: 4,
            changed: true,
            rank_new: 1,
            rank_previous: 2,
        })
    );
    assert_eq!(
        *fake.uploads.lock().unwrap(),
        vec![(480, 77, 1, 500, vec![1, 0, 0, 0])]
    );
    game.hang_up().await;
}

#[tokio::test]
async fn networking_cert_is_for_the_connected_game() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    // Another app id is ignored.
    let (code, body) = game.ask_for(1, 70, cmd::NETWORKING_CERT, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u32(), Some(1_800_086_400));
    assert_eq!(f.blob(), Some(&b"signed-480"[..]));
    assert!(f.rest().is_empty());
    game.hang_up().await;

    let (mut game, _) = Game::connect(fake.clone(), router, hello(70), None).await;
    let (code, body) = game.ask(2, cmd::NETWORKING_CERT, &[]).await;
    assert_eq!(code, status::FAILED);
    assert!(String::from_utf8_lossy(&body).contains("refused"));
    *fake.steam_id.lock().unwrap() = None;
    let (code, _) = game.ask(3, cmd::NETWORKING_CERT, &[]).await;
    assert_eq!(code, status::NO_SESSION);
    game.hang_up().await;
    assert_eq!(*fake.certs.lock().unwrap(), vec![480, 70]);
}

#[tokio::test]
async fn networking_cert_needs_steam_not_cache() {
    let fake = offline(&[(480, b"ticket".to_vec())]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let (code, _) = game.ask(1, cmd::NETWORKING_CERT, &[]).await;
    assert_eq!(code, status::NO_SESSION);
    assert!(fake.certs.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn signals_go_to_steam_for_the_connected_game() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let mut body = (SID + 1).to_le_bytes().to_vec();
    put_blob(&mut body, &[1, 2, 3]);
    // Another app id is ignored.
    assert_eq!(
        game.ask_for(1, 70, cmd::P2P_SIGNAL, &body).await.0,
        status::OK
    );
    let mut bad = LENDER.to_le_bytes().to_vec();
    put_blob(&mut bad, &[1]);
    assert_eq!(game.ask(2, cmd::P2P_SIGNAL, &bad).await.0, status::FAILED);
    for malformed in [
        Vec::new(),
        {
            let mut b = 0u64.to_le_bytes().to_vec();
            put_blob(&mut b, &[1]);
            b
        },
        {
            let mut b = (SID + 1).to_le_bytes().to_vec();
            put_blob(&mut b, &[]);
            b
        },
        {
            let mut b = (SID + 1).to_le_bytes().to_vec();
            put_blob(&mut b, &vec![0; MAX_SIGNAL + 1]);
            b
        },
    ] {
        assert_eq!(
            game.ask(3, cmd::P2P_SIGNAL, &malformed).await.0,
            status::MALFORMED
        );
    }
    assert_eq!(
        *fake.signals.lock().unwrap(),
        vec![(480, SID + 1, vec![1, 2, 3])]
    );
    game.hang_up().await;
}

#[tokio::test]
async fn incoming_signals_are_pushed() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let tx = fake.signal_tx.lock().unwrap().clone().unwrap();
    let events = [
        SignalEvent::Signal {
            from: SID + 1,
            rendezvous: vec![7, 8],
        },
        SignalEvent::Failed {
            from: SID + 1,
            error: 3,
            close_reason: 5003,
            message: "gone".into(),
        },
    ];
    for event in &events {
        tx.send(event.clone()).unwrap();
        let (kind, payload) = game.next().await;
        assert_eq!(kind, proto::C_SW_PUSH);
        assert_eq!(payload, signal_payload(event));
    }
    game.hang_up().await;
}

#[tokio::test]
async fn network_config_and_offline() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let (code, body) = game.ask(1, cmd::NETWORK_CONFIG, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.u64(), f.i32()), (Some(9), Some(6)));
    assert_eq!(f.blob(), Some(&b"stun.example:3478"[..]));
    assert_eq!((f.u32(), f.blob()), (Some(1), Some(&b"Q0E="[..])));
    assert!(f.rest().is_empty());
    game.hang_up().await;
    let (mut game, _) = Game::connect(fake, router, hello(70), None).await;
    assert_eq!(
        game.ask(2, cmd::NETWORK_CONFIG, &[]).await.0,
        status::FAILED
    );
    game.hang_up().await;

    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    assert!(fake.signal_tx.lock().unwrap().is_none());
    assert_eq!(
        game.ask(1, cmd::NETWORK_CONFIG, &[]).await.0,
        status::NO_SESSION
    );
    let mut body = (SID + 1).to_le_bytes().to_vec();
    put_blob(&mut body, &[1]);
    assert_eq!(
        game.ask(2, cmd::P2P_SIGNAL, &body).await.0,
        status::NO_SESSION
    );
    game.hang_up().await;
}

/// Same bytes the .so parses.
#[test]
fn networking_cert_golden_bytes() {
    let grant = CertGrant {
        expiry: 0x0102_0304,
        signed: zeroize::Zeroizing::new(vec![0xAA, 0xBB]),
    };
    assert_eq!(
        networking_cert_body(&grant),
        vec![4, 3, 2, 1, 2, 0, 0, 0, 0xAA, 0xBB]
    );
    assert_eq!(cmd::NETWORKING_CERT, 110);
}

/// Key bytes never get reallocated.
#[test]
fn key_buffers_are_sized_once() {
    let grant = CertGrant {
        expiry: 1,
        signed: zeroize::Zeroizing::new(vec![7; 300]),
    };
    let body = networking_cert_body(&grant);
    assert_eq!(body.capacity(), body.len());
    let reply = response_payload(9, status::OK, &body);
    assert_eq!(reply.capacity(), reply.len());
    assert_eq!(&reply[5..], &body[..]);
}

/// Same bytes the .so parses.
#[test]
fn signaling_golden_bytes() {
    let signal = SignalEvent::Signal {
        from: 0x0102,
        rendezvous: vec![0xAA],
    };
    assert_eq!(
        signal_payload(&signal),
        vec![115, 2, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0xAA]
    );
    let failed = SignalEvent::Failed {
        from: 1,
        error: 2,
        close_reason: 3,
        message: "x".into(),
    };
    assert_eq!(
        signal_payload(&failed),
        vec![
            116, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, b'x'
        ]
    );
    let many = NetworkConfig {
        certs: vec!["x".into(); MAX_CA_CERTS + 5],
        ..NetworkConfig::default()
    };
    let body = network_config_body(&many);
    let mut f = Fields::new(&body);
    let _ = (f.u64(), f.i32(), f.blob());
    assert_eq!(f.u32(), Some(MAX_CA_CERTS as u32));
    let config = NetworkConfig {
        revision: 1,
        ice_enable: 6,
        stun: "s".into(),
        certs: vec!["c".into()],
    };
    assert_eq!(
        network_config_body(&config),
        vec![
            1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, b's', 1, 0, 0, 0, 1, 0, 0, 0, b'c'
        ]
    );
    assert_eq!((cmd::P2P_SIGNAL, cmd::NETWORK_CONFIG), (115, 116));
}

#[tokio::test]
async fn languages_online_and_offline() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake, router, hello(480), None).await;
    assert_eq!(
        game.ask(1, cmd::LANGUAGES, &[]).await,
        (status::OK, languages_body("english", "english,german"))
    );
    assert_eq!(
        game.ask_for(2, 70, cmd::LANGUAGES, &[]).await.0,
        status::FAILED
    );
    game.hang_up().await;

    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    assert_eq!(
        game.ask(1, cmd::LANGUAGES, &[]).await,
        (status::OK, languages_body("english", "german"))
    );
    game.hang_up().await;
}

/// Same bytes the .so parses.
#[test]
fn languages_golden_bytes() {
    assert_eq!(
        languages_body("en", "a,b"),
        vec![2, 0, 0, 0, b'e', b'n', 3, 0, 0, 0, b'a', b',', b'b']
    );
    assert_eq!(cmd::LANGUAGES, 120);
}

#[tokio::test]
async fn peers_outside_stand_in_launches_are_refused() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        foreign_peer: true,
        ..Fake::default()
    });
    let router = Arc::new(Router::default());
    let (_game, welcome) = Game::connect(fake.clone(), router, hello(480), Some(4242)).await;
    assert_eq!(
        welcome,
        welcome_payload(
            welcome::REFUSED,
            0,
            "not a stand-in launch started by Aurelia"
        )
    );
    // Nothing reported to Steam.
    assert!(fake.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hello_for_another_app_is_refused() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        launched_app: Some(570),
        ..Fake::default()
    });
    let router = Arc::new(Router::default());
    let (_game, welcome) = Game::connect(fake.clone(), router, hello(480), Some(4242)).await;
    assert_eq!(
        welcome,
        welcome_payload(
            welcome::REFUSED,
            0,
            "app 480 does not match the launched app 570"
        )
    );
    assert!(fake.started.lock().unwrap().is_empty());
}

#[test]
fn peer_check_table() {
    assert_eq!(peer_check(None, 480), PeerCheck::NotStandIn);
    assert_eq!(peer_check(Some(570), 480), PeerCheck::WrongApp(570));
    assert_eq!(peer_check(Some(480), 480), PeerCheck::Ok);
}

/// Bare connection for direct calls.
fn bare_conn(backend: Arc<Fake>) -> Conn<Fake> {
    let (push_tx, _) = mpsc::unbounded_channel();
    Conn {
        backend,
        router: Arc::default(),
        app_id: 480,
        account: SID,
        online: true.into(),
        owned: Mutex::default(),
        lobbies: Mutex::default(),
        peers: Mutex::default(),
        http: Default::default(),
        server: Default::default(),
        push_tx,
    }
}

#[tokio::test]
async fn replies_are_self_wiping_buffers() {
    let conn = bare_conn(Fake::logged_in());
    let req = request(1, cmd::NETWORKING_CERT, &[]);
    // Type pins the wipe-on-drop guarantee.
    let reply: zeroize::Zeroizing<Vec<u8>> = respond(&conn, &req).await;
    let mut f = Fields::new(&reply);
    assert_eq!((f.u32(), f.u8()), (Some(1), Some(status::OK)));
    let bad: zeroize::Zeroizing<Vec<u8>> = respond(&conn, &[1]).await;
    assert_eq!(bad[4], status::MALFORMED);
}

#[tokio::test]
async fn aborted_send_drops_the_reply() {
    let conn = Arc::new(bare_conn(Fake::logged_in()));
    let (stream, _peer) = tokio::io::duplex(64);
    let (_, writer) = proto::split_shared(stream);
    // Busy writer parks the task.
    let held = writer.clone();
    let guard = held.lock().await;
    let task = {
        let (conn, writer) = (Arc::clone(&conn), writer.clone());
        let req = request(2, cmd::NETWORKING_CERT, &[]);
        tokio::spawn(async move { reply_to(&conn, &writer, &req).await })
    };
    while conn.backend.certs.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;
    assert!(!task.is_finished(), "parked on the writer");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(guard);
    assert_eq!(*conn.backend.certs.lock().unwrap(), vec![480]);
}

#[tokio::test]
async fn cloud_quota_from_pics() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    let (code, body) = game.ask(1, cmd::CLOUD_QUOTA, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.u64(), f.u32()), (Some(1_000_000_000), Some(1000)));
    let (code, _) = game.ask_for(2, 70, cmd::CLOUD_QUOTA, &[]).await;
    assert_eq!(code, status::FAILED, "no quota set");
    game.hang_up().await;
    // Offline: never asks Steam.
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    assert_eq!(
        game.ask(1, cmd::CLOUD_QUOTA, &[]).await.0,
        status::NO_SESSION
    );
    game.hang_up().await;
}

mod game_servers;
mod inventory;
mod isteamapps;
mod launchers;
mod offline_return;
mod shots;
mod workshop_publish;
