use std::collections::HashMap;

use serde_json::Value;

use super::{Client, Error, Result};
use crate::{model::is_issue_id, time};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DevelopmentKind {
    Branch,
    Commit,
    PullRequest,
    Build,
}

impl DevelopmentKind {
    const ALL: [Self; 4] = [Self::Branch, Self::Commit, Self::PullRequest, Self::Build];

    fn jira_type(self) -> &'static str {
        match self {
            Self::Branch => "branch",
            Self::Commit => "repository",
            Self::PullRequest => "pullrequest",
            Self::Build => "build",
        }
    }
}

/// The counts shown in the issue's development panel, across its connected tools.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevelopmentSummary {
    pub branches: u64,
    pub commits: u64,
    pub last_commit: Option<i64>,
    pub pull_requests: u64,
    pub pull_request_state: Option<String>,
    pub builds: u64,
    pub successful_builds: u64,
    pub failed_builds: u64,
    pub partial: bool,
    pub providers: HashMap<DevelopmentKind, Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct DevelopmentItems {
    pub items: Vec<DevelopmentItem>,
    pub partial: bool,
}

/// A linked development item, with the metadata Jira has for it.
#[derive(Clone, Debug, Default)]
pub struct DevelopmentItem {
    pub title: String,
    pub url: Option<String>,
    /// Repository name for code, provider name for a build.
    pub source: Option<String>,
    pub reference: Option<String>,
    pub author: Option<String>,
    pub updated: Option<i64>,
    pub state: Option<String>,
    pub branches: Option<(String, String)>,
    pub approved: Option<(usize, usize)>,
    pub files: Option<u64>,
}

impl Client {
    pub fn development_summary(&self, id: &str) -> Result<DevelopmentSummary> {
        if !is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é um id de card.")));
        }
        // Jira Cloud uses these internal endpoints for the issue's Development panel.
        let v = self.get("/rest/dev-status/latest/issue/summary", &[("issueId", id)])?;
        let summary = &v["summary"];
        if !summary.is_object() {
            return Err(Error::Parse("resumo de desenvolvimento indisponível".into()));
        }
        let count = |kind: &str| summary[kind]["overall"]["count"].as_u64().unwrap_or(0);
        let build = &summary["build"]["overall"];
        let providers = DevelopmentKind::ALL.into_iter().filter_map(|kind| {
            let instances = summary[kind.jira_type()]["byInstanceType"].as_object()?;
            let names = instances.iter().filter(|(_, v)| v["count"].as_u64() != Some(0))
                .map(|(name, _)| name.clone()).collect::<Vec<_>>();
            (!names.is_empty()).then_some((kind, names))
        }).collect();
        Ok(DevelopmentSummary {
            branches: count("branch"),
            commits: count("repository"),
            last_commit: summary["repository"]["overall"]["lastUpdated"].as_str().and_then(time::parse),
            pull_requests: count("pullrequest"),
            pull_request_state: word(&summary["pullrequest"]["overall"]["state"]),
            builds: count("build"),
            successful_builds: build["successfulBuildCount"].as_u64().unwrap_or(0),
            failed_builds: build["failedBuildCount"].as_u64().unwrap_or(0),
            partial: partial(&v),
            providers,
        })
    }

    /// Reads one category from the providers Jira identified in the summary.
    pub fn development_items(&self, id: &str, kind: DevelopmentKind, providers: &[String]) -> Result<DevelopmentItems> {
        if !is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é um id de card.")));
        }
        let mut result = DevelopmentItems::default();
        let mut first_error = None;
        let mut received = false;
        for provider in providers {
            let response = self.get("/rest/dev-status/latest/issue/detail", &[
                ("issueId", id), ("applicationType", provider), ("dataType", kind.jira_type()),
            ]).and_then(|v| {
                if v["detail"].is_array() {
                    Ok(v)
                } else {
                    Err(Error::Parse("lista de desenvolvimento indisponível".into()))
                }
            });
            match response {
                Ok(v) => {
                    received = true;
                    result.partial |= partial(&v);
                    for group in entries(&v["detail"]) {
                        read_items(kind, group, &mut result.items);
                    }
                }
                Err(e) => {
                    result.partial = true;
                    first_error.get_or_insert(e);
                }
            }
        }
        if !received && let Some(error) = first_error {
            return Err(error);
        }
        result.items.sort_by_key(|item| std::cmp::Reverse(item.updated));
        Ok(result)
    }
}

fn partial(value: &Value) -> bool {
    ["errors", "configErrors"].into_iter().any(|key| entries(&value[key]).next().is_some())
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn word(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn identifier(value: &Value) -> Option<String> {
    word(value).or_else(|| value.as_u64().map(|n| n.to_string()))
}

fn web_url(value: &Value) -> Option<String> {
    word(value).filter(|s| {
        s.parse::<ureq::http::Uri>().is_ok_and(|uri| {
            matches!(uri.scheme_str(), Some("http" | "https")) && uri.host().is_some()
        })
    })
}

fn read_items(kind: DevelopmentKind, group: &Value, items: &mut Vec<DevelopmentItem>) {
    match kind {
        DevelopmentKind::Branch => items.extend(entries(&group["branches"]).filter_map(|b| {
            let commit = &b["lastCommit"];
            Some(DevelopmentItem {
                title: word(&b["name"])?,
                url: web_url(&b["url"]),
                source: word(&b["repository"]["name"]),
                reference: word(&commit["displayId"]),
                author: word(&commit["author"]["name"]),
                updated: commit["authorTimestamp"].as_str().and_then(time::parse),
                ..Default::default()
            })
        })),
        DevelopmentKind::Commit => {
            for repo in entries(&group["repositories"]) {
                let source = word(&repo["name"]);
                items.extend(entries(&repo["commits"]).filter_map(|c| {
                    let reference = word(&c["displayId"]).or_else(|| word(&c["id"]));
                    let title = c["message"].as_str().and_then(|s| s.lines().find(|line| !line.trim().is_empty()))
                        .map(|line| line.trim().to_owned()).or_else(|| reference.clone())?;
                    Some(DevelopmentItem {
                        title,
                        url: web_url(&c["url"]),
                        source: source.clone(),
                        reference,
                        author: word(&c["author"]["name"]),
                        updated: c["authorTimestamp"].as_str().and_then(time::parse),
                        files: c["fileCount"].as_u64(),
                        ..Default::default()
                    })
                }));
            }
        }
        DevelopmentKind::PullRequest => items.extend(entries(&group["pullRequests"]).filter_map(|pr| {
            Some(DevelopmentItem {
                title: word(&pr["name"])?,
                url: web_url(&pr["url"]),
                source: word(&pr["repositoryName"]),
                reference: identifier(&pr["id"]),
                author: word(&pr["author"]["name"]),
                updated: pr["lastUpdate"].as_str().and_then(time::parse),
                state: word(&pr["status"]),
                branches: word(&pr["source"]["branch"]).zip(word(&pr["destination"]["branch"])),
                approved: pr["reviewers"].as_array().filter(|a| !a.is_empty()).map(|reviewers| {
                    (reviewers.iter().filter(|r| r["approved"].as_bool() == Some(true)).count(), reviewers.len())
                }),
                ..Default::default()
            })
        })),
        DevelopmentKind::Build => {
            for data in entries(&group["jswddBuildsData"]).chain(std::iter::once(group)) {
                items.extend(entries(&data["builds"]).filter_map(|b| {
                    let provider = entries(&data["providers"]).find(|p| b["providerId"].is_string() && p["id"] == b["providerId"]);
                    Some(DevelopmentItem {
                        title: word(&b["displayName"]).or_else(|| word(&b["name"]))?,
                        url: web_url(&b["url"]),
                        source: provider.and_then(|p| word(&p["name"])).or_else(|| word(&group["_instance"]["name"])),
                        reference: identifier(&b["buildNumber"]),
                        updated: b["lastUpdated"].as_str().or_else(|| b["createdAt"].as_str()).and_then(time::parse),
                        state: word(&b["state"]).or_else(|| word(&b["status"])),
                        ..Default::default()
                    })
                }));
            }
        }
    }
}
