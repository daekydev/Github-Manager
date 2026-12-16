//! Mirrors every file from a source branch into a target branch of another repository.
//!
//! The mirror is built with GitHub's Git Data API: a new tree is created from scratch, so
//! files that exist only in the target are deleted, and one commit with the user supplied
//! title and description is written. The target branch is then fast-forwarded (or created).

use std::collections::HashMap;

use crate::github::{
    ApiError, CreatedCommit, GitHubClient, NewTreeEntry, TreeEntry, TreeListing,
};

/// GitHub rejects Git blobs above 100 MB through the REST API. Keep a small safety margin.
pub const MAX_BLOB_BYTES: usize = 95 * 1024 * 1024;
const LIST_LIMIT: usize = 300;

#[derive(Debug, Clone)]
pub struct SyncRequest {
    pub source: String,
    pub target: String,
    pub source_branch: String,
    pub target_branch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

impl ChangeKind {
    pub fn label(self) -> &'static str {
        match self {
            ChangeKind::Added => "EKLENDİ",
            ChangeKind::Modified => "DEĞİŞTİ",
            ChangeKind::Deleted => "SİLİNDİ",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub source: String,
    pub target: String,
    pub source_branch: String,
    pub target_branch: String,
    pub creates_branch: bool,
    pub target_empty: bool,
    pub additions: usize,
    pub modifications: usize,
    pub deletions: usize,
    pub unchanged: usize,
    pub changes: Vec<FileChange>,
    pub changes_truncated: bool,
}

impl SyncPlan {
    pub fn total_changes(&self) -> usize {
        self.additions + self.modifications + self.deletions
    }

    pub fn is_noop(&self) -> bool {
        self.total_changes() == 0 && !self.creates_branch
    }
}

#[derive(Debug, Clone)]
pub struct PublishResult {
    pub commit_sha: String,
    pub commit_url: String,
    pub target: String,
    pub target_branch: String,
    pub created_branch: bool,
    pub additions: usize,
    pub modifications: usize,
    pub deletions: usize,
    pub unchanged: usize,
}

struct PlanData {
    creates_branch: bool,
    target_empty: bool,
    source_entries: Vec<TreeEntry>,
    target_tip: Option<String>,
    target_entries: HashMap<String, TreeEntry>,
    additions: usize,
    modifications: usize,
    deletions: usize,
    unchanged: usize,
    changes: Vec<FileChange>,
    changes_truncated: bool,
}

impl PlanData {
    fn total_changes(&self) -> usize {
        self.additions + self.modifications + self.deletions
    }
}

fn is_content(entry: &TreeEntry) -> bool {
    entry.kind == "blob" || entry.kind == "commit"
}

fn same_entry(a: &TreeEntry, b: &TreeEntry) -> bool {
    a.mode == b.mode && a.kind == b.kind && a.sha == b.sha
}

fn validate_request(req: &SyncRequest) -> Result<(), ApiError> {
    if req.source.trim().is_empty() || req.target.trim().is_empty() {
        return Err(ApiError::other("Kaynak ve hedef repo seçilmeli."));
    }
    if req.source == req.target {
        return Err(ApiError::other("Kaynak ve hedef repo aynı olamaz."));
    }
    if req.source_branch.trim().is_empty() || req.target_branch.trim().is_empty() {
        return Err(ApiError::other("Kaynak ve hedef dal adları boş olamaz."));
    }
    Ok(())
}

/// Validates a branch name before it is placed into a ref. GitHub performs the final check.
fn validate_branch_name(branch: &str) -> Result<(), ApiError> {
    let invalid = branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
        || branch
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c));
    if invalid || branch == "@" {
        return Err(ApiError::other(format!(
            "Geçersiz dal adı: '{branch}'. Boşluk, '..', '~', '^', ':' veya '?' kullanma."
        )));
    }
    Ok(())
}

fn load_entries(
    client: &GitHubClient,
    full_name: &str,
    tree_sha: &str,
    role: &str,
) -> Result<(Vec<TreeEntry>, HashMap<String, TreeEntry>), ApiError> {
    let listing: TreeListing = client.get_tree_recursive(full_name, tree_sha)?;
    if listing.truncated {
        return Err(ApiError::other(format!(
            "{role} repo ({full_name}) çok büyük: GitHub ağaç listesini eksik döndürdü. \
             Eksik kopya oluşmaması için senkronizasyon durduruldu."
        )));
    }
    let entries: Vec<TreeEntry> = listing
        .tree
        .into_iter()
        .filter(is_content)
        .collect();
    let map = entries
        .iter()
        .cloned()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    Ok((entries, map))
}

fn build_plan(client: &GitHubClient, req: &SyncRequest) -> Result<PlanData, ApiError> {
    validate_request(req)?;
    let source_branch = req.source_branch.trim();
    let target_branch = req.target_branch.trim();
    validate_branch_name(target_branch)?;

    // Source tip.
    let source_ref = client
        .get_branch_ref(&req.source, source_branch)?
        .ok_or_else(|| {
            ApiError::other(format!(
                "Kaynak dal bulunamadı: {}/{}",
                req.source, source_branch
            ))
        })?;
    let source_tree_sha = client.get_commit_tree(&req.source, &source_ref.sha)?;

    // Target tip. If the requested target branch does not exist yet, base the new branch on
    // the target's default branch so the new commit keeps a sensible parent.
    let mut creates_branch = false;
    let mut target_head: Option<String> = None;
    if let Some(existing) = client.get_branch_ref(&req.target, target_branch)? {
        target_head = Some(existing.sha);
    } else {
        creates_branch = true;
        // A fresh repository has no branches at all. The requested branch is still "new".
        let default_branch = client
            .get_repo(&req.target)
            .map(|repo| repo.default_branch)
            .unwrap_or_else(|_| "main".to_string());
        if default_branch != target_branch {
            if let Some(base) = client.get_branch_ref(&req.target, &default_branch)? {
                target_head = Some(base.sha);
            }
        }
    }

    let (source_entries, _) = load_entries(client, &req.source, &source_tree_sha, "Kaynak")?;

    let target_entries = match &target_head {
        Some(sha) => {
            let tree_sha = client.get_commit_tree(&req.target, sha)?;
            let (_, map) = load_entries(client, &req.target, &tree_sha, "Hedef")?;
            map
        }
        None => HashMap::new(),
    };

    let mut additions = 0usize;
    let mut modifications = 0usize;
    let mut deletions = 0usize;
    let mut unchanged = 0usize;
    let mut changes = Vec::new();
    let mut changes_truncated = false;

    let mut push_change = |path: &str, kind: ChangeKind, changes: &mut Vec<FileChange>| {
        if changes.len() < LIST_LIMIT {
            changes.push(FileChange {
                path: path.to_string(),
                kind,
            });
        } else {
            changes_truncated = true;
        }
    };

    for entry in &source_entries {
        match target_entries.get(&entry.path) {
            None => {
                additions += 1;
                push_change(&entry.path, ChangeKind::Added, &mut changes);
            }
            Some(old) if same_entry(entry, old) => {
                unchanged += 1;
            }
            Some(_) => {
                modifications += 1;
                push_change(&entry.path, ChangeKind::Modified, &mut changes);
            }
        }
    }

    let mut deleted_paths: Vec<&String> = target_entries
        .keys()
        .filter(|path| !source_entries.iter().any(|entry| &entry.path == *path))
        .collect();
    deleted_paths.sort();
    for path in deleted_paths {
        deletions += 1;
        push_change(path, ChangeKind::Deleted, &mut changes);
    }

    Ok(PlanData {
        creates_branch,
        target_empty: target_head.is_none(),
        source_entries,
        target_tip: target_head,
        target_entries,
        additions,
        modifications,
        deletions,
        unchanged,
        changes,
        changes_truncated,
    })
}

fn plan_summary(req: &SyncRequest, data: &PlanData) -> SyncPlan {
    SyncPlan {
        source: req.source.clone(),
        target: req.target.clone(),
        source_branch: req.source_branch.trim().to_string(),
        target_branch: req.target_branch.trim().to_string(),
        creates_branch: data.creates_branch,
        target_empty: data.target_empty,
        additions: data.additions,
        modifications: data.modifications,
        deletions: data.deletions,
        unchanged: data.unchanged,
        changes: data.changes.clone(),
        changes_truncated: data.changes_truncated,
    }
}

/// Reads both repositories and reports what a publish would change. Makes no writes.
pub fn preview(client: &GitHubClient, req: &SyncRequest) -> Result<SyncPlan, ApiError> {
    let data = build_plan(client, req)?;
    Ok(plan_summary(req, &data))
}

/// Copies every file of the source branch into the target branch as one new commit.
pub fn publish(
    client: &GitHubClient,
    req: &SyncRequest,
    title: &str,
    description: &str,
    progress: &dyn Fn(String),
) -> Result<PublishResult, ApiError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(ApiError::other("Commit başlığı boş olamaz."));
    }
    progress("Kaynak ve hedef repolar okunuyor...".to_string());
    let data = build_plan(client, req)?;

    if data.total_changes() == 0 && !data.creates_branch {
        return Err(ApiError::other(
            "Kaynak ve hedef zaten aynı. Oluşturulacak bir değişiklik yok.",
        ));
    }

    let target_branch = req.target_branch.trim();
    let mut new_entries: Vec<NewTreeEntry> = Vec::with_capacity(data.source_entries.len());
    let mut new_sha_by_path: HashMap<String, String> = HashMap::new();
    let mut to_copy: Vec<&TreeEntry> = Vec::new();

    for entry in &data.source_entries {
        if entry.kind == "commit" {
            // Git submodule: a gitlink entry only stores the referenced commit SHA.
            new_sha_by_path.insert(entry.path.clone(), entry.sha.clone());
            continue;
        }
        match data.target_entries.get(&entry.path) {
            Some(old) if same_entry(entry, old) => {
                // Same path, same mode and same blob SHA: the blob already exists in the target.
                new_sha_by_path.insert(entry.path.clone(), old.sha.clone());
            }
            _ => to_copy.push(entry),
        }
    }

    let copy_total = to_copy.len();
    for (index, entry) in to_copy.iter().enumerate() {
        progress(format!(
            "Dosyalar aktarılıyor ({}/{}): {}",
            index + 1,
            copy_total,
            entry.path
        ));
        let bytes = client
            .get_blob_bytes(&req.source, &entry.sha, MAX_BLOB_BYTES)
            .map_err(|err| {
                ApiError::other(format!("'{}' kaynaktan okunamadı: {}", entry.path, err))
            })?;
        let blob_sha = client.create_blob(&req.target, &bytes).map_err(|err| {
            ApiError::other(format!("'{}' hedefe yüklenemedi: {}", entry.path, err))
        })?;
        new_sha_by_path.insert(entry.path.clone(), blob_sha);
    }

    // Deterministic entry order keeps the resulting tree stable and easier to inspect.
    let mut ordered_entries: Vec<&TreeEntry> = data.source_entries.iter().collect();
    ordered_entries.sort_by(|a, b| a.path.cmp(&b.path));
    for entry in ordered_entries {
        let Some(sha) = new_sha_by_path.get(&entry.path) else {
            continue;
        };
        new_entries.push(NewTreeEntry {
            path: entry.path.clone(),
            mode: entry.mode.clone(),
            kind: entry.kind.clone(),
            sha: sha.clone(),
        });
    }

    progress("Yeni Git ağacı oluşturuluyor...".to_string());
    let tree_sha = client.create_tree(&req.target, &new_entries)?;

    let mut message = title.to_string();
    let description = description.trim();
    if !description.is_empty() {
        message.push_str("\n\n");
        message.push_str(description);
    }
    let parents: Vec<String> = data.target_tip.iter().cloned().collect();

    progress("Commit oluşturuluyor...".to_string());
    let commit: CreatedCommit =
        client.create_commit(&req.target, &message, &tree_sha, &parents)?;

    progress(if data.creates_branch {
        "Hedef dal oluşturuluyor..."
    } else {
        "Hedef dal güncelleniyor..."
    }
    .to_string());
    if data.creates_branch {
        client.create_branch_ref(&req.target, target_branch, &commit.sha)?;
    } else {
        client.update_branch_ref(&req.target, target_branch, &commit.sha)?;
    }

    let commit_url = commit
        .html_url
        .unwrap_or_else(|| format!("https://github.com/{}/commit/{}", req.target, commit.sha));

    progress("Tamamlandı.".to_string());
    Ok(PublishResult {
        commit_sha: commit.sha,
        commit_url,
        target: req.target.clone(),
        target_branch: target_branch.to_string(),
        created_branch: data.creates_branch,
        additions: data.additions,
        modifications: data.modifications,
        deletions: data.deletions,
        unchanged: data.unchanged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, sha: &str) -> TreeEntry {
        TreeEntry {
            path: path.to_string(),
            mode: "100644".to_string(),
            kind: "blob".to_string(),
            sha: sha.to_string(),
        }
    }

    #[test]
    fn branch_validation() {
        assert!(validate_branch_name("main").is_ok());
        assert!(validate_branch_name("feature/yeni-ozellik").is_ok());
        assert!(validate_branch_name("").is_err());
        assert!(validate_branch_name("-bad").is_err());
        assert!(validate_branch_name("a..b").is_err());
        assert!(validate_branch_name("a b").is_err());
        assert!(validate_branch_name("bad~1").is_err());
        assert!(validate_branch_name("bad.lock").is_err());
    }

    #[test]
    fn tree_entries_compare_by_content_and_mode() {
        let a = entry("src/main.rs", "aaa");
        let b = entry("src/main.rs", "aaa");
        let mut c = entry("src/main.rs", "bbb");
        assert!(same_entry(&a, &b));
        assert!(!same_entry(&a, &c));
        c.sha = "aaa".to_string();
        c.mode = "100755".to_string();
        assert!(!same_entry(&a, &c));
    }
}
