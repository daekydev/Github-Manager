//! egui UI for GitHub Manager. Runs natively on Android (OpenGL ES / glow) and on desktop.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, Color32, FontId, Frame, Id, Label, Layout, Margin, Modal, RichText,
    CornerRadius, ScrollArea, Stroke, TextEdit, TextStyle, Ui, Vec2,
};
use serde::{Deserialize, Serialize};

use crate::github::{self, DeviceStart, GitHubClient, Repo, User};
use crate::platform;
use crate::sync::{self, ChangeKind, PublishResult, SyncPlan, SyncRequest};

// Palette (GitHub dark inspired).
const BG: Color32 = Color32::from_rgb(0x0D, 0x11, 0x17);
const INPUT_BG: Color32 = Color32::from_rgb(0x0B, 0x0F, 0x14);
const SURFACE: Color32 = Color32::from_rgb(0x16, 0x1B, 0x22);
const SURFACE_2: Color32 = Color32::from_rgb(0x21, 0x27, 0x2E);
const BORDER: Color32 = Color32::from_rgb(0x30, 0x36, 0x3D);
const TEXT: Color32 = Color32::from_rgb(0xE6, 0xED, 0xF3);
const MUTED: Color32 = Color32::from_rgb(0x9A, 0xA4, 0xB0);
const ACCENT: Color32 = Color32::from_rgb(0x3F, 0xB9, 0x50);
const ACCENT_DARK: Color32 = Color32::from_rgb(0x23, 0x63, 0x36);
const ACCENT_TEXT: Color32 = Color32::from_rgb(0x08, 0x12, 0x0A);
const DANGER: Color32 = Color32::from_rgb(0xDA, 0x36, 0x33);
const DANGER_DIM: Color32 = Color32::from_rgb(0x3D, 0x17, 0x17);
const DANGER_TEXT: Color32 = Color32::from_rgb(0xFF, 0xB4, 0xAE);
const WARN: Color32 = Color32::from_rgb(0xD2, 0x99, 0x22);
const WARN_DIM: Color32 = Color32::from_rgb(0x3A, 0x2D, 0x0F);
const WARN_TEXT: Color32 = Color32::from_rgb(0xF2, 0xCC, 0x60);
const BLUE: Color32 = Color32::from_rgb(0x58, 0xA6, 0xFF);

const IS_ANDROID: bool = cfg!(target_os = "android");

fn default_client_id() -> &'static str {
    match option_env!("GITHUB_CLIENT_ID") {
        Some(value) => value.trim(),
        None => "",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Repos,
    Sync,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepoFilter {
    All,
    Public,
    Private,
}

impl RepoFilter {
    fn matches(self, repo: &Repo) -> bool {
        match self {
            RepoFilter::All => true,
            RepoFilter::Public => !repo.private,
            RepoFilter::Private => repo.private,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    Source,
    Target,
}

struct PendingDevice {
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_at: Instant,
}

struct DeleteProgressState {
    total: usize,
    done: usize,
    current: String,
}

#[derive(Clone, Debug)]
struct DeleteOutcome {
    full_name: String,
    ok: bool,
    error: Option<String>,
}

enum Msg {
    DeviceStarted {
        seq: u64,
        result: Result<DeviceStart, String>,
    },
    LoginComplete {
        seq: u64,
        result: Result<(String, User), String>,
    },
    Repos {
        nonce: u64,
        result: Result<Vec<Repo>, String>,
    },
    Preview {
        nonce: u64,
        result: Result<SyncPlan, String>,
    },
    PublishProgress(String),
    PublishDone(Result<PublishResult, String>),
    DeleteProgress {
        done: usize,
        total: usize,
        current: String,
    },
    DeleteDone(Vec<DeleteOutcome>),
}

#[derive(Clone)]
struct AsyncCtx {
    egui_ctx: egui::Context,
    tx: Sender<Msg>,
}

impl AsyncCtx {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        self.egui_ctx.request_repaint();
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Persisted {
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    oauth_client_id: String,
}

pub struct ManagerApp {
    ctx: AsyncCtx,
    rx: Receiver<Msg>,

    token: Option<String>,
    user: Option<User>,
    tab: Tab,

    // Login
    oauth_client_id: String,
    pat_input: String,
    login_in_progress: bool,
    login_seq: u64,
    login_error: Option<String>,
    pending_device: Option<PendingDevice>,
    device_cancel: Option<Arc<AtomicBool>>,
    browser_error: Option<String>,

    // Repositories
    repos: Vec<Repo>,
    repos_loaded: bool,
    loading_repos: bool,
    repos_nonce: u64,
    repos_error: Option<String>,
    repo_search: String,
    repo_filter: RepoFilter,
    selected: HashSet<String>,

    // Sync
    source_repo: Option<String>,
    target_repo: Option<String>,
    source_branch: String,
    target_branch: String,
    repo_picker: Option<PickerKind>,
    picker_search: String,
    commit_title: String,
    commit_description: String,
    preview: Option<SyncPlan>,
    preview_loading: bool,
    preview_error: Option<String>,
    preview_nonce: u64,
    sync_form_error: Option<String>,
    publish_modal_open: bool,
    publishing: bool,
    publish_progress: String,
    publish_result: Option<PublishResult>,
    publish_error: Option<String>,

    // Bulk delete
    delete_modal_open: bool,
    delete_confirm_text: String,
    deleting: Option<DeleteProgressState>,
    delete_results: Option<Vec<DeleteOutcome>>,

    storage_error: Option<String>,
    paste_done_for_press: bool,
}

impl ManagerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_style(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let async_ctx = AsyncCtx {
            egui_ctx: cc.egui_ctx.clone(),
            tx,
        };

        let stored: Persisted = platform::load_state()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let stored_client_id = stored.oauth_client_id.trim().to_string();
        let oauth_client_id = if stored_client_id.is_empty() {
            default_client_id().to_string()
        } else {
            stored_client_id
        };

        let mut app = Self {
            ctx: async_ctx.clone(),
            rx,
            token: None,
            user: None,
            tab: Tab::Repos,
            oauth_client_id,
            pat_input: String::new(),
            login_in_progress: false,
            login_seq: 0,
            login_error: None,
            pending_device: None,
            device_cancel: None,
            browser_error: None,
            repos: Vec::new(),
            repos_loaded: false,
            loading_repos: false,
            repos_nonce: 0,
            repos_error: None,
            repo_search: String::new(),
            repo_filter: RepoFilter::All,
            selected: HashSet::new(),
            source_repo: None,
            target_repo: None,
            source_branch: String::new(),
            target_branch: String::new(),
            repo_picker: None,
            picker_search: String::new(),
            commit_title: String::new(),
            commit_description: String::new(),
            preview: None,
            preview_loading: false,
            preview_error: None,
            preview_nonce: 0,
            sync_form_error: None,
            publish_modal_open: false,
            publishing: false,
            publish_progress: String::new(),
            publish_result: None,
            publish_error: None,
            delete_modal_open: false,
            delete_confirm_text: String::new(),
            deleting: None,
            delete_results: None,
            storage_error: None,
            paste_done_for_press: false,
        };

        if let (Some(token), Some(login)) = (
            stored.token.filter(|value| !value.trim().is_empty()),
            stored.login.filter(|value| !value.trim().is_empty()),
        ) {
            app.token = Some(token);
            app.user = Some(User {
                login,
                name: None,
                avatar_url: None,
            });
            app.start_repos_refresh(&async_ctx);
        }

        app
    }

    fn persist(&mut self) {
        let state = Persisted {
            token: self.token.clone(),
            login: self.user.as_ref().map(|user| user.login.clone()),
            oauth_client_id: self.oauth_client_id.trim().to_string(),
        };
        let result = serde_json::to_string(&state)
            .map_err(|err| format!("Durum kodlanamadı: {err}"))
            .and_then(|raw| platform::save_state(&raw));
        match result {
            Ok(()) => self.storage_error = None,
            Err(err) => {
                self.storage_error = Some(err);
                log::warn!("could not persist state");
            }
        }
    }

    fn is_busy_for_logout(&self) -> bool {
        self.publishing || self.deleting.is_some()
    }

    fn logout(&mut self) {
        if self.is_busy_for_logout() {
            return;
        }
        if let Some(cancel) = self.device_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.login_seq += 1;
        self.login_in_progress = false;
        self.token = None;
        self.user = None;
        self.tab = Tab::Repos;
        self.pat_input.clear();
        self.login_error = None;
        self.browser_error = None;
        self.pending_device = None;
        self.repos.clear();
        self.repos_loaded = false;
        self.loading_repos = false;
        self.repos_nonce += 1;
        self.repos_error = None;
        self.repo_search.clear();
        self.repo_filter = RepoFilter::All;
        self.selected.clear();
        self.source_repo = None;
        self.target_repo = None;
        self.source_branch.clear();
        self.target_branch.clear();
        self.repo_picker = None;
        self.commit_title.clear();
        self.commit_description.clear();
        self.preview = None;
        self.preview_loading = false;
        self.preview_error = None;
        self.sync_form_error = None;
        self.publish_modal_open = false;
        self.publishing = false;
        self.publish_progress.clear();
        self.publish_result = None;
        self.publish_error = None;
        self.delete_modal_open = false;
        self.delete_confirm_text.clear();
        self.deleting = None;
        self.delete_results = None;
        self.persist();
    }

    // ------------------------------------------------------------------
    // Login actions
    // ------------------------------------------------------------------

    fn start_device_flow(&mut self, c: &AsyncCtx) {
        let client_id = self.oauth_client_id.trim().to_string();
        if client_id.is_empty() {
            self.login_error = Some(
                "OAuth Client ID gerekli. GitHub OAuth uygulamandan Client ID'yi al ve buraya yapıştır."
                    .to_string(),
            );
            return;
        }
        if let Some(cancel) = self.device_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.login_seq += 1;
        let seq = self.login_seq;
        self.login_in_progress = true;
        self.login_error = None;
        self.browser_error = None;
        self.pending_device = None;
        self.device_cancel = Some(Arc::new(AtomicBool::new(false)));
        self.persist();

        let c = c.clone();
        thread::spawn(move || {
            let result = github::start_device_flow(&client_id).map_err(|err| err.to_string());
            c.send(Msg::DeviceStarted { seq, result });
        });
    }

    fn cancel_device_flow(&mut self) {
        self.login_seq += 1;
        self.login_in_progress = false;
        self.pending_device = None;
        self.browser_error = None;
        self.login_error = None;
        if let Some(cancel) = self.device_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start_pat_login(&mut self, c: &AsyncCtx) {
        let token = self.pat_input.trim().to_string();
        if token.is_empty() {
            self.login_error = Some("Kişisel erişim token'ı boş olamaz.".to_string());
            return;
        }
        if let Some(cancel) = self.device_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.login_seq += 1;
        let seq = self.login_seq;
        self.login_in_progress = true;
        self.login_error = None;
        self.browser_error = None;
        self.pending_device = None;

        let c = c.clone();
        thread::spawn(move || {
            let result = github::login_with_pat(&token).map_err(|err| err.to_string());
            c.send(Msg::LoginComplete { seq, result });
        });
    }

    fn open_device_page(&mut self) {
        let Some(pending) = &self.pending_device else {
            return;
        };
        let url = pending
            .verification_uri_complete
            .clone()
            .unwrap_or_else(|| pending.verification_uri.clone());
        match platform::open_url(&url) {
            Ok(()) => self.browser_error = None,
            Err(err) => self.browser_error = Some(err),
        }
    }

    // ------------------------------------------------------------------
    // Repository loading
    // ------------------------------------------------------------------

    fn start_repos_refresh(&mut self, c: &AsyncCtx) {
        let Some(token) = self.token.clone() else {
            return;
        };
        // Every refresh gets a new number so late answers from an older request (for example
        // after a logout/login or after a delete) can never overwrite fresher data.
        self.repos_nonce += 1;
        let nonce = self.repos_nonce;
        self.loading_repos = true;
        self.repos_error = None;
        let c = c.clone();
        thread::spawn(move || {
            let result = GitHubClient::new(token)
                .list_repos()
                .map_err(|err| err.to_string());
            c.send(Msg::Repos { nonce, result });
        });
    }

    fn repo_by_name(&self, full_name: &Option<String>) -> Option<&Repo> {
        full_name
            .as_ref()
            .and_then(|name| self.repos.iter().find(|repo| &repo.full_name == name))
    }

    fn reconcile_selection(&mut self) {
        let valid: HashSet<String> = self
            .repos
            .iter()
            .filter(|repo| repo.can_delete())
            .map(|repo| repo.full_name.clone())
            .collect();
        self.selected.retain(|name| valid.contains(name));

        let source_ok = self.repo_by_name(&self.source_repo).is_some();
        let target_ok = self.repo_by_name(&self.target_repo).is_some();
        let mut changed = false;
        if !source_ok && self.source_repo.is_some() {
            self.source_repo = None;
            self.source_branch.clear();
            changed = true;
        }
        if !target_ok && self.target_repo.is_some() {
            self.target_repo = None;
            self.target_branch.clear();
            changed = true;
        }
        if changed {
            self.invalidate_preview();
        }
    }

    // ------------------------------------------------------------------
    // Sync actions
    // ------------------------------------------------------------------

    fn invalidate_preview(&mut self) {
        self.preview = None;
        self.preview_error = None;
        self.preview_loading = false;
        self.preview_nonce += 1;
        self.sync_form_error = None;
    }

    fn sync_request(&self) -> Result<SyncRequest, String> {
        let source = self
            .repo_by_name(&self.source_repo)
            .ok_or_else(|| "Kaynak (geliştirme) reposu seç.".to_string())?;
        let target = self
            .repo_by_name(&self.target_repo)
            .ok_or_else(|| "Hedef (public) repo seç.".to_string())?;
        if source.full_name == target.full_name {
            return Err("Kaynak ve hedef repo aynı olamaz.".to_string());
        }
        if target.private {
            return Err("Hedef repo herkese açık (public) olmalı.".to_string());
        }
        let source_branch = self.source_branch.trim();
        let target_branch = self.target_branch.trim();
        if source_branch.is_empty() {
            return Err("Kaynak dal adı boş olamaz.".to_string());
        }
        if target_branch.is_empty() {
            return Err("Hedef dal adı boş olamaz.".to_string());
        }
        Ok(SyncRequest {
            source: source.full_name.clone(),
            target: target.full_name.clone(),
            source_branch: source_branch.to_string(),
            target_branch: target_branch.to_string(),
        })
    }

    fn choose_repo(&mut self, kind: PickerKind, repo: &Repo) {
        match kind {
            PickerKind::Source => {
                self.source_repo = Some(repo.full_name.clone());
                self.source_branch = repo.default_branch.clone();
            }
            PickerKind::Target => {
                if repo.private {
                    return;
                }
                self.target_repo = Some(repo.full_name.clone());
                self.target_branch = repo.default_branch.clone();
            }
        }
        self.invalidate_preview();
    }

    fn start_preview(&mut self, c: &AsyncCtx) {
        if self.preview_loading || self.publishing {
            return;
        }
        let request = match self.sync_request() {
            Ok(request) => request,
            Err(err) => {
                self.sync_form_error = Some(err);
                return;
            }
        };
        let Some(token) = self.token.clone() else {
            return;
        };
        self.preview_nonce += 1;
        let nonce = self.preview_nonce;
        self.preview_loading = true;
        self.preview = None;
        self.preview_error = None;
        self.sync_form_error = None;

        let c = c.clone();
        thread::spawn(move || {
            let client = GitHubClient::new(token);
            let result = sync::preview(&client, &request).map_err(|err| err.to_string());
            c.send(Msg::Preview { nonce, result });
        });
    }

    fn open_publish_modal(&mut self) {
        if self.publishing {
            return;
        }
        if let Err(err) = self.sync_request() {
            self.sync_form_error = Some(err);
            return;
        }
        if self.commit_title.trim().is_empty() {
            self.sync_form_error = Some("Commit başlığı zorunlu.".to_string());
            return;
        }
        self.sync_form_error = None;
        self.publish_modal_open = true;
    }

    fn start_publish(&mut self, c: &AsyncCtx) {
        if self.publishing {
            return;
        }
        let request = match self.sync_request() {
            Ok(request) => request,
            Err(err) => {
                self.publish_error = Some(err);
                return;
            }
        };
        let title = self.commit_title.trim().to_string();
        if title.is_empty() {
            self.publish_error = Some("Commit başlığı zorunlu.".to_string());
            return;
        }
        let description = self.commit_description.trim().to_string();
        let Some(token) = self.token.clone() else {
            return;
        };

        if let Err(err) = platform::start_background_sync("Başlatılıyor...") {
            self.publish_error = Some(err);
            return;
        }

        self.publishing = true;
        self.publish_result = None;
        self.publish_error = None;
        self.publish_progress = "Başlatılıyor...".to_string();
        self.preview = None;
        self.preview_error = None;
        self.preview_loading = false;
        self.preview_nonce += 1;

        let c = c.clone();
        thread::spawn(move || {
            let client = GitHubClient::new(token);
            let progress_ctx = c.clone();
            let last_notify = std::cell::Cell::new(Instant::now() - Duration::from_secs(5));
            let progress = move |text: String| {
                progress_ctx.send(Msg::PublishProgress(text.clone()));
                if last_notify.get().elapsed() >= Duration::from_millis(600) {
                    last_notify.set(Instant::now());
                    platform::update_sync_notification("Public repoya yayınlanıyor", &text);
                }
            };
            let result = sync::publish(&client, &request, &title, &description, &progress)
                .map_err(|err| err.to_string());
            match &result {
                Ok(publish) => platform::finish_sync_notification(
                    true,
                    "Public repoya yayınlandı",
                    &format!(
                        "{} · {} · {}",
                        publish.target,
                        publish.target_branch,
                        short_sha(&publish.commit_sha)
                    ),
                ),
                Err(err) => platform::finish_sync_notification(
                    false,
                    "Yayın başarısız",
                    &clip(err, 240),
                ),
            }
            c.send(Msg::PublishDone(result));
        });
    }

    // ------------------------------------------------------------------
    // Bulk delete actions
    // ------------------------------------------------------------------

    fn open_delete_modal(&mut self) {
        if self.selected.is_empty() || self.deleting.is_some() {
            return;
        }
        self.delete_confirm_text.clear();
        self.delete_modal_open = true;
    }

    fn start_delete(&mut self, c: &AsyncCtx) {
        if self.deleting.is_some() || self.selected.is_empty() {
            return;
        }
        let Some(token) = self.token.clone() else {
            return;
        };
        let mut names: Vec<String> = self.selected.iter().cloned().collect();
        names.sort();
        let total = names.len();
        self.delete_modal_open = false;
        self.delete_confirm_text.clear();
        self.delete_results = None;
        self.deleting = Some(DeleteProgressState {
            total,
            done: 0,
            current: String::new(),
        });

        let c = c.clone();
        thread::spawn(move || {
            let client = GitHubClient::new(token);
            let mut outcomes = Vec::with_capacity(total);
            for (index, full_name) in names.into_iter().enumerate() {
                c.send(Msg::DeleteProgress {
                    done: index,
                    total,
                    current: full_name.clone(),
                });
                let outcome = match client.delete_repo(&full_name) {
                    Ok(()) => DeleteOutcome {
                        full_name,
                        ok: true,
                        error: None,
                    },
                    Err(err) => DeleteOutcome {
                        full_name,
                        ok: false,
                        error: Some(err.to_string()),
                    },
                };
                outcomes.push(outcome);
            }
            c.send(Msg::DeleteDone(outcomes));
        });
    }

    // ------------------------------------------------------------------
    // Worker messages
    // ------------------------------------------------------------------

    fn handle_messages(&mut self, c: &AsyncCtx) {
        loop {
            let msg = match self.rx.try_recv() {
                Ok(msg) => msg,
                Err(_) => break,
            };
            self.handle_msg(msg, c);
        }
    }

    fn handle_msg(&mut self, msg: Msg, c: &AsyncCtx) {
        match msg {
            Msg::DeviceStarted { seq, result } => {
                if seq != self.login_seq || !self.login_in_progress {
                    return;
                }
                match result {
                    Ok(start) => {
                        let url = start
                            .verification_uri_complete
                            .clone()
                            .unwrap_or_else(|| start.verification_uri.clone());
                        if let Err(err) = platform::open_url(&url) {
                            self.browser_error = Some(err);
                        } else {
                            self.browser_error = None;
                        }
                        self.pending_device = Some(PendingDevice {
                            user_code: start.user_code.clone(),
                            verification_uri: start.verification_uri.clone(),
                            verification_uri_complete: start.verification_uri_complete.clone(),
                            expires_at: Instant::now()
                                + Duration::from_secs(start.expires_in.max(30)),
                        });

                        let client_id = self.oauth_client_id.trim().to_string();
                        let cancel = self
                            .device_cancel
                            .clone()
                            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
                        let device_code = start.device_code.clone();
                        let interval = start.interval.max(1);
                        let expires_in = start.expires_in.max(30);
                        let c2 = c.clone();
                        thread::spawn(move || {
                            let result = github::poll_device_login(
                                &client_id,
                                &device_code,
                                interval,
                                expires_in,
                                &cancel,
                            )
                            .map_err(|err| err.to_string());
                            c2.send(Msg::LoginComplete { seq, result });
                        });
                    }
                    Err(err) => {
                        self.login_in_progress = false;
                        self.pending_device = None;
                        self.device_cancel = None;
                        self.login_error = Some(err);
                    }
                }
            }
            Msg::LoginComplete { seq, result } => {
                if seq != self.login_seq || !self.login_in_progress {
                    return;
                }
                self.login_in_progress = false;
                self.pending_device = None;
                self.device_cancel = None;
                self.browser_error = None;
                match result {
                    Ok((token, user)) => {
                        self.token = Some(token);
                        self.user = Some(user);
                        self.login_error = None;
                        self.pat_input.clear();
                        self.tab = Tab::Repos;
                        self.repos.clear();
                        self.repos_loaded = false;
                        self.repos_error = None;
                        self.loading_repos = false;
                        self.selected.clear();
                        self.source_repo = None;
                        self.target_repo = None;
                        self.source_branch.clear();
                        self.target_branch.clear();
                        self.commit_title.clear();
                        self.commit_description.clear();
                        self.preview = None;
                        self.preview_error = None;
                        self.preview_loading = false;
                        self.preview_nonce += 1;
                        self.publish_result = None;
                        self.publish_error = None;
                        self.delete_results = None;
                        self.delete_modal_open = false;
                        self.persist();
                        self.start_repos_refresh(c);
                    }
                    Err(err) => {
                        self.login_error = Some(err);
                    }
                }
            }
            Msg::Repos { nonce, result } => {
                if self.user.is_none() || nonce != self.repos_nonce {
                    return;
                }
                self.loading_repos = false;
                self.repos_loaded = true;
                match result {
                    Ok(repos) => {
                        self.repos = repos;
                        self.repos_error = None;
                        self.reconcile_selection();
                    }
                    Err(err) => {
                        self.repos_error = Some(err);
                    }
                }
            }
            Msg::Preview { nonce, result } => {
                if nonce != self.preview_nonce {
                    return;
                }
                self.preview_loading = false;
                match result {
                    Ok(plan) => {
                        self.preview = Some(plan);
                        self.preview_error = None;
                    }
                    Err(err) => {
                        self.preview = None;
                        self.preview_error = Some(err);
                    }
                }
            }
            Msg::PublishProgress(text) => {
                if self.publishing {
                    self.publish_progress = text;
                }
            }
            Msg::PublishDone(result) => {
                if !self.publishing {
                    return;
                }
                self.publishing = false;
                self.publish_progress.clear();
                match result {
                    Ok(publish) => {
                        self.publish_result = Some(publish);
                        self.publish_error = None;
                    }
                    Err(err) => {
                        self.publish_result = None;
                        self.publish_error = Some(err);
                    }
                }
            }
            Msg::DeleteProgress {
                done,
                total,
                current,
            } => {
                if let Some(progress) = &mut self.deleting {
                    progress.done = done;
                    progress.total = total;
                    progress.current = current;
                }
            }
            Msg::DeleteDone(outcomes) => {
                if self.deleting.is_none() {
                    return;
                }
                self.deleting = None;
                self.selected.clear();
                self.delete_results = Some(outcomes);
                self.start_repos_refresh(c);
            }
        }
    }

    // ------------------------------------------------------------------
    // Login screen
    // ------------------------------------------------------------------

    fn show_login(&mut self, ui: &mut Ui, c: &AsyncCtx) {
        let mut start_device = false;
        let mut cancel_device = false;
        let mut pat_login = false;
        let mut copy_code = false;
        let mut reopen_browser = false;
        let mut copied_text = String::new();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(if IS_ANDROID { 30.0 } else { 26.0 });
                centered(ui, 470.0, |ui| {
                    ui.label(
                        RichText::new("GitHub Manager")
                            .size(30.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.add_space(2.0);
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Repolarını yönet. Geliştirme reposundaki tüm değişiklikleri tek commit ile public repoya yayınla.",
                            )
                            .size(14.5)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);

                    Frame::NONE
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Neler yapabilirsin?").strong().size(15.0));
                            ui.add_space(2.0);
                            for line in [
                                "Repolarını listele, ara ve toplu olarak sil",
                                "Geliştirme reposunu public repoya tek commit ile kopyala",
                                "Commit başlığını ve açıklamasını uygulamadan gir",
                            ] {
                                ui.label(RichText::new(format!("•  {line}")).size(13.5).color(TEXT));
                            }
                        });

                    ui.add_space(4.0);

                    // ---- OAuth device flow ----
                    Frame::NONE
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("GitHub hesabı ile giriş")
                                    .strong()
                                    .size(19.0)
                                    .color(TEXT),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(
                                        "Cihaz kodu akışı (OAuth Device Flow). Şifren uygulamaya girilmez; onayı GitHub'da tarayıcıdan verirsin.",
                                    )
                                    .size(13.0)
                                    .color(MUTED),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);

                            ui.add_enabled_ui(!self.login_in_progress, |ui| {
                                ui.label(
                                    RichText::new("OAuth App Client ID")
                                        .size(13.0)
                                        .color(MUTED),
                                );
                                paste_row(
                                    ui,
                                    &mut self.oauth_client_id,
                                    f32::INFINITY,
                                    |ui, value, width| {
                                        ui.add(
                                            TextEdit::singleline(value)
                                                .hint_text("GitHub OAuth App Client ID")
                                                .desired_width(width),
                                        )
                                    },
                                );
                            });
                            if !default_client_id().is_empty()
                                && self.oauth_client_id.trim() == default_client_id()
                            {
                                ui.label(
                                    RichText::new("Client ID bu derlemeye gömülü.")
                                        .size(12.0)
                                        .color(MUTED),
                                );
                            } else if self.oauth_client_id.trim().is_empty() {
                                ui.add(
                                    Label::new(
                                        RichText::new(
                                            "Client ID'yi github.com/settings/developers → New OAuth App ekranından al. Uygulama ayarında 'Enable Device Flow' seçeneğini işaretle.",
                                        )
                                        .size(12.0)
                                        .color(WARN_TEXT),
                                    )
                                    .wrap(),
                                );
                            }

                            if let Some(pending) = &self.pending_device {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("Bu kodu GitHub'a gir:")
                                        .size(13.5)
                                        .color(MUTED),
                                );
                                Frame::NONE
                                    .fill(INPUT_BG)
                                    .stroke(Stroke::new(1.0_f32, BORDER))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(12, 12))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.vertical_centered(|ui| {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&pending.user_code)
                                                        .monospace()
                                                        .size(34.0)
                                                        .strong()
                                                        .color(TEXT),
                                                )
                                                .selectable(true),
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                                let remaining = pending
                                    .expires_at
                                    .saturating_duration_since(Instant::now());
                                let secs = remaining.as_secs();
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                                    ui.add(
                                        Label::new(
                                            RichText::new(format!(
                                                "Onay bekleniyor... Kodun süresi {:02}:{:02}",
                                                secs / 60,
                                                secs % 60
                                            ))
                                            .size(13.0)
                                            .color(TEXT),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    let gap = 8.0;
                                    let w = ((ui.available_width() - gap) / 2.0).max(90.0);
                                    if ui
                                        .add(
                                            Button::new(
                                                RichText::new("Kodu kopyala")
                                                    .size(14.0)
                                                    .color(TEXT),
                                            )
                                            .fill(SURFACE_2)
                                            .min_size(Vec2::new(w, 42.0)),
                                        )
                                        .clicked()
                                    {
                                        copy_code = true;
                                        copied_text = pending.user_code.clone();
                                    }
                                    ui.add_space(gap);
                                    if ui
                                        .add(
                                            Button::new(
                                                RichText::new("Tarayıcıyı aç")
                                                    .size(14.0)
                                                    .color(TEXT),
                                            )
                                            .fill(SURFACE_2)
                                            .min_size(Vec2::new(w, 42.0)),
                                        )
                                        .clicked()
                                    {
                                        reopen_browser = true;
                                    }
                                });
                                if let Some(err) = &self.browser_error {
                                    ui.add_space(4.0);
                                    ui.add(
                                        Label::new(
                                            RichText::new(format!(
                                                "{err} Kodu tarayıcıda github.com/login/device adresine gir."
                                            ))
                                            .size(12.5)
                                            .color(WARN_TEXT),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add_space(2.0);
                                if ui
                                    .add(
                                        Button::new(
                                            RichText::new("Girişi iptal et")
                                                .size(13.0)
                                                .color(MUTED),
                                        )
                                        .fill(SURFACE),
                                    )
                                    .clicked()
                                {
                                    cancel_device = true;
                                }
                            } else {
                                ui.add_space(6.0);
                                let enabled = !self.login_in_progress
                                    && !self.oauth_client_id.trim().is_empty();
                                let label = if self.login_in_progress {
                                    "Kod isteniyor..."
                                } else {
                                    "Kodu al ve tarayıcıyı aç"
                                };
                                if ui
                                    .add_enabled(
                                        enabled,
                                        Button::new(
                                            RichText::new(label)
                                                .strong()
                                                .color(ACCENT_TEXT),
                                        )
                                        .fill(ACCENT)
                                        .min_size(Vec2::new(ui.available_width(), 48.0)),
                                    )
                                    .clicked()
                                {
                                    start_device = true;
                                }
                                if self.login_in_progress {
                                    ui.horizontal(|ui| {
                                        ui.add(egui::Spinner::new().size(16.0));
                                        ui.label(
                                            RichText::new("GitHub'a bağlanılıyor...")
                                                .size(13.0)
                                                .color(MUTED),
                                        );
                                    });
                                }
                            }
                        });

                    ui.add_space(2.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("—  veya  —").size(13.0).color(MUTED));
                    });
                    ui.add_space(2.0);

                    // ---- Personal access token ----
                    Frame::NONE
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("Kişisel erişim token'ı (PAT)")
                                    .strong()
                                    .size(17.0)
                                    .color(TEXT),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(
                                        "Alternatif giriş. Classic token için repo, delete_repo ve read:user izinleri gerekir.",
                                    )
                                    .size(13.0)
                                    .color(MUTED),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);
                            let pat_enabled = !self.login_in_progress;
                            let pat_resp = ui
                                .add_enabled_ui(pat_enabled, |ui| {
                                    paste_row(
                                        ui,
                                        &mut self.pat_input,
                                        f32::INFINITY,
                                        |ui, value, width| {
                                            ui.add(
                                                TextEdit::singleline(value)
                                                    .password(true)
                                                    .hint_text(
                                                        "ghp_... veya github_pat_...",
                                                    )
                                                    .desired_width(width),
                                            )
                                        },
                                    )
                                })
                                .inner;
                            if pat_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                pat_login = true;
                            }
                            ui.add_space(4.0);
                            if ui
                                .add_enabled(
                                    !self.login_in_progress && !self.pat_input.trim().is_empty(),
                                    Button::new(
                                        RichText::new("Token ile giriş yap")
                                            .strong()
                                            .color(TEXT),
                                    )
                                    .fill(SURFACE_2)
                                    .min_size(Vec2::new(ui.available_width(), 46.0)),
                                )
                                .clicked()
                            {
                                pat_login = true;
                            }
                        });

                    if let Some(err) = &self.login_error {
                        ui.add_space(6.0);
                        error_box(ui, err);
                    }
                    if let Some(err) = &self.storage_error {
                        ui.add_space(6.0);
                        warn_box(ui, &format!("Durum kaydedilemiyor: {err}"));
                    }

                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Token yalnızca bu cihazda, uygulamanın özel alanında saklanır. Çıkış yaptığında silinir.",
                            )
                            .size(12.0)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);
                });
            });

        if copy_code {
            if IS_ANDROID {
                if let Err(err) = platform::clipboard_set_text(&copied_text) {
                    self.browser_error = Some(err);
                }
            }
            ui.ctx().copy_text(copied_text);
        }
        if reopen_browser {
            self.open_device_page();
        }
        if start_device {
            self.start_device_flow(c);
        }
        if cancel_device {
            self.cancel_device_flow();
        }
        if pat_login {
            self.start_pat_login(c);
        }
    }

    // ------------------------------------------------------------------
    // Main chrome
    // ------------------------------------------------------------------

    fn show_top_bar(&mut self, ui: &mut Ui, _c: &AsyncCtx) {
        let mut logout = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(
                    RichText::new("GitHub Manager")
                        .strong()
                        .size(19.0)
                        .color(TEXT),
                );
                let login = self
                    .user
                    .as_ref()
                    .map(|user| format!("@{}", user.login))
                    .unwrap_or_default();
                ui.label(RichText::new(login).size(13.0).color(ACCENT));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let blocked = self.is_busy_for_logout();
                if ui
                    .add_enabled(
                        !blocked,
                        Button::new(RichText::new("Çıkış").size(14.0).color(TEXT))
                            .fill(SURFACE_2)
                            .min_size(Vec2::new(76.0, 40.0)),
                    )
                    .clicked()
                {
                    logout = true;
                }
            });
        });
        if let Some(err) = &self.storage_error {
            ui.add(
                Label::new(
                    RichText::new(format!("Durum kaydedilemiyor: {err}"))
                        .size(12.0)
                        .color(WARN_TEXT),
                )
                .wrap(),
            );
        }
        if logout {
            self.logout();
        }
    }

    fn show_bottom_nav(&mut self, ui: &mut Ui) {
        let mut new_tab = None;
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            let gap = 8.0;
            let width = ((ui.available_width() - 2.0 * gap) / 3.0).max(60.0);
            let tabs = [
                (Tab::Repos, "Repolar"),
                (Tab::Sync, "Senkronize"),
                (Tab::Delete, "Toplu Sil"),
            ];
            for (index, (tab, label)) in tabs.into_iter().enumerate() {
                if index > 0 {
                    ui.add_space(gap);
                }
                let selected = self.tab == tab;
                let button = Button::new(
                    RichText::new(label)
                        .strong()
                        .size(14.0)
                        .color(if selected { ACCENT_TEXT } else { TEXT }),
                )
                .fill(if selected { ACCENT } else { SURFACE_2 })
                .min_size(Vec2::new(width, 46.0));
                if ui.add(button).clicked() {
                    new_tab = Some(tab);
                }
            }
        });
        if let Some(tab) = new_tab {
            self.tab = tab;
        }
    }

    // ------------------------------------------------------------------
    // Repositories tab
    // ------------------------------------------------------------------

    fn show_repos_tab(&mut self, ui: &mut Ui, c: &AsyncCtx) {
        let mut refresh = false;
        let mut open_delete = false;
        let mut clear_selection = false;
        let mut select_visible = false;
        let mut deselect_visible = false;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                centered(ui, 720.0, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Repoların").strong().size(22.0).color(TEXT));
                        badge(
                            ui,
                            &format!("{} repo", self.repos.len()),
                            MUTED,
                            SURFACE_2,
                        );
                        if !self.selected.is_empty() {
                            badge(
                                ui,
                                &format!("{} seçili", self.selected.len()),
                                ACCENT_TEXT,
                                ACCENT,
                            );
                        }
                    });
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Yalnızca yönetici olduğun repoları seçebilirsin. Silme işlemi geri alınamaz.",
                            )
                            .size(13.0)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        let gap = 8.0;
                        let refresh_width = 92.0;
                        let search_width = (ui.available_width() - refresh_width - gap).max(110.0);
                        paste_row(
                            ui,
                            &mut self.repo_search,
                            search_width,
                            |ui, value, width| {
                                ui.add_sized(
                                    [width, 42.0],
                                    TextEdit::singleline(value)
                                        .hint_text("Repo ara (ad veya açıklama)"),
                                )
                            },
                        );
                        ui.add_space(gap);
                        if ui
                            .add_enabled(
                                !self.loading_repos,
                                Button::new(
                                    RichText::new(if self.loading_repos {
                                        "Yükleniyor"
                                    } else {
                                        "Yenile"
                                    })
                                    .size(14.0)
                                    .color(TEXT),
                                )
                                .fill(SURFACE_2)
                                .min_size(Vec2::new(refresh_width, 42.0)),
                            )
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                    ui.add_space(2.0);

                    ui.horizontal(|ui| {
                        for (label, filter) in [
                            ("Tümü", RepoFilter::All),
                            ("Public", RepoFilter::Public),
                            ("Private", RepoFilter::Private),
                        ] {
                            let active = self.repo_filter == filter;
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(label)
                                            .strong()
                                            .size(13.5)
                                            .color(if active { ACCENT_TEXT } else { TEXT }),
                                    )
                                    .fill(if active { ACCENT } else { SURFACE_2 })
                                    .min_size(Vec2::new(88.0, 36.0)),
                                )
                                .clicked()
                            {
                                self.repo_filter = filter;
                            }
                        }
                    });
                    ui.add_space(4.0);

                    if let Some(err) = &self.repos_error {
                        error_box(ui, err);
                        ui.add_space(6.0);
                        if full_button(
                            ui,
                            "Tekrar dene",
                            SURFACE_2,
                            TEXT,
                            !self.loading_repos,
                        ) {
                            refresh = true;
                        }
                        ui.add_space(6.0);
                    }

                    if self.repos.is_empty() && self.loading_repos {
                        loading_box(ui, "Repolar GitHub'dan alınıyor...");
                    } else if self.repos.is_empty()
                        && self.repos_loaded
                        && self.repos_error.is_none()
                    {
                        empty_box(ui, "Bu hesapta erişilebilen repo bulunamadı.");
                    }

                    let query = self.repo_search.trim().to_lowercase();
                    let filtered: Vec<Repo> = self
                        .repos
                        .iter()
                        .filter(|repo| {
                            self.repo_filter.matches(repo)
                                && (query.is_empty()
                                    || repo.full_name.to_lowercase().contains(&query)
                                    || repo
                                        .description
                                        .as_deref()
                                        .map(|desc| desc.to_lowercase().contains(&query))
                                        .unwrap_or(false))
                        })
                        .cloned()
                        .collect();

                    if !self.repos.is_empty() && filtered.is_empty() {
                        empty_box(ui, "Filtreye uyan repo yok.");
                    }

                    let selectable: Vec<String> = filtered
                        .iter()
                        .filter(|repo| repo.can_delete())
                        .map(|repo| repo.full_name.clone())
                        .collect();
                    if !selectable.is_empty() && self.deleting.is_none() {
                        let all_selected = selectable
                            .iter()
                            .all(|name| self.selected.contains(name));
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(if all_selected {
                                            "Görünen seçimi kaldır"
                                        } else {
                                            "Görünenleri seç"
                                        })
                                        .size(13.0)
                                        .color(TEXT),
                                    )
                                    .fill(SURFACE_2)
                                    .min_size(Vec2::new(168.0, 34.0)),
                                )
                                .clicked()
                            {
                                if all_selected {
                                    deselect_visible = true;
                                } else {
                                    select_visible = true;
                                }
                            }
                            if !self.selected.is_empty()
                                && ui
                                    .add(
                                        Button::new(
                                            RichText::new("Seçimi temizle")
                                                .size(13.0)
                                                .color(MUTED),
                                        )
                                        .fill(SURFACE),
                                    )
                                    .clicked()
                            {
                                clear_selection = true;
                            }
                        });
                        ui.add_space(2.0);
                    }

                    for repo in &filtered {
                        let mut checked = self.selected.contains(&repo.full_name);
                        let can_select = repo.can_delete() && self.deleting.is_none();
                        Frame::NONE
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let response = ui.add_enabled(
                                        can_select,
                                        egui::Checkbox::without_text(&mut checked),
                                    );
                                    if can_select && response.changed() {
                                        if checked {
                                            self.selected.insert(repo.full_name.clone());
                                        } else {
                                            self.selected.remove(&repo.full_name);
                                        }
                                    }
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.horizontal_wrapped(|ui| {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&repo.full_name)
                                                        .strong()
                                                        .size(15.5)
                                                        .color(if can_select {
                                                            TEXT
                                                        } else {
                                                            MUTED
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                            visibility_badge(ui, repo.private);
                                            if repo.is_org() {
                                                badge(ui, "ORG", MUTED, SURFACE_2);
                                            }
                                        });
                                        if let Some(desc) = repo
                                            .description
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|desc| !desc.is_empty())
                                        {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(clip(desc, 140))
                                                        .size(12.5)
                                                        .color(MUTED),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        ui.horizontal_wrapped(|ui| {
                                            if let Some(date) = repo.updated_at.as_deref() {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "Güncellendi: {}",
                                                        short_date(date)
                                                    ))
                                                    .size(11.5)
                                                    .color(MUTED),
                                                );
                                            }
                                            if !repo.can_delete() {
                                                ui.label(
                                                    RichText::new("· silme yetkin yok")
                                                        .size(11.5)
                                                        .color(WARN),
                                                );
                                            }
                                        });
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }

                    if !self.selected.is_empty() {
                        ui.add_space(4.0);
                        if full_button(
                            ui,
                            &format!("Seçilen repoları sil ({})", self.selected.len()),
                            DANGER,
                            Color32::WHITE,
                            self.deleting.is_none(),
                        ) {
                            open_delete = true;
                        }
                    }
                    ui.add_space(14.0);
                });
            });

        if refresh {
            self.start_repos_refresh(c);
        }
        // Recompute the filtered list from the same query instead of holding a borrow across
        // the UI closure.
        if select_visible || deselect_visible {
            let names = self.filtered_names();
            if select_visible {
                for name in names {
                    self.selected.insert(name);
                }
            } else {
                for name in names {
                    self.selected.remove(&name);
                }
            }
        }
        if clear_selection {
            self.selected.clear();
        }
        if open_delete {
            self.open_delete_modal();
        }
    }

    fn filtered_names(&self) -> Vec<String> {
        let query = self.repo_search.trim().to_lowercase();
        self.repos
            .iter()
            .filter(|repo| {
                repo.can_delete()
                    && self.repo_filter.matches(repo)
                    && (query.is_empty()
                        || repo.full_name.to_lowercase().contains(&query)
                        || repo
                            .description
                            .as_deref()
                            .map(|desc| desc.to_lowercase().contains(&query))
                            .unwrap_or(false))
            })
            .map(|repo| repo.full_name.clone())
            .collect()
    }

    // ------------------------------------------------------------------
    // Sync tab
    // ------------------------------------------------------------------

    fn show_sync_tab(&mut self, ui: &mut Ui, c: &AsyncCtx) {
        let mut open_picker: Option<PickerKind> = None;
        let mut form_changed = false;
        let mut do_preview = false;
        let mut open_publish = false;
        let mut url_to_open: Option<String> = None;
        let form_valid = self.sync_request().is_ok();
        let noop = self.preview.as_ref().map(|p| p.is_noop()).unwrap_or(false);

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                centered(ui, 720.0, |ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Geliştirmeden public'e yayınla")
                            .strong()
                            .size(22.0)
                            .color(TEXT),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Kaynak daldaki tüm dosyalar hedef repoya tek bir commit olarak kopyalanır. Hedefte olup kaynakta olmayan dosyalar silinir.",
                            )
                            .size(13.0)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);

                    let source = self.repo_by_name(&self.source_repo).cloned();
                    let target = self.repo_by_name(&self.target_repo).cloned();
                    let source_text = match &source {
                        Some(repo) => format!(
                            "{}  ·  {}",
                            clip(&repo.full_name, 42),
                            if repo.private { "private" } else { "public" }
                        ),
                        None => "Kaynak repo seç".to_string(),
                    };
                    let target_text = match &target {
                        Some(repo) => format!(
                            "{}  ·  {}",
                            clip(&repo.full_name, 42),
                            if repo.private { "private" } else { "public" }
                        ),
                        None => "Hedef public repo seç".to_string(),
                    };

                    ui.add_enabled_ui(!self.publishing, |ui| {
                        // 1 · Repositories
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            section_title(ui, "1", "Repolar");
                            ui.label(
                                RichText::new("Kaynak (geliştirme reposu)")
                                    .size(12.5)
                                    .color(MUTED),
                            );
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(&source_text)
                                            .size(15.0)
                                            .strong()
                                            .color(if source.is_some() { TEXT } else { MUTED }),
                                    )
                                    .fill(SURFACE_2)
                                    .min_size(Vec2::new(ui.available_width(), 46.0)),
                                )
                                .clicked()
                            {
                                open_picker = Some(PickerKind::Source);
                            }
                            ui.add_space(2.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("↓").size(18.0).color(ACCENT));
                            });
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Hedef (public repo)")
                                    .size(12.5)
                                    .color(MUTED),
                            );
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(&target_text)
                                            .size(15.0)
                                            .strong()
                                            .color(if target.is_some() { TEXT } else { MUTED }),
                                    )
                                    .fill(SURFACE_2)
                                    .min_size(Vec2::new(ui.available_width(), 46.0)),
                                )
                                .clicked()
                            {
                                open_picker = Some(PickerKind::Target);
                            }
                            match (&source, &target) {
                                (Some(src), Some(dst)) => {
                                    if src.full_name == dst.full_name {
                                        ui.label(
                                            RichText::new(
                                                "Kaynak ve hedef aynı repo. Farklı iki repo seç.",
                                            )
                                            .size(12.5)
                                            .color(WARN_TEXT),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(
                                                "Hedef public. Hedefteki fazla dosyalar yayın sırasında silinir.",
                                            )
                                            .size(12.5)
                                            .color(MUTED),
                                        );
                                    }
                                }
                                (None, _) | (_, None) => {
                                    ui.label(
                                        RichText::new(
                                            "Liste boşsa önce Repolar sekmesinde Yenile'ye bas.",
                                        )
                                        .size(12.5)
                                        .color(MUTED),
                                    );
                                }
                            }
                        });
                        ui.add_space(8.0);

                        // 2 · Branches
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            section_title(ui, "2", "Dallar");
                            ui.label(
                                RichText::new("Kaynak dal").size(12.5).color(MUTED),
                            );
                            let resp = paste_row(
                                ui,
                                &mut self.source_branch,
                                f32::INFINITY,
                                |ui, value, width| {
                                    ui.add_sized(
                                        [width, 40.0],
                                        TextEdit::singleline(value).hint_text("main"),
                                    )
                                },
                            );
                            if resp.changed() {
                                form_changed = true;
                            }
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Hedef dal").size(12.5).color(MUTED),
                            );
                            let resp = paste_row(
                                ui,
                                &mut self.target_branch,
                                f32::INFINITY,
                                |ui, value, width| {
                                    ui.add_sized(
                                        [width, 40.0],
                                        TextEdit::singleline(value).hint_text("main"),
                                    )
                                },
                            );
                            if resp.changed() {
                                form_changed = true;
                            }
                            ui.label(
                                RichText::new(
                                    "Hedef dal yoksa hedefin varsayılan dalından oluşturulur.",
                                )
                                .size(12.0)
                                .color(MUTED),
                            );
                        });
                        ui.add_space(8.0);

                        // 3 · Commit
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            section_title(ui, "3", "Commit bilgisi");
                            ui.label(
                                RichText::new("Başlık (zorunlu)").size(12.5).color(MUTED),
                            );
                            paste_row(
                                ui,
                                &mut self.commit_title,
                                f32::INFINITY,
                                |ui, value, width| {
                                    ui.add(
                                        TextEdit::singleline(value)
                                            .hint_text("Örn. Yeni özellikleri yayınla")
                                            .desired_width(width),
                                    )
                                },
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Açıklama (isteğe bağlı)")
                                    .size(12.5)
                                    .color(MUTED),
                            );
                            paste_row(
                                ui,
                                &mut self.commit_description,
                                f32::INFINITY,
                                |ui, value, width| {
                                    ui.add(
                                        TextEdit::multiline(value)
                                            .hint_text("Bu yayında neler değişti?")
                                            .desired_rows(3)
                                            .desired_width(width),
                                    )
                                },
                            );
                        });
                        ui.add_space(8.0);

                        let can_publish = form_valid
                            && !self.commit_title.trim().is_empty()
                            && !self.publishing
                            && !noop;
                        if full_button(
                            ui,
                            "Değişiklikleri önizle",
                            SURFACE_2,
                            TEXT,
                            form_valid && !self.preview_loading && !self.publishing,
                        ) {
                            do_preview = true;
                        }
                        ui.add_space(4.0);
                        if full_button(
                            ui,
                            "Commit'le ve public repoya gönder",
                            ACCENT,
                            ACCENT_TEXT,
                            can_publish,
                        ) {
                            open_publish = true;
                        }

                        if let Some(err) = &self.sync_form_error {
                            ui.add_space(6.0);
                            error_box(ui, err);
                        }
                        if noop {
                            ui.add_space(6.0);
                            info_box(
                                ui,
                                "Kaynak ve hedef aynı görünüyor. Yayınlanacak değişiklik yok.",
                            );
                        }
                        if self.preview_loading {
                            ui.add_space(6.0);
                            loading_box(ui, "Değişiklikler karşılaştırılıyor...");
                        }
                        if let Some(err) = &self.preview_error {
                            ui.add_space(6.0);
                            error_box(ui, err);
                        }
                        if let Some(plan) = &self.preview {
                            ui.add_space(8.0);
                            preview_card(ui, plan);
                        }
                    });

                    if self.publishing {
                        ui.add_space(8.0);
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
                                ui.label(
                                    RichText::new("Public repoya yayınlanıyor...")
                                        .strong()
                                        .size(16.0)
                                        .color(TEXT),
                                );
                            });
                            ui.add(
                                Label::new(
                                    RichText::new(&self.publish_progress)
                                        .size(13.0)
                                        .color(MUTED),
                                )
                                .wrap(),
                            );
                        });
                    }

                    if let Some(err) = &self.publish_error {
                        ui.add_space(8.0);
                        error_box(ui, &format!("Yayınlanamadı: {err}"));
                    }

                    if let Some(result) = &self.publish_result {
                        ui.add_space(8.0);
                        let mut open = false;
                        Frame::NONE
                            .fill(Color32::from_rgb(0x0F, 0x2A, 0x18))
                            .stroke(Stroke::new(1.0_f32, ACCENT_DARK))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(Margin::same(16))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("Yayınlandı")
                                        .strong()
                                        .size(19.0)
                                        .color(ACCENT),
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(format!(
                                            "{} · {}",
                                            result.target, result.target_branch
                                        ))
                                        .size(13.5)
                                        .color(TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Commit: {}",
                                        short_sha(&result.commit_sha)
                                    ))
                                    .monospace()
                                    .size(13.0)
                                    .color(TEXT),
                                );
                                if result.created_branch {
                                    ui.label(
                                        RichText::new(format!(
                                            "'{}' dalı oluşturuldu.",
                                            result.target_branch
                                        ))
                                        .size(12.5)
                                        .color(MUTED),
                                    );
                                }
                                ui.add(
                                    Label::new(
                                        RichText::new(format!(
                                            "{} ekleme · {} değişiklik · {} silme · {} aynı kaldı",
                                            result.additions,
                                            result.modifications,
                                            result.deletions,
                                            result.unchanged
                                        ))
                                        .size(13.0)
                                        .color(TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                                if full_button(
                                    ui,
                                    "Commit'i tarayıcıda aç",
                                    SURFACE_2,
                                    TEXT,
                                    true,
                                ) {
                                    open = true;
                                }
                            });
                        if open {
                            url_to_open = Some(result.commit_url.clone());
                        }
                    }
                    ui.add_space(16.0);
                });
            });

        if form_changed {
            self.invalidate_preview();
        }
        if let Some(kind) = open_picker {
            if !self.publishing {
                self.repo_picker = Some(kind);
                self.picker_search.clear();
            }
        }
        if do_preview {
            self.start_preview(c);
        }
        if open_publish {
            self.open_publish_modal();
        }
        if let Some(url) = url_to_open {
            if let Err(err) = platform::open_url(&url) {
                self.sync_form_error = Some(err);
            }
        }
    }

    // ------------------------------------------------------------------
    // Bulk delete tab
    // ------------------------------------------------------------------

    fn show_delete_tab(&mut self, ui: &mut Ui, _c: &AsyncCtx) {
        let mut go_select = false;
        let mut open_delete = false;
        let mut remove_name: Option<String> = None;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                centered(ui, 720.0, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Toplu repo silme")
                                .strong()
                                .size(22.0)
                                .color(TEXT),
                        );
                        if !self.selected.is_empty() {
                            badge(
                                ui,
                                &format!("{} seçili", self.selected.len()),
                                Color32::WHITE,
                                DANGER,
                            );
                        }
                    });
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Seçtiğin repolar kalıcı olarak silinir. Bu işlem geri alınamaz ve token'da delete_repo izni gerekir.",
                            )
                            .size(13.0)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);

                    if let Some(progress) = &self.deleting {
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(18.0).color(DANGER));
                                ui.label(
                                    RichText::new(format!(
                                        "Siliniyor: {}/{}",
                                        progress.done + 1,
                                        progress.total
                                    ))
                                    .strong()
                                    .size(16.0)
                                    .color(TEXT),
                                );
                            });
                            let ratio = if progress.total == 0 {
                                0.0
                            } else {
                                progress.done as f32 / progress.total as f32
                            };
                            ui.add(
                                egui::ProgressBar::new(ratio)
                                    .text(format!("{}/{}", progress.done, progress.total))
                                    .fill(DANGER),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(&progress.current)
                                        .monospace()
                                        .size(12.5)
                                        .color(MUTED),
                                )
                                .wrap(),
                            );
                        });
                    } else if self.selected.is_empty() {
                        empty_box(
                            ui,
                            "Silinecek repo seçilmedi. Repolar sekmesinden silmek istediğin repoları seç.",
                        );
                        ui.add_space(6.0);
                        if full_button(ui, "Repo seçimine git", ACCENT, ACCENT_TEXT, true) {
                            go_select = true;
                        }
                    } else {
                        let mut names: Vec<String> = self.selected.iter().cloned().collect();
                        names.sort();
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "Silinmek üzere seçilen repolar ({})",
                                    names.len()
                                ))
                                .strong()
                                .size(15.0)
                                .color(TEXT),
                            );
                            ui.add_space(2.0);
                            for name in names {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        Label::new(
                                            RichText::new(&name)
                                                .size(13.5)
                                                .color(TEXT),
                                        )
                                        .truncate(),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                Button::new(
                                                    RichText::new("Çıkar")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                )
                                                .fill(SURFACE_2),
                                            )
                                            .clicked()
                                        {
                                            remove_name = Some(name.clone());
                                        }
                                    });
                                });
                            }
                        });
                        ui.add_space(8.0);
                        if full_button(
                            ui,
                            &format!("Seçilen {} repoyu sil", self.selected.len()),
                            DANGER,
                            Color32::WHITE,
                            self.deleting.is_none(),
                        ) {
                            open_delete = true;
                        }
                    }

                    if let Some(results) = &self.delete_results {
                        ui.add_space(10.0);
                        let ok_count = results.iter().filter(|item| item.ok).count();
                        let fail_count = results.len() - ok_count;
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "Silme sonucu: {ok_count} başarılı, {fail_count} başarısız"
                                ))
                                .strong()
                                .size(16.0)
                                .color(TEXT),
                            );
                            ui.add_space(4.0);
                            for item in results {
                                if item.ok {
                                    ui.horizontal(|ui| {
                                        badge(ui, "SİLİNDİ", ACCENT_TEXT, ACCENT);
                                        ui.add(
                                            Label::new(
                                                RichText::new(&item.full_name)
                                                    .size(13.5)
                                                    .color(TEXT),
                                            )
                                            .truncate(),
                                        );
                                    });
                                } else {
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(&item.full_name)
                                            .strong()
                                            .size(13.5)
                                            .color(DANGER_TEXT),
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(
                                                item.error
                                                    .as_deref()
                                                    .unwrap_or("Silinemedi."),
                                            )
                                            .size(12.5)
                                            .color(DANGER_TEXT),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add_space(2.0);
                            }
                        });
                    }
                    ui.add_space(16.0);
                });
            });

        if let Some(name) = remove_name {
            self.selected.remove(&name);
        }
        if go_select {
            self.tab = Tab::Repos;
        }
        if open_delete {
            self.open_delete_modal();
        }
    }

    // ------------------------------------------------------------------
    // Modals
    // ------------------------------------------------------------------

    fn show_picker_modal(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.repo_picker else {
            return;
        };
        let mut chosen: Option<Repo> = None;
        let mut close = false;
        let title = match kind {
            PickerKind::Source => "Kaynak repo seç",
            PickerKind::Target => "Hedef public repo seç",
        };
        let current = match kind {
            PickerKind::Source => self.source_repo.clone(),
            PickerKind::Target => self.target_repo.clone(),
        };
        let mut search = std::mem::take(&mut self.picker_search);
        let modal_width = (ctx.screen_rect().width() - 56.0).clamp(270.0, 440.0);
        let list_height = (ctx.screen_rect().height() * 0.48).clamp(170.0, 390.0);

        {
            let repos = &self.repos;
            let response = Modal::new(Id::new("repo_picker"))
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(modal_width);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).strong().size(19.0).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new("Kapat").size(13.0).color(MUTED),
                                    )
                                    .fill(SURFACE_2),
                                )
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    paste_row(ui, &mut search, f32::INFINITY, |ui, value, width| {
                        ui.add(
                            TextEdit::singleline(value)
                                .hint_text("Repo ara (ad veya açıklama)")
                                .desired_width(width),
                        )
                    });
                    ui.add_space(2.0);

                    if repos.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(
                                    "Repo listesi boş. Önce Repolar sekmesinde Yenile'ye bas.",
                                )
                                .size(13.0)
                                .color(MUTED),
                            )
                            .wrap(),
                        );
                    }
                    let query = search.trim().to_lowercase();
                    let filtered: Vec<&Repo> = repos
                        .iter()
                        .filter(|repo| {
                            query.is_empty()
                                || repo.full_name.to_lowercase().contains(&query)
                                || repo
                                    .description
                                    .as_deref()
                                    .map(|desc| desc.to_lowercase().contains(&query))
                                    .unwrap_or(false)
                        })
                        .collect();

                    ScrollArea::vertical()
                        .max_height(list_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if filtered.is_empty() {
                                ui.label(
                                    RichText::new("Eşleşen repo yok.")
                                        .size(13.0)
                                        .color(MUTED),
                                );
                            }
                            for repo in filtered {
                                let disabled = kind == PickerKind::Target && repo.private;
                                let is_current =
                                    current.as_deref() == Some(repo.full_name.as_str());
                                let visibility = if repo.private { "private" } else { "public" };
                                let label = format!(
                                    "{}  ·  {}",
                                    clip(&repo.full_name, 40),
                                    visibility
                                );
                                let fill = if is_current {
                                    ACCENT_DARK
                                } else if disabled {
                                    SURFACE
                                } else if repo.private {
                                    WARN_DIM
                                } else {
                                    SURFACE_2
                                };
                                let color = if disabled {
                                    MUTED
                                } else if is_current {
                                    Color32::WHITE
                                } else if repo.private {
                                    WARN_TEXT
                                } else {
                                    TEXT
                                };
                                let button = Button::new(
                                    RichText::new(label).size(14.0).strong().color(color),
                                )
                                .fill(fill)
                                .min_size(Vec2::new(ui.available_width(), 44.0));
                                let response = ui.add_enabled(!disabled, button);
                                let response = if disabled {
                                    response.on_disabled_hover_text(
                                        "Hedef repo herkese açık (public) olmalı.",
                                    )
                                } else {
                                    response
                                };
                                if response.clicked() {
                                    chosen = Some(repo.clone());
                                }
                                ui.add_space(4.0);
                            }
                        });

                    if kind == PickerKind::Target {
                        ui.label(
                            RichText::new(
                                "Özel (private) repolar hedef olarak seçilemez. Hedef herkese açık olmalı.",
                            )
                            .size(12.0)
                            .color(MUTED),
                        );
                    } else {
                        ui.label(
                            RichText::new(
                                "Kaynak genellikle private geliştirme repondur; public repoyu da seçebilirsin.",
                            )
                            .size(12.0)
                            .color(MUTED),
                        );
                    }
                });
            if response.should_close() {
                close = true;
            }
        }
        self.picker_search = search;
        if let Some(repo) = chosen {
            self.choose_repo(kind, &repo);
            self.repo_picker = None;
        } else if close {
            self.repo_picker = None;
        }
    }

    fn show_delete_modal(&mut self, ctx: &egui::Context, c: &AsyncCtx) {
        if !self.delete_modal_open {
            return;
        }
        let mut names: Vec<String> = self.selected.iter().cloned().collect();
        names.sort();
        let width = (ctx.screen_rect().width() - 64.0).clamp(260.0, 390.0);
        let mut confirm = false;
        let mut cancel = false;

        let response = Modal::new(Id::new("delete_modal"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.label(
                    RichText::new("Repoları kalıcı olarak sil")
                        .strong()
                        .size(19.0)
                        .color(DANGER_TEXT),
                );
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "{} repo kalıcı olarak silinecek. Bu işlem geri alınamaz.",
                            names.len()
                        ))
                        .size(14.0)
                        .color(TEXT),
                    )
                    .wrap(),
                );
                Frame::NONE
                    .fill(INPUT_BG)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::vertical()
                            .max_height(140.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for name in names.iter().take(50) {
                                    ui.add(
                                        Label::new(
                                            RichText::new(format!("•  {name}"))
                                                .size(13.0)
                                                .color(TEXT),
                                        )
                                        .truncate(),
                                    );
                                }
                                if names.len() > 50 {
                                    ui.label(
                                        RichText::new(format!(
                                            "... ve {} repo daha",
                                            names.len() - 50
                                        ))
                                        .size(12.5)
                                        .color(MUTED),
                                    );
                                }
                            });
                    });
                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new(
                            "Onaylamak için aşağıdaki kutuya büyük harflerle SIL yaz.",
                        )
                        .size(13.0)
                        .color(MUTED),
                    )
                    .wrap(),
                );
                paste_row(
                    ui,
                    &mut self.delete_confirm_text,
                    f32::INFINITY,
                    |ui, value, width| {
                        ui.add(
                            TextEdit::singleline(value)
                                .hint_text("SIL")
                                .desired_width(width),
                        )
                    },
                );
                ui.add_space(4.0);
                let can_confirm = self.delete_confirm_text.trim() == "SIL"
                    && !self.selected.is_empty()
                    && self.deleting.is_none();
                let gap = 8.0;
                let button_width = ((width - gap) / 2.0).max(80.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if ui
                        .add(
                            Button::new(RichText::new("Vazgeç").size(14.0).color(TEXT))
                                .fill(SURFACE_2)
                                .min_size(Vec2::new(button_width, 44.0)),
                        )
                        .clicked()
                    {
                        cancel = true;
                    }
                    ui.add_space(gap);
                    if ui
                        .add_enabled(
                            can_confirm,
                            Button::new(
                                RichText::new("Kalıcı olarak sil")
                                    .strong()
                                    .size(14.0)
                                    .color(Color32::WHITE),
                            )
                            .fill(DANGER)
                            .min_size(Vec2::new(button_width, 44.0)),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                });
            });
        if response.should_close() {
            cancel = true;
        }
        if confirm && !cancel {
            self.delete_modal_open = false;
            self.start_delete(c);
        } else if cancel {
            self.delete_modal_open = false;
            self.delete_confirm_text.clear();
        }
    }

    fn show_publish_modal(&mut self, ctx: &egui::Context, c: &AsyncCtx) {
        if !self.publish_modal_open {
            return;
        }
        let request = self.sync_request().ok();
        let preview = self.preview.clone();
        let title = self.commit_title.trim().to_string();
        let width = (ctx.screen_rect().width() - 64.0).clamp(260.0, 400.0);
        let mut confirm = false;
        let mut cancel = false;

        let response = Modal::new(Id::new("publish_modal"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.label(
                    RichText::new("Public repoya yayınla")
                        .strong()
                        .size(19.0)
                        .color(TEXT),
                );
                if let Some(request) = &request {
                    ui.add(
                        Label::new(
                            RichText::new(format!(
                                "{}  →  {}",
                                clip(&request.source, 38),
                                clip(&request.target, 38)
                            ))
                            .strong()
                            .size(14.0)
                            .color(TEXT),
                        )
                        .wrap(),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Kaynak dal: {}  ·  Hedef dal: {}",
                            request.source_branch.trim(),
                            request.target_branch.trim()
                        ))
                        .size(12.5)
                        .color(MUTED),
                    );
                } else {
                    error_box(ui, "Seçimler geçersiz. Formu kontrol et.");
                }

                if let Some(plan) = &preview {
                    ui.add_space(2.0);
                    ui.add(
                        Label::new(
                            RichText::new(format!(
                                "{} ekleme · {} değişiklik · {} silme",
                                plan.additions, plan.modifications, plan.deletions
                            ))
                            .size(13.5)
                            .color(TEXT),
                        )
                        .wrap(),
                    );
                    if plan.creates_branch {
                        ui.label(
                            RichText::new(format!(
                                "'{}' dalı oluşturulacak.",
                                plan.target_branch
                            ))
                            .size(12.5)
                            .color(WARN_TEXT),
                        );
                    }
                } else {
                    ui.label(
                        RichText::new(
                            "Önizleme alınmadı. Yayınlarken kaynak ve hedef yeniden karşılaştırılır.",
                        )
                        .size(12.5)
                        .color(MUTED),
                    );
                }

                ui.add_space(4.0);
                Frame::NONE
                    .fill(WARN_DIM)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x6B, 0x4F, 0x16)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            Label::new(
                                RichText::new(
                                    "Hedef repodaki, kaynak repoda bulunmayan dosyalar silinir. Bu işlem public repoda yeni bir commit oluşturur.",
                                )
                                .size(13.0)
                                .color(WARN_TEXT),
                            )
                            .wrap(),
                        );
                    });

                ui.add_space(4.0);
                ui.add(
                    Label::new(
                        RichText::new(format!("Commit: {title}"))
                            .size(13.0)
                            .color(MUTED),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                let gap = 8.0;
                let button_width = ((width - gap) / 2.0).max(80.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if ui
                        .add(
                            Button::new(RichText::new("Vazgeç").size(14.0).color(TEXT))
                                .fill(SURFACE_2)
                                .min_size(Vec2::new(button_width, 44.0)),
                        )
                        .clicked()
                    {
                        cancel = true;
                    }
                    ui.add_space(gap);
                    if ui
                        .add_enabled(
                            request.is_some(),
                            Button::new(
                                RichText::new("Yayınla")
                                    .strong()
                                    .size(14.0)
                                    .color(ACCENT_TEXT),
                            )
                            .fill(ACCENT)
                            .min_size(Vec2::new(button_width, 44.0)),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                });
            });

        if response.should_close() {
            cancel = true;
        }
        if confirm && !cancel {
            self.publish_modal_open = false;
            self.start_publish(c);
        } else if cancel {
            self.publish_modal_open = false;
        }
    }
}

impl eframe::App for ManagerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let c = AsyncCtx {
            egui_ctx: self.ctx.egui_ctx.clone(),
            tx: self.ctx.tx.clone(),
        };
        self.handle_messages(&c);

        // Android has no working system clipboard in egui/winit. Bridge it: when a text field
        // is focused and the user holds the pointer on it for a short while, paste the system
        // clipboard at the cursor. This avoids a separate paste button.
        if IS_ANDROID {
            let focused = ctx.memory(|m| m.focused()).is_some();
            if focused {
                let (down, start, now) = ctx.input(|i| {
                    (
                        i.pointer.primary_down(),
                        i.pointer.press_start_time(),
                        i.time,
                    )
                });
                if down {
                    if let Some(start_time) = start {
                        if now - start_time >= 0.45 && !self.paste_done_for_press {
                            // Mark this press as handled immediately so a slow or empty clipboard
                            // cannot make us repeat the JNI call on every following frame.
                            self.paste_done_for_press = true;
                            if let Some(text) = platform::clipboard_get_text() {
                                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                                if !text.trim().is_empty() {
                                    ctx.input_mut(|inp| {
                                        inp.events.push(egui::Event::Paste(text));
                                    });
                                    ctx.request_repaint();
                                }
                            }
                        }
                    }
                } else {
                    self.paste_done_for_press = false;
                }
            } else {
                self.paste_done_for_press = false;
            }
        }

        if self.token.is_none() || self.user.is_none() {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(BG))
                .show(ctx, |ui| {
                    self.show_login(ui, &c);
                });
        } else {
            let header_margin = Margin {
                left: 14,
                right: 14,
                top: if IS_ANDROID { 32 } else { 10 },
                bottom: 10,
            };
            egui::TopBottomPanel::top("top_bar")
                .frame(
                    Frame::NONE
                        .fill(SURFACE)
                        .inner_margin(header_margin),
                )
                .show(ctx, |ui| {
                    self.show_top_bar(ui, &c);
                });

            let nav_margin = Margin {
                left: 10,
                right: 10,
                top: 8,
                bottom: if IS_ANDROID { 28 } else { 8 },
            };
            egui::TopBottomPanel::bottom("bottom_nav")
                .frame(Frame::NONE.fill(SURFACE).inner_margin(nav_margin))
                .show(ctx, |ui| {
                    self.show_bottom_nav(ui);
                });

            egui::CentralPanel::default()
                .frame(
                    Frame::NONE
                        .fill(BG)
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ctx, |ui| match self.tab {
                    Tab::Repos => self.show_repos_tab(ui, &c),
                    Tab::Sync => self.show_sync_tab(ui, &c),
                    Tab::Delete => self.show_delete_tab(ui, &c),
                });

            self.show_picker_modal(ctx);
            self.show_delete_modal(ctx, &c);
            self.show_publish_modal(ctx, &c);
        }

        if self.login_in_progress
            || self.loading_repos
            || self.preview_loading
            || self.publishing
            || self.deleting.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else if self.pending_device.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

// ----------------------------------------------------------------------
// Visual helpers
// ----------------------------------------------------------------------

/// Renders a text editor. On Android a paste button is placed next to it because the
/// winit/egui clipboard has no Android implementation. `total_width` is the width of the
/// editor plus the paste button (use `f32::INFINITY` for the available width).
fn paste_row(
    ui: &mut Ui,
    target: &mut String,
    total_width: f32,
    add_editor: impl FnOnce(&mut Ui, &mut String, f32) -> egui::Response,
) -> egui::Response {
    let available = ui.available_width();
    let total = if total_width.is_finite() {
        total_width.min(available)
    } else {
        available
    };
    // On Android the system clipboard is bridged through a long-press on the field (see
    // `ManagerApp::update`), so no separate paste button is needed.
    add_editor(ui, target, total)
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = SURFACE_2;
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = BLUE;
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);

    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);

    visuals.widgets.inactive.bg_fill = SURFACE_2;
    visuals.widgets.inactive.weak_bg_fill = SURFACE_2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x2D, 0x33, 0x3B);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2D, 0x33, 0x3B);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x58, 0x62, 0x6E));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);

    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_DARK;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);

    visuals.widgets.open.bg_fill = SURFACE_2;
    visuals.widgets.open.weak_bg_fill = SURFACE_2;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, BORDER);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::proportional(24.0),
    );
    style.text_styles.insert(TextStyle::Body, FontId::proportional(16.0));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::proportional(15.5),
    );
    style.text_styles.insert(TextStyle::Small, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(13.0));
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 8.0);
    style.spacing.interact_size.y = 42.0;
    ctx.set_style(style);
}

fn card() -> Frame {
    Frame::NONE
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(14))
}

fn modal_frame() -> Frame {
    Frame::NONE
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(16))
}

/// Centers content horizontally up to `max_width` so the UI stays readable on tablets/desktop.
fn centered<R>(ui: &mut Ui, max_width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let available = ui.available_width();
    let width = available.min(max_width);
    let pad = ((available - width) * 0.5).max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).strong().color(fg));
        });
}

fn visibility_badge(ui: &mut Ui, private: bool) {
    if private {
        badge(ui, "PRIVATE", WARN_TEXT, WARN_DIM);
    } else {
        badge(ui, "PUBLIC", ACCENT_TEXT, ACCENT_DARK);
    }
}

fn section_title(ui: &mut Ui, number: &str, title: &str) {
    ui.horizontal(|ui| {
        badge(ui, number, ACCENT_TEXT, ACCENT);
        ui.label(RichText::new(title).strong().size(17.0).color(TEXT));
    });
}

/// Full-width button with explicit fill and label colour.
fn full_button(ui: &mut Ui, label: &str, fill: Color32, text_color: Color32, enabled: bool) -> bool {
    let width = ui.available_width();
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).strong().color(text_color))
            .fill(fill)
            .min_size(Vec2::new(width, 48.0)),
    )
    .clicked()
}

fn error_box(ui: &mut Ui, message: &str) {
    Frame::NONE
        .fill(DANGER_DIM)
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x6E, 0x28, 0x28)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                Label::new(RichText::new(message).size(13.5).color(DANGER_TEXT)).wrap(),
            );
        });
}

fn warn_box(ui: &mut Ui, message: &str) {
    Frame::NONE
        .fill(WARN_DIM)
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x6B, 0x4F, 0x16)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(Label::new(RichText::new(message).size(13.5).color(WARN_TEXT)).wrap());
        });
}

fn info_box(ui: &mut Ui, message: &str) {
    Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x24, 0x3A))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x2A, 0x4A, 0x6E)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(Label::new(RichText::new(message).size(13.5).color(BLUE)).wrap());
        });
}

fn loading_box(ui: &mut Ui, message: &str) {
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
            ui.add(Label::new(RichText::new(message).size(14.0).color(MUTED)).wrap());
        });
    });
}

fn empty_box(ui: &mut Ui, message: &str) {
    Frame::NONE
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.add(
                    Label::new(RichText::new(message).size(14.0).color(MUTED)).wrap(),
                );
            });
        });
}

fn preview_card(ui: &mut Ui, plan: &SyncPlan) {
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Önizleme").strong().size(17.0).color(TEXT));
            if plan.additions > 0 {
                badge(ui, &format!("+{} ekleme", plan.additions), ACCENT, ACCENT_DARK);
            }
            if plan.modifications > 0 {
                badge(
                    ui,
                    &format!("~{} değişiklik", plan.modifications),
                    WARN_TEXT,
                    WARN_DIM,
                );
            }
            if plan.deletions > 0 {
                badge(
                    ui,
                    &format!("-{} silme", plan.deletions),
                    DANGER_TEXT,
                    DANGER_DIM,
                );
            }
            badge(
                ui,
                &format!("={} aynı", plan.unchanged),
                MUTED,
                SURFACE_2,
            );
        });
        ui.add(
            Label::new(
                RichText::new(format!(
                    "{}:{}  →  {}:{}",
                    plan.source, plan.source_branch, plan.target, plan.target_branch
                ))
                .size(12.5)
                .color(MUTED),
            )
            .wrap(),
        );
        if plan.creates_branch {
            ui.label(
                RichText::new(format!(
                    "Hedef dal yok; '{}' dalı oluşturulacak.",
                    plan.target_branch
                ))
                .size(12.5)
                .color(WARN_TEXT),
            );
        }
        if plan.target_empty {
            ui.label(
                RichText::new("Hedef repo boş; ilk commit oluşturulacak.")
                    .size(12.5)
                    .color(MUTED),
            );
        }
        if plan.changes.is_empty() {
            ui.label(
                RichText::new("Dosya farkı yok.")
                    .size(13.0)
                    .color(MUTED),
            );
        } else {
            ui.add_space(4.0);
            Frame::NONE
                .fill(INPUT_BG)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ScrollArea::vertical()
                        .max_height(230.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for change in &plan.changes {
                                ui.horizontal(|ui| {
                                    let (tag, color) = match change.kind {
                                        ChangeKind::Added => ("EKLENDİ", ACCENT),
                                        ChangeKind::Modified => ("DEĞİŞTİ", WARN),
                                        ChangeKind::Deleted => ("SİLİNDİ", DANGER),
                                    };
                                    ui.add_sized(
                                        [62.0, 18.0],
                                        Label::new(
                                            RichText::new(tag).size(10.5).strong().color(color),
                                        ),
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(&change.path)
                                                .monospace()
                                                .size(12.0)
                                                .color(TEXT),
                                        )
                                        .truncate(),
                                    );
                                });
                            }
                        });
                });
            if plan.changes_truncated {
                ui.label(
                    RichText::new(format!(
                        "İlk {} değişiklik gösteriliyor; toplam {} değişiklik var.",
                        plan.changes.len(),
                        plan.total_changes()
                    ))
                    .size(12.0)
                    .color(MUTED),
                );
            }
        }
    });
}

fn clip(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn short_date(value: &str) -> &str {
    value.get(..10).unwrap_or(value)
}

fn short_sha(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

