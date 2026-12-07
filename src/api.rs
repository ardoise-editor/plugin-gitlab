//! The REST API of GitLab (v4): merge requests, their files and comments,
//! pipelines and tags.

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

/// The most pages of a list that are read (100 a page).
const MAX_PAGES: u32 = 10;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The token is missing, wrong or expired.
    Unauthorized,
    /// What GitLab answered, with its status.
    Server(u16, String),
    /// The server was not reached, or its answer not read.
    Network(String),
}

impl Error {
    /// It may go away by itself: the server or the network, not the token.
    pub fn passes(&self) -> bool {
        match self {
            Error::Unauthorized => false,
            Error::Server(status, _) => *status >= 500 || *status == 429,
            Error::Network(_) => true,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unauthorized => write!(f, "{}", t!("gl.err_token")),
            Error::Server(status, said) => write!(f, "GitLab {status}: {said}"),
            Error::Network(why) => write!(f, "{}", t!("gl.err_network", why = why.as_str())),
        }
    }
}

/// What GitLab may say as null: the author of a comment whose account was
/// deleted.
fn or_none<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: u64,
    pub username: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Pipeline {
    pub id: u64,
    pub status: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub sha: String,
    pub web_url: String,
    pub created_at: String,
}

impl Pipeline {
    /// It can still change by itself.
    pub fn running(&self) -> bool {
        moving(&self.status)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub stage: String,
    pub status: String,
    pub duration: Option<f64>,
    pub allow_failure: bool,
    pub web_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MergeRequest {
    pub iid: u64,
    pub title: String,
    pub description: Option<String>,
    /// `opened`, `closed`, `merged` or `locked`.
    pub state: String,
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    #[serde(deserialize_with = "or_none")]
    pub author: User,
    pub web_url: String,
    pub updated_at: String,
    /// The commit at the head of the source: a merge asks for this one.
    pub sha: Option<String>,
    pub has_conflicts: bool,
    /// Why it can or can't be merged (`mergeable`, `ci_must_pass`…).
    pub detailed_merge_status: Option<String>,
    pub user_notes_count: u64,
    pub head_pipeline: Option<Pipeline>,
    pub diff_refs: Option<SaidRefs>,
    /// How it was asked to be merged when it was made. `squash_on_merge` is
    /// what will be done, the rule of the project followed.
    pub squash: bool,
    pub squash_on_merge: Option<bool>,
    pub force_remove_source_branch: Option<bool>,
    pub should_remove_source_branch: Option<bool>,
    /// GitLab merges it by itself once it can be.
    pub merge_when_pipeline_succeeds: bool,
    pub reviewers: Vec<User>,
    pub labels: Vec<String>,
    /// Others when the source branch is of a fork.
    pub source_project_id: u64,
    pub target_project_id: u64,
    /// The commits of the target it does not have.
    pub diverged_commits_count: Option<u64>,
    pub rebase_in_progress: bool,
    /// Why the last merge or rebase failed.
    pub merge_error: Option<String>,
}

impl MergeRequest {
    /// The commits its diff is between, once GitLab has worked them out.
    pub fn refs(&self) -> Option<DiffRefs> {
        let said = self.diff_refs.clone()?;
        let base_sha = said.base_sha?;
        Some(DiffRefs {
            start_sha: said.start_sha.unwrap_or_else(|| base_sha.clone()),
            base_sha,
            head_sha: said.head_sha?,
        })
    }

    /// The source branch is of this project (not of a fork).
    pub fn same_repository(&self) -> bool {
        self.source_project_id == self.target_project_id
    }

    /// GitLab is working out whether it can be merged: it will say by itself.
    pub fn checking(&self) -> bool {
        self.state == "opened"
            && (self.rebase_in_progress
                || matches!(
                    self.detailed_merge_status.as_deref(),
                    Some("checking" | "unchecked" | "preparing" | "approvals_syncing")
                ))
    }

    /// It can't be merged now but may be by itself later: what GitLab can
    /// wait for before it merges.
    pub fn waits(&self) -> bool {
        self.head_pipeline.as_ref().is_some_and(Pipeline::running)
            || matches!(
                self.detailed_merge_status.as_deref(),
                Some(
                    "ci_still_running"
                        | "ci_must_pass"
                        | "not_approved"
                        | "requested_changes"
                        | "discussions_not_resolved"
                )
            )
    }

    /// How it is merged unless told otherwise.
    pub fn usual_merge(&self) -> MergeOptions {
        MergeOptions {
            squash: self.squash_on_merge.unwrap_or(self.squash),
            remove_source: self
                .should_remove_source_branch
                .or(self.force_remove_source_branch)
                .unwrap_or(false),
            when_pipeline_succeeds: false,
        }
    }
}

/// The commits as GitLab says them: none right after it was made.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SaidRefs {
    pub base_sha: Option<String>,
    pub start_sha: Option<String>,
    pub head_sha: Option<String>,
}

/// The commits the diff of a merge request is between.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiffRefs {
    pub base_sha: String,
    pub start_sha: String,
    pub head_sha: String,
}

/// Who approved a merge request.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Approvals {
    pub approvals_left: Option<u64>,
    pub user_has_approved: bool,
    pub user_can_approve: Option<bool>,
    pub approved_by: Vec<ApprovedBy>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ApprovedBy {
    pub user: User,
}

/// A job that starts another pipeline.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Bridge {
    pub id: u64,
    pub name: String,
    pub stage: String,
    pub status: String,
    pub downstream_pipeline: Option<Downstream>,
}

/// A pipeline or a job with this status can still change by itself.
fn moving(status: &str) -> bool {
    matches!(
        status,
        "created" | "waiting_for_resource" | "preparing" | "pending" | "running" | "canceling"
    )
}

impl Bridge {
    /// It, or the pipeline it started, can still change by itself.
    pub fn running(&self) -> bool {
        let child = self.downstream_pipeline.as_ref();
        moving(&self.status) || child.is_some_and(|p| moving(&p.status))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Downstream {
    pub id: u64,
    pub project_id: u64,
    pub status: String,
    pub web_url: String,
}

/// What a tag is published with.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Release {
    pub tag_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub released_at: Option<String>,
    pub assets: Assets,
    #[serde(rename = "_links")]
    pub links: Links,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Assets {
    pub links: Vec<Asset>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Links {
    #[serde(rename = "self")]
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Label {
    pub name: String,
}

/// A file of a merge request.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    /// The hunks, without the lines that name the file.
    pub diff: String,
    pub new_file: bool,
    pub renamed_file: bool,
    pub deleted_file: bool,
    /// The server left the diff out: it is too big.
    pub too_large: bool,
    pub collapsed: bool,
}

impl FileDiff {
    /// The folder it is in (empty: the top one).
    pub fn dir(&self) -> &str {
        self.new_path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }

    pub fn name(&self) -> &str {
        self.new_path
            .rsplit_once('/')
            .map_or(&self.new_path, |(_, name)| name)
    }

    /// The server gave no diff though there is one: it is made here from the
    /// two versions of the file.
    pub fn left_out(&self) -> bool {
        self.diff.is_empty() && (self.too_large || self.collapsed)
    }

    /// The diff as `git diff` writes it, which is what the editor draws.
    pub fn patch(&self) -> String {
        let (old, new) = (&self.old_path, &self.new_path);
        let mut out = format!("diff --git a/{old} b/{new}\n");
        if self.new_file {
            out.push_str("new file mode 100644\n");
        }
        if self.deleted_file {
            out.push_str("deleted file mode 100644\n");
        }
        if self.renamed_file {
            out.push_str(&format!("rename from {old}\nrename to {new}\n"));
        }
        if !self.diff.is_empty() {
            let from = if self.new_file {
                "/dev/null".to_string()
            } else {
                format!("a/{old}")
            };
            let to = if self.deleted_file {
                "/dev/null".to_string()
            } else {
                format!("b/{new}")
            };
            out.push_str(&format!("--- {from}\n+++ {to}\n{}", self.diff));
            if !self.diff.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Position {
    pub new_path: Option<String>,
    pub old_path: Option<String>,
    pub new_line: Option<u64>,
    pub old_line: Option<u64>,
    /// The head of the diff the lines are of.
    pub head_sha: Option<String>,
}

impl Position {
    /// The lines are those of the diff as it is now.
    pub fn is_of(&self, request: &MergeRequest) -> bool {
        request
            .refs()
            .is_some_and(|refs| self.head_sha.as_ref() == Some(&refs.head_sha))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Note {
    pub id: u64,
    pub body: String,
    #[serde(deserialize_with = "or_none")]
    pub author: User,
    pub created_at: String,
    /// Said by GitLab itself ("added 1 commit").
    pub system: bool,
    pub resolvable: bool,
    pub resolved: bool,
    /// The line of the diff it is about, if any.
    pub position: Option<Position>,
}

/// A thread of comments.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Discussion {
    pub id: String,
    pub notes: Vec<Note>,
}

impl Discussion {
    /// What people said (not GitLab's own lines).
    pub fn said(&self) -> bool {
        self.notes.iter().any(|n| !n.system)
    }
    pub fn resolvable(&self) -> bool {
        self.notes.iter().any(|n| n.resolvable)
    }
    pub fn resolved(&self) -> bool {
        self.resolvable() && self.notes.iter().all(|n| !n.resolvable || n.resolved)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Commit {
    pub short_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Tag {
    pub name: String,
    pub message: Option<String>,
    pub protected: bool,
    #[serde(deserialize_with = "or_none")]
    pub commit: Commit,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Branch {
    pub name: String,
    pub default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProjectInfo {
    pub id: u64,
    pub default_branch: Option<String>,
    /// `never`, `always`, `default_on` or `default_off`.
    pub squash_option: Option<String>,
    pub remove_source_branch_after_merge: Option<bool>,
    /// The project this one is a fork of.
    pub forked_from_project: Option<Parent>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Parent {
    pub path_with_namespace: String,
}

/// A merge request to make.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewMergeRequest {
    /// The project the source branch is of (empty: the one on show).
    pub from: String,
    pub source: String,
    pub target: String,
    pub title: String,
    pub description: String,
    pub draft: bool,
    pub remove_source: bool,
    pub squash: bool,
    pub reviewers: Vec<User>,
    pub labels: Vec<String>,
}

/// What is changed in a merge request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edited {
    pub title: String,
    pub description: String,
    pub target: String,
    pub reviewers: Vec<User>,
    pub labels: Vec<String>,
}

/// Which merge requests are listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// `opened`, `merged`, `closed` or `all`.
    pub state: String,
    /// Only those made by, or to be read by, this user.
    pub author: Option<String>,
    pub reviewer: Option<String>,
    /// Words of the title or the description, or a number.
    pub search: String,
    /// How many pages of 100.
    pub pages: u32,
}

/// The line of a file a comment is about: its numbers in the two versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub old_path: String,
    pub new_path: String,
    pub old: Option<u64>,
    pub new: Option<u64>,
}

/// How a merge request is merged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeOptions {
    pub squash: bool,
    pub remove_source: bool,
    /// Merged by the server once the pipeline passes.
    pub when_pipeline_succeeds: bool,
}

/// `group/name` as one part of an address.
pub fn encode(part: &str) -> String {
    let mut out = String::new();
    for b in part.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What GitLab says went wrong, out of the ways it says it.
fn message_of(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return body.chars().take(300).collect();
    };
    fn flat(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            Value::Array(items) => items.iter().map(flat).collect::<Vec<_>>().join(", "),
            Value::Object(map) => map
                .iter()
                .map(|(k, v)| format!("{k}: {}", flat(v)))
                .collect::<Vec<_>>()
                .join("; "),
            other => other.to_string(),
        }
    }
    ["message", "error_description", "error"]
        .iter()
        .find_map(|k| value.get(k))
        .map_or_else(|| body.chars().take(300).collect(), flat)
}

/// The title of a merge request without what says it is a draft.
pub fn without_draft(title: &str) -> &str {
    let mut rest = title.trim();
    loop {
        let lower = rest.to_lowercase();
        let found = ["[draft]", "(draft)", "draft:", "draft -"]
            .iter()
            .find(|p| lower.starts_with(**p));
        match found.and_then(|p| rest.get(p.len()..)) {
            Some(after) => rest = after.trim_start(),
            None => return rest,
        }
    }
}

/// `builder` with the certificate authority and the proxy given.
fn network(
    mut builder: reqwest::ClientBuilder,
    ca: &str,
    proxy: &str,
) -> Result<reqwest::Client, Error> {
    let fail = |e: String| Error::Network(e);
    if !ca.is_empty() {
        let pem = std::fs::read(ca).map_err(|e| fail(format!("{ca}: {e}")))?;
        if !String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----") {
            return Err(fail(format!("{ca}: not a PEM certificate")));
        }
        let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| fail(format!("{ca}: {e}")))?;
        builder = builder.add_root_certificate(cert);
    }
    if !proxy.is_empty() {
        let proxy = reqwest::Proxy::all(proxy).map_err(|e| fail(format!("{proxy}: {e}")))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| fail(e.to_string()))
}

/// The API of one project, with the token of its server.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    /// `https://host/api/v4`.
    base: String,
    token: String,
    project: String,
}

impl Client {
    /// `server`: the address of the web interface (`https://gitlab.com`). Only
    /// `https` carries a token, but to this machine itself.
    pub fn new(server: &str, project: &str, token: &str) -> Result<Client, Error> {
        Client::with_network(server, project, token, "", "")
    }

    /// The same, with a certificate authority (the path of a PEM file) and a
    /// proxy for a server of a company (empty: none).
    pub fn with_network(
        server: &str,
        project: &str,
        token: &str,
        ca: &str,
        proxy: &str,
    ) -> Result<Client, Error> {
        let server = server.trim_end_matches('/');
        let local = ["http://localhost", "http://127.0.0.1"].iter().any(|l| {
            server
                .strip_prefix(l)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
        });
        if !server.starts_with("https://") && !local {
            return Err(Error::Network(t!("gl.err_https").to_string()));
        }
        let builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent("ardoise-gitlab")
            // An answer that sends elsewhere is not followed: the token
            // would go with it.
            .redirect(reqwest::redirect::Policy::none());
        let http = network(builder, ca, proxy)?;
        Ok(Client {
            http,
            base: format!("{server}/api/v4"),
            token: token.trim().to_string(),
            project: encode(project),
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(String, Option<u32>), Error> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|e| {
            // The address, which a message could repeat, holds no secret.
            Error::Network(e.without_url().to_string())
        })?;
        let status = response.status();
        let next = response
            .headers()
            .get("x-next-page")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(e.without_url().to_string()))?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::Server(status.as_u16(), message_of(&text)));
        }
        Ok((text, next))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, Error> {
        let (text, _) = self.send(method, path, body).await?;
        serde_json::from_str(&text).map_err(|e| Error::Network(e.to_string()))
    }

    /// A call whose answer is not needed.
    async fn act(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), Error> {
        self.send(method, path, body).await.map(|_| ())
    }

    /// Every page of a list. `path` already has a `?`.
    async fn list<T: DeserializeOwned>(&self, path: &str, pages: u32) -> Result<Vec<T>, Error> {
        self.list_more(path, pages).await.map(|(all, _)| all)
    }

    /// The same, and whether there are more after those pages.
    async fn list_more<T: DeserializeOwned>(
        &self,
        path: &str,
        pages: u32,
    ) -> Result<(Vec<T>, bool), Error> {
        let mut all = Vec::new();
        let mut page = 1;
        for _ in 0..pages {
            let (text, next) = self
                .send(
                    Method::GET,
                    &format!("{path}&per_page=100&page={page}"),
                    None,
                )
                .await?;
            let mut found: Vec<T> =
                serde_json::from_str(&text).map_err(|e| Error::Network(e.to_string()))?;
            all.append(&mut found);
            match next {
                Some(next) => page = next,
                None => return Ok((all, false)),
            }
        }
        Ok((all, true))
    }

    /// The same server, another of its projects.
    pub fn of(&self, project: &str) -> Client {
        Client {
            project: encode(project),
            ..self.clone()
        }
    }

    fn mr(&self, iid: u64) -> String {
        format!("/projects/{}/merge_requests/{iid}", self.project)
    }

    fn at(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }

    pub async fn me(&self) -> Result<User, Error> {
        self.call(Method::GET, "/user", None).await
    }

    pub async fn project(&self) -> Result<ProjectInfo, Error> {
        self.call(Method::GET, &self.at(""), None).await
    }

    pub async fn branches(&self) -> Result<Vec<Branch>, Error> {
        self.list(&self.at("/repository/branches?"), MAX_PAGES)
            .await
    }

    // ─── Merge requests ─────────────────────────────────────────────────

    /// Those wanted, latest changed first, and whether there are more.
    pub async fn merge_requests(
        &self,
        wanted: &Wanted,
    ) -> Result<(Vec<MergeRequest>, bool), Error> {
        let mut path = self.at(&format!(
            "/merge_requests?state={}&order_by=updated_at",
            encode(&wanted.state)
        ));
        for (key, value) in [
            ("author_username", &wanted.author),
            ("reviewer_username", &wanted.reviewer),
        ] {
            if let Some(value) = value {
                path.push_str(&format!("&{key}={}", encode(value)));
            }
        }
        let search = wanted.search.trim();
        match search.trim_start_matches('!').parse::<u64>() {
            Ok(number) => path.push_str(&format!("&iids[]={number}")),
            Err(_) if search.is_empty() => {}
            Err(_) => path.push_str(&format!("&search={}", encode(search))),
        }
        self.list_more(&path, wanted.pages.max(1)).await
    }

    pub async fn merge_request(&self, iid: u64) -> Result<MergeRequest, Error> {
        let path = format!(
            "{}?include_diverged_commits_count=true&include_rebase_in_progress=true",
            self.mr(iid)
        );
        self.call(Method::GET, &path, None).await
    }

    pub async fn create(&self, new: &NewMergeRequest) -> Result<MergeRequest, Error> {
        let title = if new.draft {
            format!("Draft: {}", without_draft(&new.title))
        } else {
            new.title.trim().to_string()
        };
        let mut body = json!({
            "source_branch": new.source.trim(),
            "target_branch": new.target.trim(),
            "title": title,
            "description": new.description,
            "remove_source_branch": new.remove_source,
            "squash": new.squash,
            "reviewer_ids": new.reviewers.iter().map(|u| u.id).collect::<Vec<_>>(),
            "labels": new.labels.join(","),
        });
        // From a fork: asked of it, with the project it goes to.
        let asked = if new.from.is_empty() {
            self.clone()
        } else {
            body["target_project_id"] = json!(self.project().await?.id);
            self.of(&new.from)
        };
        asked
            .call(Method::POST, &asked.at("/merge_requests"), Some(body))
            .await
    }

    async fn update(&self, iid: u64, body: Value) -> Result<(), Error> {
        self.act(Method::PUT, &self.mr(iid), Some(body)).await
    }

    pub async fn edit(&self, iid: u64, to: &Edited) -> Result<(), Error> {
        let mut reviewers: Vec<u64> = to.reviewers.iter().map(|u| u.id).collect();
        // Nobody is said by a zero: an empty list changes nothing.
        if reviewers.is_empty() {
            reviewers.push(0);
        }
        let body = json!({
            "title": to.title.trim(),
            "description": to.description,
            "target_branch": to.target,
            "reviewer_ids": reviewers,
            "labels": to.labels.join(","),
        });
        self.update(iid, body).await
    }

    /// A draft is a title that says so.
    pub async fn set_draft(&self, iid: u64, title: &str, draft: bool) -> Result<(), Error> {
        let title = without_draft(title);
        let title = if draft {
            format!("Draft: {title}")
        } else {
            title.to_string()
        };
        self.update(iid, json!({ "title": title })).await
    }

    /// Puts its commits on top of the target, in the background.
    pub async fn rebase(&self, iid: u64) -> Result<(), Error> {
        self.act(Method::PUT, &format!("{}/rebase", self.mr(iid)), None)
            .await
    }

    pub async fn approvals(&self, iid: u64) -> Result<Approvals, Error> {
        self.call(Method::GET, &format!("{}/approvals", self.mr(iid)), None)
            .await
    }

    /// Who can be asked to read a merge request.
    pub async fn people(&self) -> Result<Vec<User>, Error> {
        self.list(&self.at("/users?"), 3).await
    }

    pub async fn labels(&self) -> Result<Vec<String>, Error> {
        let found: Vec<Label> = self.list(&self.at("/labels?"), 3).await?;
        Ok(found.into_iter().map(|l| l.name).collect())
    }

    /// Removes a merge request for good (GitLab lets only owners and
    /// administrators: the others close it).
    pub async fn delete(&self, iid: u64) -> Result<(), Error> {
        self.act(Method::DELETE, &self.mr(iid), None).await
    }

    pub async fn set_open(&self, iid: u64, open: bool) -> Result<(), Error> {
        let event = if open { "reopen" } else { "close" };
        self.act(
            Method::PUT,
            &self.mr(iid),
            Some(json!({"state_event": event})),
        )
        .await
    }

    /// Merges. `sha`: the head that was looked at; GitLab refuses if the
    /// branch moved since, so nothing unseen is merged. `squash`: what the
    /// merge request says now; the merge alone can't take it back.
    pub async fn merge(
        &self,
        iid: u64,
        sha: &str,
        how: &MergeOptions,
        squash: bool,
    ) -> Result<(), Error> {
        if squash && !how.squash {
            self.update(iid, json!({ "squash": false })).await?;
        }
        let mut body = json!({
            "sha": sha,
            "squash": how.squash,
            "should_remove_source_branch": how.remove_source,
        });
        if how.when_pipeline_succeeds {
            // The second is the name of the first since GitLab 17.11.
            body["merge_when_pipeline_succeeds"] = json!(true);
            body["auto_merge"] = json!(true);
        }
        self.act(Method::PUT, &format!("{}/merge", self.mr(iid)), Some(body))
            .await
    }

    /// It is not merged by itself any more.
    pub async fn cancel_auto_merge(&self, iid: u64) -> Result<(), Error> {
        let path = format!("{}/cancel_merge_when_pipeline_succeeds", self.mr(iid));
        self.act(Method::POST, &path, None).await
    }

    pub async fn approve(&self, iid: u64, sha: &str) -> Result<(), Error> {
        self.act(
            Method::POST,
            &format!("{}/approve", self.mr(iid)),
            Some(json!({ "sha": sha })),
        )
        .await
    }

    pub async fn unapprove(&self, iid: u64) -> Result<(), Error> {
        self.act(Method::POST, &format!("{}/unapprove", self.mr(iid)), None)
            .await
    }

    pub async fn diffs(&self, iid: u64) -> Result<Vec<FileDiff>, Error> {
        self.list(&format!("{}/diffs?", self.mr(iid)), MAX_PAGES)
            .await
    }

    /// The text of a file at a commit.
    pub async fn file(&self, path: &str, sha: &str) -> Result<String, Error> {
        let path = self.at(&format!(
            "/repository/files/{}/raw?ref={}",
            encode(path),
            encode(sha)
        ));
        self.send(Method::GET, &path, None)
            .await
            .map(|(text, _)| text)
    }

    pub async fn discussions(&self, iid: u64) -> Result<Vec<Discussion>, Error> {
        self.list(&format!("{}/discussions?", self.mr(iid)), MAX_PAGES)
            .await
    }

    /// A new thread on the merge request.
    pub async fn comment(&self, iid: u64, body: &str) -> Result<(), Error> {
        self.act(
            Method::POST,
            &format!("{}/discussions", self.mr(iid)),
            Some(json!({ "body": body })),
        )
        .await
    }

    /// A new thread on a line of the diff.
    pub async fn comment_line(
        &self,
        iid: u64,
        refs: &DiffRefs,
        line: &Line,
        body: &str,
    ) -> Result<(), Error> {
        let mut position = json!({
            "position_type": "text",
            "base_sha": refs.base_sha,
            "start_sha": refs.start_sha,
            "head_sha": refs.head_sha,
            "old_path": line.old_path,
            "new_path": line.new_path,
        });
        // Both for a line that did not change.
        for (key, number) in [("old_line", line.old), ("new_line", line.new)] {
            if let Some(number) = number {
                position[key] = json!(number);
            }
        }
        self.act(
            Method::POST,
            &format!("{}/discussions", self.mr(iid)),
            Some(json!({ "body": body, "position": position })),
        )
        .await
    }

    pub async fn reply(&self, iid: u64, discussion: &str, body: &str) -> Result<(), Error> {
        let path = format!("{}/discussions/{}/notes", self.mr(iid), encode(discussion));
        self.act(Method::POST, &path, Some(json!({ "body": body })))
            .await
    }

    pub async fn resolve(&self, iid: u64, discussion: &str, resolved: bool) -> Result<(), Error> {
        let path = format!(
            "{}/discussions/{}?resolved={resolved}",
            self.mr(iid),
            encode(discussion)
        );
        self.act(Method::PUT, &path, None).await
    }

    pub async fn mr_pipelines(&self, iid: u64) -> Result<Vec<Pipeline>, Error> {
        self.list(&format!("{}/pipelines?", self.mr(iid)), 1).await
    }

    // ─── Pipelines ──────────────────────────────────────────────────────

    /// The latest pipelines, and whether there are more.
    pub async fn pipelines(&self, pages: u32) -> Result<(Vec<Pipeline>, bool), Error> {
        self.list_more(&self.at("/pipelines?order_by=id"), pages.max(1))
            .await
    }

    pub async fn pipeline(&self, id: u64) -> Result<Pipeline, Error> {
        self.call(Method::GET, &self.at(&format!("/pipelines/{id}")), None)
            .await
    }

    pub async fn jobs(&self, pipeline: u64) -> Result<Vec<Job>, Error> {
        self.list(&self.at(&format!("/pipelines/{pipeline}/jobs?")), MAX_PAGES)
            .await
    }

    /// The jobs that start other pipelines.
    pub async fn bridges(&self, pipeline: u64) -> Result<Vec<Bridge>, Error> {
        self.list(
            &self.at(&format!("/pipelines/{pipeline}/bridges?")),
            MAX_PAGES,
        )
        .await
    }

    /// Runs a new pipeline on a branch or a tag, with variables and, for a
    /// configuration that has some (`spec:inputs`), inputs.
    pub async fn run_pipeline(
        &self,
        reference: &str,
        variables: &[(String, String)],
        inputs: &[(String, String)],
    ) -> Result<(), Error> {
        let mut body = json!({ "ref": reference.trim() });
        if !variables.is_empty() {
            body["variables"] = variables
                .iter()
                .map(|(key, value)| json!({"key": key, "value": value}))
                .collect();
        }
        for (key, value) in inputs {
            // A number, a yes or a list is sent as one.
            body["inputs"][key.as_str()] = serde_json::from_str::<Value>(value)
                .ok()
                .filter(|v| !v.is_null() && !v.is_string())
                .unwrap_or_else(|| json!(value));
        }
        self.act(Method::POST, &self.at("/pipeline"), Some(body))
            .await
    }

    /// `retry` (the jobs that failed) or `cancel`.
    pub async fn pipeline_action(&self, pipeline: u64, action: &str) -> Result<(), Error> {
        let path = self.at(&format!("/pipelines/{pipeline}/{}", encode(action)));
        self.act(Method::POST, &path, None).await
    }

    pub async fn delete_pipeline(&self, pipeline: u64) -> Result<(), Error> {
        self.act(
            Method::DELETE,
            &self.at(&format!("/pipelines/{pipeline}")),
            None,
        )
        .await
    }

    /// `retry`, `cancel` or `play` (a manual job).
    pub async fn job_action(&self, job: u64, action: &str) -> Result<(), Error> {
        let path = self.at(&format!("/jobs/{job}/{}", encode(action)));
        self.act(Method::POST, &path, None).await
    }

    /// What a job wrote.
    pub async fn job_log(&self, job: u64) -> Result<String, Error> {
        let path = self.at(&format!("/jobs/{job}/trace"));
        self.send(Method::GET, &path, None)
            .await
            .map(|(text, _)| text)
    }

    // ─── Tags ───────────────────────────────────────────────────────────

    /// The latest tags, and whether there are more.
    pub async fn tags(&self, pages: u32) -> Result<(Vec<Tag>, bool), Error> {
        let path = self.at("/repository/tags?order_by=updated");
        self.list_more(&path, pages.max(1)).await
    }

    pub async fn releases(&self) -> Result<Vec<Release>, Error> {
        self.list(&self.at("/releases?"), MAX_PAGES).await
    }

    /// Publishes a tag, or (`known`) changes what it was published with.
    pub async fn release(
        &self,
        tag: &str,
        name: &str,
        notes: &str,
        known: bool,
    ) -> Result<(), Error> {
        let mut body = json!({"name": name.trim(), "description": notes});
        if known {
            let path = self.at(&format!("/releases/{}", encode(tag)));
            return self.act(Method::PUT, &path, Some(body)).await;
        }
        body["tag_name"] = json!(tag);
        self.act(Method::POST, &self.at("/releases"), Some(body))
            .await
    }

    /// The tag stays.
    pub async fn delete_release(&self, tag: &str) -> Result<(), Error> {
        let path = self.at(&format!("/releases/{}", encode(tag)));
        self.act(Method::DELETE, &path, None).await
    }

    /// A tag at `reference`; with a message it is annotated.
    pub async fn create_tag(
        &self,
        name: &str,
        reference: &str,
        message: &str,
    ) -> Result<(), Error> {
        let mut body = json!({"tag_name": name.trim(), "ref": reference.trim()});
        if !message.trim().is_empty() {
            body["message"] = json!(message.trim());
        }
        self.act(Method::POST, &self.at("/repository/tags"), Some(body))
            .await
    }

    pub async fn delete_tag(&self, name: &str) -> Result<(), Error> {
        let path = self.at(&format!("/repository/tags/{}", encode(name)));
        self.act(Method::DELETE, &path, None).await
    }
}

#[cfg(test)]
pub mod mock {
    //! A server of a few lines that answers what a test tells it to, and
    //! keeps what it was asked.

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone)]
    pub struct Asked {
        /// `GET /api/v4/user`
        pub line: String,
        pub authorization: String,
        pub body: String,
    }

    pub struct Server {
        pub address: String,
        pub asked: Arc<Mutex<Vec<Asked>>>,
    }

    /// `answers`: for each request in turn, the status, more headers and the
    /// body.
    pub fn serve(answers: Vec<(u16, &'static str, &'static str)>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for (status, headers, body) in answers {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let (mut authorization, mut length) = (String::new(), 0);
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    let (name, value) = header.split_once(':').unwrap();
                    match name.to_lowercase().as_str() {
                        "authorization" => authorization = value.trim().to_string(),
                        "content-length" => length = value.trim().parse().unwrap(),
                        _ => {}
                    }
                }
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                seen.lock().unwrap().push(Asked {
                    line: line.trim_end().trim_end_matches(" HTTP/1.1").to_string(),
                    authorization,
                    body: String::from_utf8(sent).unwrap(),
                });
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                    body.len()
                );
            }
        });
        Server { address, asked }
    }

    impl Server {
        pub fn lines(&self) -> Vec<String> {
            self.asked
                .lock()
                .unwrap()
                .iter()
                .map(|a| a.line.clone())
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn block<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn client(server: &mock::Server) -> Client {
        Client::new(&server.address, "group/sub/app", " tok ").unwrap()
    }

    #[test]
    fn a_token_travels_only_over_https_or_to_this_machine() {
        assert!(Client::new("https://gitlab.com", "a/b", "t").is_ok());
        assert!(Client::new("http://127.0.0.1:80", "a/b", "t").is_ok());
        for bad in [
            "http://gitlab.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "ftp://x",
        ] {
            assert!(Client::new(bad, "a/b", "t").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_redirect_is_not_followed_with_the_token() {
        let other = mock::serve(vec![(200, "", "{}")]);
        let location: &'static str =
            Box::leak(format!("Location: {}/api/v4/user\r\n", other.address).into_boxed_str());
        let server = mock::serve(vec![(302, location, "")]);
        assert!(block(client(&server).me()).is_err());
        assert!(other.lines().is_empty());
    }

    #[test]
    fn merge_requests_are_listed_by_pages_as_wanted() {
        let server = mock::serve(vec![
            (
                200,
                "x-next-page: 2\r\n",
                r#"[{"iid": 1, "title": "one", "state": "opened"}]"#,
            ),
            (
                200,
                "x-next-page: \r\n",
                r#"[{"iid": 2, "title": "two", "head_pipeline": null}]"#,
            ),
        ]);
        let wanted = Wanted {
            state: "opened".into(),
            pages: 1,
            ..Wanted::default()
        };
        let (found, more) = block(client(&server).merge_requests(&wanted)).unwrap();
        assert_eq!(found.len(), 1);
        assert!(more, "there is another page");
        let wanted = Wanted {
            author: Some("ada".into()),
            search: " two words ".into(),
            ..wanted
        };
        let (second, more) = block(client(&server).merge_requests(&wanted)).unwrap();
        assert!(!more);
        let found = [found, second].concat();
        assert_eq!(found.iter().map(|m| m.iid).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(
            server.lines(),
            [
                "GET /api/v4/projects/group%2Fsub%2Fapp/merge_requests?state=opened&order_by=updated_at&per_page=100&page=1",
                "GET /api/v4/projects/group%2Fsub%2Fapp/merge_requests?state=opened&order_by=updated_at&author_username=ada&search=two%20words&per_page=100&page=1",
            ]
        );
        assert_eq!(server.asked.lock().unwrap()[0].authorization, "Bearer tok");
    }

    #[test]
    fn a_merge_request_is_made_merged_and_deleted() {
        let server = mock::serve(vec![
            (201, "", r#"{"iid": 7, "title": "Draft: t"}"#),
            (200, "", "{}"),
            (200, "", "{}"),
            (200, "", "{}"),
            (204, "", ""),
        ]);
        let api = client(&server);
        let new = NewMergeRequest {
            source: "topic".into(),
            target: "main".into(),
            title: " t ".into(),
            draft: true,
            remove_source: true,
            ..Default::default()
        };
        assert_eq!(block(api.create(&new)).unwrap().iid, 7);
        let how = MergeOptions {
            squash: true,
            ..Default::default()
        };
        block(api.merge(7, "abc", &how, true)).unwrap();
        // It says to squash and the user does not want to: taken back first.
        block(api.merge(7, "abc", &MergeOptions::default(), true)).unwrap();
        block(api.delete(7)).unwrap();
        let asked = server.asked.lock().unwrap().clone();
        let made: Value = serde_json::from_str(&asked[0].body).unwrap();
        assert_eq!(made["title"], "Draft: t");
        assert_eq!(made["source_branch"], "topic");
        assert_eq!(made["remove_source_branch"], true);
        assert!(asked[1].line.ends_with("/merge_requests/7/merge"));
        let merged: Value = serde_json::from_str(&asked[1].body).unwrap();
        assert_eq!(merged["sha"], "abc", "only what was seen is merged");
        assert_eq!(merged["squash"], true);
        assert!(merged.get("merge_when_pipeline_succeeds").is_none());
        assert!(asked[2].line.starts_with("PUT ") && asked[2].line.ends_with("/merge_requests/7"));
        assert_eq!(asked[2].body, r#"{"squash":false}"#);
        assert!(asked[4].line.starts_with("DELETE "));
    }

    #[test]
    fn what_gitlab_refuses_is_said_in_its_words() {
        let server = mock::serve(vec![
            (401, "", r#"{"message": "401 Unauthorized"}"#),
            (
                409,
                "",
                r#"{"message": ["Another open merge request already exists"]}"#,
            ),
            (400, "", r#"{"message": {"base": ["no pipeline"]}}"#),
        ]);
        let api = client(&server);
        assert_eq!(block(api.me()), Err(Error::Unauthorized));
        assert_eq!(
            block(api.create(&NewMergeRequest::default())),
            Err(Error::Server(
                409,
                "Another open merge request already exists".into()
            ))
        );
        assert_eq!(
            block(api.run_pipeline("main", &[], &[])),
            Err(Error::Server(400, "base: no pipeline".into()))
        );
    }

    #[test]
    fn pipelines_jobs_comments_and_tags_ask_for_the_right_things() {
        let server = mock::serve(vec![
            (200, "", "{}"),
            (200, "", "{}"),
            (200, "", "$ cargo test\nok"),
            (201, "", "{}"),
            (201, "", "{}"),
            (200, "", "{}"),
            (201, "", "{}"),
            (204, "", ""),
        ]);
        let api = client(&server);
        block(api.pipeline_action(5, "retry")).unwrap();
        block(api.job_action(9, "play")).unwrap();
        assert_eq!(block(api.job_log(9)).unwrap(), "$ cargo test\nok");
        block(api.comment(3, "hello")).unwrap();
        block(api.reply(3, "d1", "yes")).unwrap();
        block(api.resolve(3, "d1", true)).unwrap();
        block(api.create_tag("v1.0", "main", "")).unwrap();
        block(api.delete_tag("release/1")).unwrap();
        let p = "/api/v4/projects/group%2Fsub%2Fapp";
        assert_eq!(
            server.lines(),
            [
                format!("POST {p}/pipelines/5/retry"),
                format!("POST {p}/jobs/9/play"),
                format!("GET {p}/jobs/9/trace"),
                format!("POST {p}/merge_requests/3/discussions"),
                format!("POST {p}/merge_requests/3/discussions/d1/notes"),
                format!("PUT {p}/merge_requests/3/discussions/d1?resolved=true"),
                format!("POST {p}/repository/tags"),
                format!("DELETE {p}/repository/tags/release%2F1"),
            ]
        );
    }

    #[test]
    fn a_line_is_commented_with_the_commits_and_the_sides_it_is_on() {
        let server = mock::serve(vec![(201, "", "{}")]);
        let refs = DiffRefs {
            base_sha: "b".into(),
            start_sha: "s".into(),
            head_sha: "h".into(),
        };
        let line = Line {
            old_path: "a".into(),
            new_path: "b".into(),
            old: None,
            new: Some(4),
        };
        block(client(&server).comment_line(3, &refs, &line, "why?")).unwrap();
        let sent: Value = serde_json::from_str(&server.asked.lock().unwrap()[0].body).unwrap();
        assert_eq!(
            sent["position"],
            json!({"position_type": "text", "base_sha": "b", "start_sha": "s", "head_sha": "h",
                   "old_path": "a", "new_path": "b", "new_line": 4})
        );
    }

    #[test]
    fn a_merge_request_is_changed_and_a_draft_is_its_title() {
        let server = mock::serve(vec![(200, "", "{}"); 3]);
        let api = client(&server);
        let to = Edited {
            title: " t ".into(),
            labels: vec!["a".into(), "b".into()],
            ..Edited::default()
        };
        block(api.edit(3, &to)).unwrap();
        block(api.set_draft(3, "[Draft] t", false)).unwrap();
        block(api.set_draft(3, "Draft: t", true)).unwrap();
        let sent: Vec<Value> = server
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|a| serde_json::from_str(&a.body).unwrap())
            .collect();
        assert_eq!(sent[0]["title"], "t");
        assert_eq!(sent[0]["labels"], "a,b");
        assert_eq!(sent[0]["reviewer_ids"], json!([0]), "nobody");
        assert_eq!(sent[1], json!({"title": "t"}));
        assert_eq!(sent[2], json!({"title": "Draft: t"}));
    }

    #[test]
    fn from_a_fork_the_merge_request_is_asked_of_it() {
        let server = mock::serve(vec![(200, "", r#"{"id": 42}"#), (201, "", "{}")]);
        let new = NewMergeRequest {
            from: "me/app".into(),
            source: "topic".into(),
            ..NewMergeRequest::default()
        };
        block(client(&server).create(&new)).unwrap();
        assert_eq!(
            server.lines(),
            [
                "GET /api/v4/projects/group%2Fsub%2Fapp",
                "POST /api/v4/projects/me%2Fapp/merge_requests"
            ]
        );
        let sent: Value = serde_json::from_str(&server.asked.lock().unwrap()[1].body).unwrap();
        assert_eq!(sent["target_project_id"], 42);
    }

    #[test]
    fn a_pipeline_is_run_with_variables_and_inputs_of_their_kind() {
        let server = mock::serve(vec![(201, "", "{}")]);
        let one = |a: &str, b: &str| (a.to_string(), b.to_string());
        block(client(&server).run_pipeline(
            "main",
            &[one("ENV", "prod")],
            &[one("count", "3"), one("name", "x y"), one("fast", "true")],
        ))
        .unwrap();
        let sent: Value = serde_json::from_str(&server.asked.lock().unwrap()[0].body).unwrap();
        assert_eq!(
            sent,
            json!({"ref": "main", "variables": [{"key": "ENV", "value": "prod"}],
                   "inputs": {"count": 3, "name": "x y", "fast": true}})
        );
    }

    #[test]
    fn a_release_is_made_changed_and_deleted() {
        let server = mock::serve(vec![(200, "", "{}"); 3]);
        let api = client(&server);
        block(api.release("v/1", "One", "notes", false)).unwrap();
        block(api.release("v/1", "One", "notes", true)).unwrap();
        block(api.delete_release("v/1")).unwrap();
        let p = "/api/v4/projects/group%2Fsub%2Fapp/releases";
        assert_eq!(
            server.lines(),
            [
                format!("POST {p}"),
                format!("PUT {p}/v%2F1"),
                format!("DELETE {p}/v%2F1")
            ]
        );
    }

    #[test]
    fn the_author_of_an_account_deleted_is_nobody() {
        let m: MergeRequest = serde_json::from_value(json!({"iid": 1, "author": null})).unwrap();
        assert_eq!(m.author, User::default());
        let n: Note = serde_json::from_value(json!({"body": "x", "author": null})).unwrap();
        assert_eq!(n.author, User::default());
    }

    #[test]
    fn a_merge_request_just_made_has_no_commits_yet() {
        let m: MergeRequest = serde_json::from_value(
            json!({"iid": 1, "diff_refs": {"base_sha": null, "head_sha": null, "start_sha": null}}),
        )
        .unwrap();
        assert_eq!(m.refs(), None);
    }

    #[test]
    fn the_files_of_a_merge_request_are_written_as_patches() {
        let file = FileDiff {
            old_path: "a.rs".into(),
            new_path: "a.rs".into(),
            diff: "@@ -1 +1 @@\n-x\n+y\n".into(),
            ..Default::default()
        };
        assert_eq!(
            file.patch(),
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n"
        );
        let new = FileDiff {
            new_file: true,
            ..file.clone()
        };
        assert!(new.patch().contains("--- /dev/null\n+++ b/a.rs"));
        let moved = FileDiff {
            old_path: "old".into(),
            new_path: "new".into(),
            renamed_file: true,
            ..Default::default()
        };
        assert_eq!(
            moved.patch(),
            "diff --git a/old b/new\nrename from old\nrename to new\n"
        );
    }

    #[test]
    fn a_file_is_read_at_a_commit() {
        let server = mock::serve(vec![(200, "", "fn main() {}\n")]);
        let text = block(client(&server).file("src/(app)/a b.rs", "feed01")).unwrap();
        assert_eq!(text, "fn main() {}\n");
        assert_eq!(
            server.lines(),
            ["GET /api/v4/projects/group%2Fsub%2Fapp/repository/files/src%2F%28app%29%2Fa%20b.rs/raw?ref=feed01"]
        );
    }

    #[test]
    fn a_thread_is_resolved_when_all_that_can_be_is() {
        let note = |resolvable, resolved| Note {
            resolvable,
            resolved,
            ..Default::default()
        };
        let thread = |notes| Discussion {
            id: "d".into(),
            notes,
        };
        assert!(!thread(vec![note(false, false)]).resolved());
        assert!(!thread(vec![note(true, false)]).resolved());
        assert!(thread(vec![note(true, true), note(false, false)]).resolved());
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[test]
    fn a_missing_or_wrong_certificate_and_a_wrong_proxy_are_told_not_ignored() {
        let url = "https://git.example.com";
        assert!(Client::with_network(url, "a/b", "t", "", "").is_ok());
        assert!(Client::with_network(url, "a/b", "t", "/no/such.pem", "").is_err());
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.pem");
        std::fs::write(&bad, "not a certificate").unwrap();
        assert!(Client::with_network(url, "a/b", "t", &bad.to_string_lossy(), "").is_err());
        assert!(Client::with_network(url, "a/b", "t", "", "http://proxy.example:3128").is_ok());
        assert!(Client::with_network(url, "a/b", "t", "", "::not a proxy::").is_err());
    }
}
