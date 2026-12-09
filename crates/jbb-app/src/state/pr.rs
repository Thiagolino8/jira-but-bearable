//! A pull request of the open card, shown here instead of in the browser: its overview, its
//! checks and its changed files, read by `gh` (see `jbb_core::github::view`).

use jbb_core::github::PrView;
use rune::Tx;

use super::App;
use crate::engine::Cmd;

/// What the pull request dialog shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrTab {
    #[default]
    Overview,
    Checks,
    Files,
}

impl PrTab {
    pub const ALL: [PrTab; 3] = [PrTab::Overview, PrTab::Checks, PrTab::Files];
}

/// The pull request dialog. Its diff's files are in `App::pr_diff`.
#[derive(Debug)]
pub struct PrScreen {
    pub url: String,
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    /// The latest reading asked for: answers to another are dropped.
    pub req: u64,
    pub tab: PrTab,
    pub view: Option<Result<PrView, String>>,
    /// The diff once read (its files in `App::pr_diff`), or why not.
    pub diff: Option<Result<(), String>>,
}

impl App {
    /// Opens pull request `url` in the dialog when it's on github.com; any other in the browser.
    pub fn open_pr(&mut self, url: &str, tx: &mut Tx) {
        let Some((repo, number)) = jbb_core::github::pr_ref(url) else {
            let _ = tx.open_url(url);
            return;
        };
        self.pr_req += 1;
        let req = self.pr_req;
        self.pr_diff.set_files(Vec::new());
        self.pr = Some(PrScreen { url: url.to_owned(), repo, number, req, tab: PrTab::default(), view: None, diff: None });
        self.engine.send(Cmd::PullRequest { url: url.to_owned(), req });
    }

    /// Reads the open pull request again (after a failure), on the tab it's on.
    pub fn reload_pr(&mut self) {
        let Some(p) = self.pr.as_mut() else { return };
        self.pr_req += 1;
        p.req = self.pr_req;
        p.view = None;
        p.diff = None;
        self.pr_diff.set_files(Vec::new());
        self.engine.send(Cmd::PullRequest { url: p.url.clone(), req: p.req });
    }

    pub fn close_pr(&mut self) {
        self.pr = None;
        self.pr_diff.set_files(Vec::new());
    }

    pub fn set_pr_tab(&mut self, tab: PrTab) {
        if let Some(p) = self.pr.as_mut() {
            p.tab = tab;
        }
    }

    /// The open pull request's reading `req`, if it's still the one waited on.
    fn pr_waiting(&mut self, url: &str, req: u64) -> Option<&mut PrScreen> {
        self.pr.as_mut().filter(|p| p.req == req && p.url == url)
    }

    pub(super) fn pr_arrived(&mut self, url: &str, req: u64, result: Result<PrView, String>) {
        if let Some(p) = self.pr_waiting(url, req) {
            p.view = Some(result);
        }
    }

    pub(super) fn pr_diff_arrived(&mut self, url: &str, req: u64, result: Result<String, String>) {
        let Some(p) = self.pr_waiting(url, req) else { return };
        match result {
            Ok(patch) => {
                p.diff = Some(Ok(()));
                self.pr_diff.set_files(rune_kit::diff::parse(&patch));
            }
            Err(e) => p.diff = Some(Err(e)),
        }
    }
}
