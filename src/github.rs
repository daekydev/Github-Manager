//! GitHub REST API client, OAuth device flow and the data types shared with the UI.

use std::fmt;
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const API_BASE: &str = "https://api.github.com";
pub const OAUTH_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub const OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub const DEVICE_VERIFICATION_URL: &str = "https://github.com/login/device";
pub const OAUTH_SCOPES: &str = "repo delete_repo read:user";
pub const USER_AGENT: &str = "GitHub-Manager-Android/1.0";

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const BRANCH: &AsciiSet = &SEGMENT.remove(b'/');

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: Option<u16>,
    pub message: String,
    pub hint: Option<String>,
}

impl ApiError {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        if self.hint.is_none() {
            self.hint = Some(hint.into());
        }
        self
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(code) => write!(f, "GitHub API hatası ({}): {}", code, self.message)?,
            None => write!(f, "{}", self.message)?,
        }
        if let Some(hint) = &self.hint {
            write!(f, " {}", hint)?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Permissions {
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub push: bool,
    #[serde(default)]
    pub pull: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoOwner {
    pub login: String,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

fn default_branch() -> String {
    "main".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repo {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    pub full_name: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default = "default_branch")]
    pub default_branch: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner: Option<RepoOwner>,
    #[serde(default)]
    pub permissions: Option<Permissions>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub pushed_at: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
}

impl Repo {
    pub fn can_delete(&self) -> bool {
        self.permissions.as_ref().map(|p| p.admin).unwrap_or(false)
    }

    pub fn is_org(&self) -> bool {
        self.owner
            .as_ref()
            .and_then(|o| o.kind.as_deref())
            .map(|k| k.eq_ignore_ascii_case("Organization"))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .user_agent(USER_AGENT)
        .build()
}

fn segment(value: &str) -> String {
    utf8_percent_encode(value, SEGMENT).to_string()
}

fn branch_path(branch: &str) -> String {
    // Slashes separate branch path segments and must stay readable for GitHub's routing.
    utf8_percent_encode(branch, BRANCH).to_string()
}

fn split_repo(full_name: &str) -> Result<(&str, &str), ApiError> {
    let (owner, name) = full_name
        .trim()
        .split_once('/')
        .ok_or_else(|| ApiError::other("Repo adı 'sahip/repo' biçiminde değil."))?;
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return Err(ApiError::other("Repo adı 'sahip/repo' biçiminde değil."));
    }
    Ok((owner, name))
}

/// Returns the REST prefix for a repository, e.g. `/repos/owner/name`.
pub fn repo_prefix(full_name: &str) -> Result<String, ApiError> {
    let (owner, name) = split_repo(full_name)?;
    Ok(format!("/repos/{}/{}", segment(owner), segment(name)))
}

fn parse_error_body(body: &str) -> (String, Option<String>) {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let mut message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("GitHub isteği başarısız oldu.")
        .to_string();
    if let Some(errors) = value.get("errors").and_then(Value::as_array) {
        let details: Vec<String> = errors
            .iter()
            .filter_map(|entry| {
                entry
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| entry.get("code").and_then(Value::as_str))
                    .map(str::to_string)
            })
            .collect();
        if !details.is_empty() {
            message.push_str(&format!(" ({})", details.join("; ")));
        }
    }
    let request_id = value
        .get("documentation_url")
        .and_then(Value::as_str)
        .map(str::to_string);
    (message, request_id)
}

fn api_error(code: u16, body: &str) -> ApiError {
    let (message, _) = parse_error_body(body);
    let hint = match code {
        401 => Some("Token geçersiz veya süresi dolmuş. Yeniden giriş yap.".to_string()),
        403 if message.to_ascii_lowercase().contains("rate limit") => {
            Some("GitHub API istek limiti doldu. Bir süre sonra tekrar dene.".to_string())
        }
        403 => Some(
            "Yetki yok. Token'da repo ve delete_repo izinleri olduğundan emin ol.".to_string(),
        ),
        404 => Some("Kaynak bulunamadı veya bu işlem için yetkin yok.".to_string()),
        _ => None,
    };
    ApiError {
        status: Some(code),
        message,
        hint,
    }
}

fn transport_error(err: ureq::Transport) -> ApiError {
    ApiError::other(format!(
        "GitHub'a bağlanılamadı. İnternet bağlantını kontrol et. ({err})"
    ))
}

fn parse_json<T: DeserializeOwned>(text: &str) -> Result<T, ApiError> {
    serde_json::from_str(text).map_err(|_| ApiError::other("GitHub yanıtı çözümlenemedi."))
}

#[derive(Clone)]
pub struct GitHubClient {
    token: String,
    agent: ureq::Agent,
}

impl GitHubClient {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            agent: agent(),
        }
    }

    fn request(
        &self,
        method: &str,
        url: &str,
        accept: &str,
        body: Option<&Value>,
    ) -> Result<ureq::Response, ApiError> {
        let mut req = self
            .agent
            .request(method, url)
            .set("Accept", accept)
            .set("X-GitHub-Api-Version", "2022-11-28")
            .set("Authorization", &format!("Bearer {}", self.token));
        if body.is_some() {
            req = req.set("Content-Type", "application/json");
        }
        let result = match body {
            Some(value) => {
                let text = serde_json::to_string(value)
                    .map_err(|_| ApiError::other("İstek gövdesi hazırlanamadı."))?;
                req.send_string(&text)
            }
            None => req.call(),
        };
        match result {
            Ok(response) => Ok(response),
            Err(ureq::Error::Status(code, response)) => {
                let text = response.into_string().unwrap_or_default();
                Err(api_error(code, &text))
            }
            Err(ureq::Error::Transport(err)) => Err(transport_error(err)),
        }
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let url = format!("{API_BASE}{path}");
        let response = self.request("GET", &url, "application/vnd.github+json", None)?;
        let text = response
            .into_string()
            .map_err(|_| ApiError::other("GitHub yanıtı okunamadı."))?;
        parse_json(&text)
    }

    fn post_json<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T, ApiError> {
        let url = format!("{API_BASE}{path}");
        let response = self.request("POST", &url, "application/vnd.github+json", Some(body))?;
        let text = response
            .into_string()
            .map_err(|_| ApiError::other("GitHub yanıtı okunamadı."))?;
        parse_json(&text)
    }

    fn patch_json<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T, ApiError> {
        let url = format!("{API_BASE}{path}");
        let response = self.request("PATCH", &url, "application/vnd.github+json", Some(body))?;
        let text = response
            .into_string()
            .map_err(|_| ApiError::other("GitHub yanıtı okunamadı."))?;
        parse_json(&text)
    }

    fn delete_empty(&self, path: &str) -> Result<(), ApiError> {
        let url = format!("{API_BASE}{path}");
        self.request("DELETE", &url, "application/vnd.github+json", None)?;
        Ok(())
    }

    /// Current authenticated user, used to validate a token.
    pub fn authenticated_user(&self) -> Result<User, ApiError> {
        self.get_json("/user")
    }

    pub fn get_repo(&self, full_name: &str) -> Result<Repo, ApiError> {
        let prefix = repo_prefix(full_name)?;
        self.get_json(&prefix)
    }

    /// Lists repositories the user owns, collaborates on, or reaches through an organization.
    pub fn list_repos(&self) -> Result<Vec<Repo>, ApiError> {
        let mut all = Vec::new();
        for page in 1..=25 {
            let path = format!(
                "/user/repos?affiliation=owner%2Ccollaborator%2Corganization_member&per_page=100&page={page}&sort=full_name&direction=asc"
            );
            let mut repos: Vec<Repo> = self.get_json(&path)?;
            let count = repos.len();
            all.append(&mut repos);
            if count < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// Permanently deletes a repository. The token needs the `delete_repo` scope and admin rights.
    pub fn delete_repo(&self, full_name: &str) -> Result<(), ApiError> {
        let prefix = repo_prefix(full_name)?;
        self.delete_empty(&prefix).map_err(|err| {
            let hint = match err.status {
                Some(403) | Some(404) => {
                    "Repo silinemedi: admin yetkin yok veya token'da delete_repo izni eksik."
                }
                _ => "Repo silinemedi.",
            };
            err.with_hint(hint)
        })
    }

    /// Returns the branch tip, or `None` when the branch (or the whole repository) is empty.
    pub fn get_branch_ref(
        &self,
        full_name: &str,
        branch: &str,
    ) -> Result<Option<BranchRef>, ApiError> {
        let prefix = repo_prefix(full_name)?;
        let path = format!("{prefix}/git/ref/heads/{}", branch_path(branch));
        match self.get_json::<Value>(&path) {
            Ok(value) => {
                let wanted = format!("refs/heads/{branch}");
                let mut candidates: Vec<Value> = match value {
                    Value::Array(items) => items,
                    Value::Object(_) => vec![value],
                    _ => Vec::new(),
                };
                let found = candidates
                    .iter_mut()
                    .find(|item| item.get("ref").and_then(Value::as_str) == Some(wanted.as_str()))
                    .and_then(|item| item.get("object"))
                    .and_then(|object| {
                        let sha = object.get("sha").and_then(Value::as_str)?;
                        let kind = object
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("commit");
                        Some(serde_json::from_value::<BranchRef>(json!({
                            "sha": sha,
                            "type": kind
                        })))
                    });
                match found {
                    Some(Ok(reference)) => Ok(Some(reference)),
                    Some(Err(_)) => Err(ApiError::other("Dal bilgisi çözümlenemedi.")),
                    None => Ok(None),
                }
            }
            Err(err) if matches!(err.status, Some(404) | Some(409)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn get_commit_tree(&self, full_name: &str, commit_sha: &str) -> Result<String, ApiError> {
        let prefix = repo_prefix(full_name)?;
        let value: Value = self.get_json(&format!("{prefix}/git/commits/{}", segment(commit_sha)))?;
        value
            .get("tree")
            .and_then(|tree| tree.get("sha"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ApiError::other("Commit ağacı bulunamadı."))
    }

    pub fn get_tree_recursive(
        &self,
        full_name: &str,
        tree_sha: &str,
    ) -> Result<TreeListing, ApiError> {
        let prefix = repo_prefix(full_name)?;
        let listing: TreeListing =
            self.get_json(&format!("{prefix}/git/trees/{}?recursive=1", segment(tree_sha)))?;
        Ok(listing)
    }

    /// Raw bytes of a Git blob. Used when copying a changed file to another repository.
    pub fn get_blob_bytes(
        &self,
        full_name: &str,
        blob_sha: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ApiError> {
        let prefix = repo_prefix(full_name)?;
        let url = format!("{API_BASE}{prefix}/git/blobs/{}", segment(blob_sha));
        let response = self.request("GET", &url, "application/vnd.github.raw+json", None)?;
        let mut bytes = Vec::new();
        let reader = response.into_reader();
        reader
            .take((max_bytes as u64) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::other("Dosya içeriği okunamadı."))?;
        if bytes.len() > max_bytes {
            return Err(ApiError::other(format!(
                "Dosya GitHub API sınırı olan {} MB'tan büyük.",
                max_bytes / (1024 * 1024)
            )));
        }
        Ok(bytes)
    }

    pub fn create_blob(&self, full_name: &str, bytes: &[u8]) -> Result<String, ApiError> {
        use base64::Engine as _;
        let prefix = repo_prefix(full_name)?;
        let content = base64::engine::general_purpose::STANDARD.encode(bytes);
        let response: ShaResponse = self.post_json(
            &format!("{prefix}/git/blobs"),
            &json!({ "content": content, "encoding": "base64" }),
        )?;
        Ok(response.sha)
    }

    pub fn create_tree(
        &self,
        full_name: &str,
        entries: &[NewTreeEntry],
    ) -> Result<String, ApiError> {
        let prefix = repo_prefix(full_name)?;
        let response: ShaResponse = self.post_json(
            &format!("{prefix}/git/trees"),
            &json!({ "tree": entries }),
        )?;
        Ok(response.sha)
    }

    pub fn create_commit(
        &self,
        full_name: &str,
        message: &str,
        tree_sha: &str,
        parents: &[String],
    ) -> Result<CreatedCommit, ApiError> {
        let prefix = repo_prefix(full_name)?;
        self.post_json(
            &format!("{prefix}/git/commits"),
            &json!({
                "message": message,
                "tree": tree_sha,
                "parents": parents,
            }),
        )
    }

    /// Fast-forwards an existing branch. Fails if the branch moved in the meantime.
    pub fn update_branch_ref(
        &self,
        full_name: &str,
        branch: &str,
        commit_sha: &str,
    ) -> Result<(), ApiError> {
        let prefix = repo_prefix(full_name)?;
        let path = format!("{prefix}/git/refs/heads/{}", branch_path(branch));
        let _: Value = self.patch_json(
            &path,
            &json!({ "sha": commit_sha, "force": false }),
        )?;
        Ok(())
    }

    pub fn create_branch_ref(
        &self,
        full_name: &str,
        branch: &str,
        commit_sha: &str,
    ) -> Result<(), ApiError> {
        let prefix = repo_prefix(full_name)?;
        let _: Value = self.post_json(
            &format!("{prefix}/git/refs"),
            &json!({ "ref": format!("refs/heads/{branch}"), "sha": commit_sha }),
        )?;
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BranchRef {
    pub sha: String,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShaResponse {
    pub sha: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedCommit {
    pub sha: String,
    #[serde(default)]
    pub html_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TreeListing {
    pub sha: String,
    #[serde(default)]
    pub tree: Vec<TreeEntry>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewTreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
}

// ---------------------------------------------------------------------------
// OAuth device flow (public client, no client secret)
// ---------------------------------------------------------------------------

fn device_error(value: &Value, fallback: &str) -> String {
    let code = value.get("error").and_then(Value::as_str);
    let description = value
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or(fallback);
    match code {
        Some("device_flow_disabled") => {
            "Bu OAuth uygulamasında Device Flow kapalı. GitHub uygulama ayarlarından etkinleştir."
                .to_string()
        }
        Some("incorrect_client_credentials") | Some("client_id_missing") => {
            "Client ID geçersiz. GitHub OAuth uygulamanın Client ID'sini kontrol et.".to_string()
        }
        Some("access_denied") => "Giriş GitHub'da reddedildi.".to_string(),
        Some("expired_token") => "Kodun süresi doldu. Yeni bir kod al.".to_string(),
        _ => description.to_string(),
    }
}

fn oauth_post_form(url: &str, fields: &[(&str, &str)]) -> Result<Value, ApiError> {
    let client = agent();
    let result = client
        .post(url)
        .set("Accept", "application/json")
        .send_form(fields);
    let body = match result {
        Ok(response) => response
            .into_string()
            .map_err(|_| ApiError::other("GitHub yanıtı okunamadı."))?,
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            return Err(api_error(code, &text));
        }
        Err(ureq::Error::Transport(err)) => return Err(transport_error(err)),
    };
    let value: Value = serde_json::from_str(&body)
        .map_err(|_| ApiError::other("GitHub giriş yanıtı çözümlenemedi."))?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        if !error.is_empty() {
            return Err(ApiError::other(device_error(&value, &body)));
        }
    }
    Ok(value)
}

pub fn start_device_flow(client_id: &str) -> Result<DeviceStart, ApiError> {
    let value = oauth_post_form(
        OAUTH_DEVICE_CODE_URL,
        &[("client_id", client_id), ("scope", OAUTH_SCOPES)],
    )?;
    let device_code = value
        .get("device_code")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::other("GitHub cihaz kodu vermedi."))?
        .to_string();
    let user_code = value
        .get("user_code")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::other("GitHub kullanıcı kodu vermedi."))?
        .to_string();
    let verification_uri = value
        .get("verification_uri")
        .and_then(Value::as_str)
        .unwrap_or(DEVICE_VERIFICATION_URL)
        .to_string();
    let verification_uri_complete = value
        .get("verification_uri_complete")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(DeviceStart {
        device_code,
        user_code,
        verification_uri,
        verification_uri_complete,
        expires_in: value
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(900),
        interval: value
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .max(1),
    })
}

fn sleep_cancelable(seconds: u64, cancelled: &AtomicBool) -> bool {
    let mut waited = 0;
    while waited < seconds * 1000 {
        if cancelled.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
        waited += 250;
    }
    !cancelled.load(Ordering::Relaxed)
}

/// Polls GitHub until the user approves the code. Returns a validated token and user.
pub fn poll_device_login(
    client_id: &str,
    device_code: &str,
    interval: u64,
    expires_in: u64,
    cancelled: &AtomicBool,
) -> Result<(String, User), ApiError> {
    let deadline = Instant::now() + Duration::from_secs(expires_in.max(30));
    let mut wait_seconds = interval.max(1);
    loop {
        if !sleep_cancelable(wait_seconds, cancelled) {
            return Err(ApiError::other("Giriş iptal edildi."));
        }
        if Instant::now() >= deadline {
            return Err(ApiError::other("Kodun süresi doldu. Yeni bir kod al."));
        }
        let value = oauth_post_form(
            OAUTH_TOKEN_URL,
            &[
                ("client_id", client_id),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        );
        let value = match value {
            Ok(value) => value,
            Err(err) => {
                // A temporary network problem should not throw away a login the user is confirming.
                if err.status.is_none() && !cancelled.load(Ordering::Relaxed) {
                    log::warn!("device flow poll failed: {}", err.message);
                    if Instant::now() < deadline {
                        wait_seconds = 5;
                        continue;
                    }
                }
                return Err(err);
            }
        };
        if let Some(token) = value.get("access_token").and_then(Value::as_str) {
            if cancelled.load(Ordering::Relaxed) {
                return Err(ApiError::other("Giriş iptal edildi."));
            }
            return login_with_token(token);
        }
        match value.get("error").and_then(Value::as_str).unwrap_or("") {
            "authorization_pending" => {}
            "slow_down" => {
                wait_seconds = value
                    .get("interval")
                    .and_then(Value::as_u64)
                    .unwrap_or(wait_seconds + 5)
                    .max(1);
            }
            _ => return Err(ApiError::other(device_error(&value, "GitHub girişi tamamlanamadı."))),
        }
    }
}

/// Validates a token with `GET /user` and returns it together with the user.
pub fn login_with_token(token: &str) -> Result<(String, User), ApiError> {
    let client = GitHubClient::new(token);
    let user = client.authenticated_user()?;
    Ok((token.to_string(), user))
}

/// Validates a personal access token typed by the user.
pub fn login_with_pat(token: &str) -> Result<(String, User), ApiError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(ApiError::other("Token boş olamaz."));
    }
    login_with_token(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_prefix_encodes_path_parts() {
        assert_eq!(repo_prefix("daeky/my repo").unwrap(), "/repos/daeky/my%20repo");
        assert!(repo_prefix("badname").is_err());
        assert!(repo_prefix("a/b/c").is_err());
    }

    #[test]
    fn branch_path_keeps_slashes() {
        assert_eq!(branch_path("feature/yeni sey"), "feature/yeni%20sey");
        assert_eq!(branch_path("main"), "main");
    }

    #[test]
    fn parses_api_error_message_and_details() {
        let err = api_error(
            422,
            r#"{"message":"Validation Failed","errors":[{"resource":"Reference","code":"already_exists","field":"ref"}]}"#,
        );
        assert_eq!(err.status, Some(422));
        assert!(err.message.contains("Validation Failed"));
        assert!(err.message.contains("already_exists"));
    }
}
