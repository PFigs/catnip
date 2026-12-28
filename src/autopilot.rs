//! `catnip autopilot`: reviews the picked PRs with revmux, fixes and pushes to their branch,
//! and approves them once a review passes and CI is green.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{self, Next};
use crate::launch::{self, git};
use crate::model::{Ci, Pr, ReviewState, approved_at, is_scope};
use crate::store::{self, Settings};

#[cfg(not(test))]
use crate::net::fetch;

#[cfg(test)]
fn fetch(_: &github::Request) -> crate::net::Answer {
    Err("no network in tests".into())
}

const CONFIG: &str = "~/.config/catnip/autopilot.json";
const STATE: &str = "~/.local/state/catnip/autopilot.json";
/// The review outputs and the worktrees of the loop, apart from those of the launch actions.
const WORK: &str = "~/.local/state/catnip/autopilot";
/// The lines of a failed CI log the findings keep, from its end.
const LOG_LINES: usize = 80;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The author group of the bots, in the saved settings.
    pub bots: String,
    /// The human authors the loop takes, one by one.
    pub humans: Vec<String>,
    pub max_rounds: u32,
    pub bot_profile: String,
    pub human_profile: String,
    /// The PRs that run at once.
    pub at_once: usize,
    /// How long a human has to answer the findings before the loop fixes them.
    pub wait_hours: i64,
    pub poll_minutes: u64,
    /// The script that runs a revmux review.
    pub xreview: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bots: "bots".into(),
            humans: Vec::new(),
            max_rounds: 3,
            bot_profile: "xreview-task".into(),
            human_profile: "xreview-final-grok".into(),
            at_once: 3,
            wait_hours: 24,
            poll_minutes: 10,
            xreview: "~/.claude/skills/xreview/xreview".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Bot,
    Human,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Pass,
    Fail,
    /// revmux raised an open question, which the user settles.
    Question,
}

/// What the loop keeps of one PR between steps.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    /// The reviews run so far.
    pub round: u32,
    /// The head commit of the last review, and its verdict.
    pub reviewed: Option<(String, Verdict)>,
    /// The head commit the findings were posted at, and when, for a human PR.
    pub commented: Option<(String, i64)>,
    /// The output file of the last review.
    pub review: String,
    /// Why the loop stopped on this PR; empty while it runs.
    pub stopped: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Nothing,
    Wait,
    Review,
    Comment,
    Fix,
    Approve,
    Stop(String),
}

/// The next action on `pr`, from its row and from what GitHub shows now.
pub fn step(row: &Row, pr: &Pr, kind: Kind, config: &Config, now: i64) -> Action {
    if !row.stopped.is_empty() || approved_at(&pr.my_reviews, &pr.head) {
        return Action::Nothing;
    }
    if pr.fork {
        return Action::Stop("a fork PR, whose branch is not ours to push".into());
    }
    if pr.draft || pr.ci == Some(Ci::Runs) {
        return Action::Wait;
    }
    if pr.ci.is_none() {
        return Action::Stop("no CI on the head commit".into());
    }
    let verdict = match &row.reviewed {
        Some((head, verdict)) if *head == pr.head => *verdict,
        _ if row.round >= config.max_rounds => {
            return Action::Stop(format!("a new commit after {} rounds", row.round));
        }
        _ => return Action::Review,
    };
    match (verdict, pr.ci) {
        (Verdict::Question, _) => Action::Stop("revmux raised an open question".into()),
        (Verdict::Pass, Some(Ci::Passes)) => Action::Approve,
        _ if row.round >= config.max_rounds => {
            Action::Stop(format!("still failing after {} rounds", row.round))
        }
        _ if kind == Kind::Bot => Action::Fix,
        _ => match &row.commented {
            Some((head, at)) if *head == pr.head && now - at >= config.wait_hours * 3600 => {
                Action::Fix
            }
            Some((head, _)) if *head == pr.head => Action::Wait,
            _ => Action::Comment,
        },
    }
}

/// The rows of the PRs, by `owner/name#number`.
pub type Rows = BTreeMap<String, Row>;

/// The JSON file at `path`, or the default when there is none.
fn read<T: Default + for<'a> Deserialize<'a>>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn save_rows(path: &Path, rows: &Rows) -> Result<(), String> {
    let text = serde_json::to_string_pretty(rows).map_err(|e| e.to_string())?;
    let dir = path.parent().unwrap_or(Path::new("."));
    // A rename replaces the file whole, so a failed write never leaves half of it.
    let new = path.with_extension("json.new");
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&new, text))
        .and_then(|_| std::fs::rename(&new, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Where the loop stands on a PR, in a few words for the drawer.
fn words(row: &Row) -> String {
    let round = row.round;
    match &row.reviewed {
        _ if !row.stopped.is_empty() => format!("Stopped: {}", row.stopped),
        None => "Waiting for its first review".into(),
        Some((_, Verdict::Pass)) => format!("Round {round} passed"),
        Some((head, _)) if row.commented.as_ref().is_some_and(|(at, _)| at == head) => {
            format!("Round {round}: waiting for the author")
        }
        Some(_) => format!("Round {round}: fixing"),
    }
}

/// Where the loop stands on each PR of the state file, by `owner/name#number`.
pub fn statuses() -> BTreeMap<String, String> {
    let rows: Rows = read(&launch::home(STATE)).unwrap_or_default();
    rows.iter()
        .map(|(k, row)| (k.clone(), words(row)))
        .collect()
}

/// Runs `program` in `dir` and gives what it printed. An exit code outside `ok` is an error
/// with the last line of its errors.
fn output(dir: &Path, program: &str, args: &[&str], ok: &[i32]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Can't run {program}: {e}"))?;
    let errors = String::from_utf8_lossy(&out.stderr);
    let last = errors
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    match out.status.code() {
        Some(code) if ok.contains(&code) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Some(code) => Err(format!("{program} exited with {code}: {last}")),
        None => Err(format!("{program} was killed")),
    }
}

/// What the loop needs besides the PR.
struct Context {
    config: Config,
    settings: Settings,
    work: PathBuf,
    /// Where the loop clones a repository from: `<clones>/<owner>/<name>.git`.
    clones: String,
}

/// Git runs one at a time across the PRs, since the worktrees of a repo share its clone.
static GIT: Mutex<()> = Mutex::new(());

/// The worktree of `pr` at its head commit, with no change of ours left in it.
fn prepare(ctx: &Context, pr: &Pr) -> Result<PathBuf, String> {
    let _git = GIT.lock().unwrap();
    // A clone of its own, so that a reset never moves a branch of the user's checkout.
    let source = launch::Source::Clone(format!("{}/{}.git", ctx.clones, pr.repo));
    let dir = launch::worktree(&ctx.work.join("worktrees"), &source, pr)?;
    for branch in [&pr.head_branch, &pr.base_branch] {
        let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        git(&dir, &["fetch", "--quiet", "origin", &refspec])?;
    }
    git(&dir, &["reset", "--hard", "--quiet", &pr.head])?;
    git(&dir, &["clean", "-fdq"])?;
    Ok(dir)
}

/// Commits every change in `dir` and pushes it to `branch` on origin.
fn push(dir: &Path, branch: &str, message: &str) -> Result<(), String> {
    let _git = GIT.lock().unwrap();
    git(dir, &["add", "-A"])?;
    if git(dir, &["diff", "--cached", "--quiet"]).is_ok() {
        return Err("the fix changed nothing".into());
    }
    git(dir, &["commit", "--quiet", "-m", message])?;
    git(
        dir,
        &[
            "push",
            "--quiet",
            "origin",
            &format!("HEAD:refs/heads/{branch}"),
        ],
    )?;
    Ok(())
}

/// The end of the failed logs of the GitHub Actions runs of the head commit, when CI fails.
fn ci_log(ctx: &Context, pr: &Pr) -> Result<String, String> {
    if pr.ci != Some(Ci::Fails) {
        return Ok(String::new());
    }
    let list = ["run", "list", "-R", &pr.repo, "--commit", &pr.head];
    let failed = r#".[] | select(.conclusion | IN("failure", "timed_out", "startup_failure"))"#;
    let jq = format!("{failed} | .databaseId");
    let ids = ["--json", "databaseId,conclusion", "--jq", &jq];
    let ids = output(&ctx.work, "gh", &[&list[..], &ids[..]].concat(), &[0])?;
    let mut log = String::new();
    for id in ids.lines() {
        let view = ["run", "view", id, "-R", &pr.repo, "--log-failed"];
        let text = output(&ctx.work, "gh", &view, &[0])?;
        let lines: Vec<&str> = text.lines().collect();
        log += &lines[lines.len().saturating_sub(LOG_LINES)..].join("\n");
        log += "\n";
    }
    Ok(log)
}

fn text<'a>(finding: &'a Value, field: &str) -> &'a str {
    finding[field].as_str().unwrap_or_default()
}

/// A finding that the fix acts on: a must-fix that revmux verified.
fn acts(finding: &Value) -> bool {
    text(finding, "severity") == "must-fix"
        && matches!(text(finding, "verified"), "confirmed" | "refined")
}

/// The findings of a review output. A missing or broken output, or one where a reviewer
/// failed, is an error, never a pass.
fn findings(review: &str) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(review).map_err(|e| format!("{review}: {e}"))?;
    let report: Value = serde_json::from_str(&text).map_err(|e| format!("{review}: {e}"))?;
    if report["degraded"].as_array().is_some_and(|d| !d.is_empty()) {
        return Err(format!(
            "{review}: reviewers failed: {}",
            report["degraded"]
        ));
    }
    report["findings"]
        .as_array()
        .cloned()
        .ok_or(format!("{review} has no findings"))
}

fn verdict(findings: &[Value]) -> Verdict {
    if findings
        .iter()
        .any(|f| text(f, "criterion") == "open-question")
    {
        Verdict::Question
    } else if findings.iter().any(acts) {
        Verdict::Fail
    } else {
        Verdict::Pass
    }
}

/// The findings to fix and the failed CI log, as Markdown.
fn listing(findings: &[Value], log: &str) -> String {
    let mut out = String::new();
    for f in findings.iter().filter(|f| acts(f)) {
        let line = f["line"]
            .as_i64()
            .map(|l| format!(":{l}"))
            .unwrap_or_default();
        out += &format!("- `{}{line}`: {}\n", text(f, "file"), text(f, "claim"));
        out += &format!("  Fix: {}\n", text(f, "fix"));
    }
    if !log.is_empty() {
        out +=
            &format!("\nCI fails on the head commit. The failed log ends with:\n\n```\n{log}```\n");
    }
    out
}

fn review(ctx: &Context, pr: &Pr, kind: Kind, row: &Row) -> Result<Row, String> {
    let dir = prepare(ctx, pr)?;
    let folder = ctx
        .work
        .join(format!("{}-{}", pr.repo.replace('/', "__"), pr.number));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let round = row.round + 1;
    let subject = folder.join(format!("round-{round}.md"));
    let mut brief = format!(
        "# {}\n\n{}\n\nReview this pull request.\n",
        pr.title, pr.url
    );
    brief += &listing(&[], &ci_log(ctx, pr)?);
    std::fs::write(&subject, brief).map_err(|e| format!("{}: {e}", subject.display()))?;
    let base = git(
        &dir,
        &["merge-base", "HEAD", &format!("origin/{}", pr.base_branch)],
    )?;
    let out = folder.join(format!("round-{round}.json"));
    let profile = match kind {
        Kind::Bot => &ctx.config.bot_profile,
        Kind::Human => &ctx.config.human_profile,
    };
    let subject = subject.to_string_lossy();
    let out = out.to_string_lossy().into_owned();
    let mut args = vec![
        "--reviewer",
        "revmux",
        "--kind",
        "final",
        "--subject",
        &subject,
    ];
    args.extend(["--base", &base, "--out", &out, "--profile", profile]);
    if !row.review.is_empty() {
        args.extend(["--prior", &row.review]);
    }
    let xreview = launch::home(&ctx.config.xreview);
    // xreview exits with 1 when the review fails, which is a verdict and not an error.
    output(&dir, &xreview.to_string_lossy(), &args, &[0, 1])?;
    Ok(Row {
        round,
        reviewed: Some((pr.head.clone(), verdict(&findings(&out)?))),
        review: out,
        ..row.clone()
    })
}

fn submit(pr: &Pr, state: ReviewState, body: &str) -> Result<(), String> {
    let answer = fetch(&github::submit(&pr.id, &pr.head, state, body, &[]))?;
    github::parse_submit(&answer).map(|_| ())
}

/// What the fix or the comment acts on. With nothing to act on, such as a red CI outside GitHub
/// Actions, the PR stops for the user.
fn to_fix(findings: &[Value], log: &str) -> Result<String, String> {
    match listing(findings, log) {
        list if list.is_empty() => Err("CI fails, with no failed GitHub Actions log".into()),
        list => Ok(list),
    }
}

fn comment(ctx: &Context, pr: &Pr, row: &Row) -> Result<Row, String> {
    let list = to_fix(&findings(&row.review)?, &ci_log(ctx, pr)?)?;
    let body = format!("Autopilot review, round {}:\n\n{list}", row.round);
    submit(pr, ReviewState::Commented, &body)?;
    Ok(Row {
        commented: Some((pr.head.clone(), store::now())),
        ..row.clone()
    })
}

fn fix(ctx: &Context, pr: &Pr, row: &Row) -> Result<Row, String> {
    let dir = prepare(ctx, pr)?;
    let brief = PathBuf::from(&row.review).with_extension("fix.md");
    let list = to_fix(&findings(&row.review)?, &ci_log(ctx, pr)?)?;
    std::fs::write(&brief, list).map_err(|e| format!("{}: {e}", brief.display()))?;
    let prompt = format!(
        "Fix the review findings in {}. Change only what they need. Do not commit.",
        brief.display()
    );
    let args = [
        "-p",
        &prompt,
        "--model",
        "opus",
        "--permission-mode",
        "acceptEdits",
    ];
    output(&dir, "claude", &args, &[0])?;
    let message = format!("fix: address autopilot review round {}", row.round);
    push(&dir, &pr.head_branch, &message)?;
    Ok(row.clone())
}

/// Runs the next action on `pr`. A failure stops the loop on that PR.
fn advance(ctx: &Context, pr: &Pr, kind: Kind, row: Row) -> Row {
    let action = step(&row, pr, kind, &ctx.config, store::now());
    if !matches!(action, Action::Nothing | Action::Wait) {
        eprintln!("catnip autopilot: {}: {action:?}", pr.key());
    }
    let done = match action {
        Action::Nothing | Action::Wait => Ok(row.clone()),
        Action::Stop(why) => Err(why),
        Action::Review => review(ctx, pr, kind, &row),
        Action::Comment => comment(ctx, pr, &row),
        Action::Fix => fix(ctx, pr, &row),
        Action::Approve => submit(pr, ReviewState::Approved, "").map(|_| row.clone()),
    };
    done.unwrap_or_else(|stopped| {
        eprintln!("catnip autopilot: {}: stopped: {stopped}", pr.key());
        Row { stopped, ..row }
    })
}

/// The open PRs the saved scopes and labels pick, whose author is a bot or a listed human.
fn picked(ctx: &Context) -> Result<Vec<(Pr, Kind)>, String> {
    // With no scope, the search would list every open PR on GitHub.
    if !ctx.settings.scopes.iter().any(|s| is_scope(s)) {
        return Err("no scope: add one in the Settings of Catnip".into());
    }
    let me = github::parse_viewer(&fetch(&github::viewer())?)?.login;
    let mut prs = Vec::new();
    let mut after = None;
    // The search gives at most 1,000 PRs, 20 pages of 50. Page 0 for each page leaves out the
    // cap of the drawer's list.
    for _ in 0..20 {
        let answer = fetch(&github::prs(&ctx.settings.scopes, &me, after.as_deref()))?;
        let (more, next) = github::parse_prs(&answer, 0)?;
        prs.extend(more);
        match next {
            Next::Page(cursor) => after = Some(cursor),
            _ => break,
        }
    }
    let labels = &ctx.settings.labels;
    let bots = ctx.settings.author_groups.get(&ctx.config.bots);
    let kind = |pr: &Pr| match () {
        _ if bots.is_some_and(|b| b.contains(&pr.author)) => Some(Kind::Bot),
        _ if ctx.config.humans.contains(&pr.author) => Some(Kind::Human),
        _ => None,
    };
    Ok(prs
        .into_iter()
        .filter(|pr| labels.is_empty() || pr.labels.iter().any(|l| labels.contains(&l.name)))
        .filter_map(|pr| kind(&pr).map(|k| (pr, k)))
        .collect())
}

/// One pass over the picked PRs, `at_once` of them at a time. The rows of other PRs stay, so
/// that a PR missing from one pass keeps where it stood.
fn pass(ctx: &Context, state: &Path) -> Result<(), String> {
    let picked = picked(ctx)?;
    let rows = Mutex::new(read::<Rows>(state)?);
    // One PR at a time in a worktree, which two PRs from one branch share.
    let worktrees: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> = Mutex::default();
    let failed = Mutex::new(None);
    let queue = Mutex::new(picked.iter());
    thread::scope(|s| {
        for _ in 0..ctx.config.at_once.max(1) {
            s.spawn(|| {
                loop {
                    let next = queue.lock().unwrap().next();
                    let Some((pr, kind)) = next else { break };
                    if failed.lock().unwrap().is_some() {
                        break;
                    }
                    let folder = launch::folder(&ctx.work.join("worktrees"), pr);
                    let worktree = worktrees.lock().unwrap().entry(folder).or_default().clone();
                    let _worktree = worktree.lock().unwrap();
                    let row = rows
                        .lock()
                        .unwrap()
                        .get(&pr.key())
                        .cloned()
                        .unwrap_or_default();
                    let row = advance(ctx, pr, *kind, row);
                    let mut rows = rows.lock().unwrap();
                    rows.insert(pr.key(), row);
                    if let Err(e) = save_rows(state, &rows) {
                        *failed.lock().unwrap() = Some(e);
                        break;
                    }
                }
            });
        }
    });
    // A row that is not on disk would repeat its step, such as a comment, in every pass.
    if let Some(e) = failed.into_inner().unwrap() {
        eprintln!("catnip autopilot: can't save the state, so it stops: {e}");
        std::process::exit(1);
    }
    Ok(())
}

/// `catnip autopilot`: a pass over the PRs every `poll_minutes`, until it is stopped.
pub fn run() {
    let config: Config = match read(&launch::home(CONFIG)) {
        Ok(config) => config,
        Err(e) => return eprintln!("catnip autopilot: {e}"),
    };
    loop {
        let ctx = Context {
            config: config.clone(),
            settings: store::Store::open().settings().clone(),
            work: launch::home(WORK),
            clones: "https://github.com".into(),
        };
        if let Err(e) = pass(&ctx, &launch::home(STATE)) {
            eprintln!("catnip autopilot: {e}");
        }
        thread::sleep(Duration::from_secs(config.poll_minutes * 60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MyReview;

    fn pr(head: &str, ci: Option<Ci>) -> Pr {
        Pr {
            id: "PR_1".into(),
            repo: "acme/api".into(),
            number: 1,
            title: "Bump serde".into(),
            url: String::new(),
            author: "dependabot".into(),
            draft: false,
            head: head.into(),
            last_commit: String::new(),
            updated: String::new(),
            created: String::new(),
            additions: 1,
            deletions: 1,
            my_reviews: Vec::<MyReview>::new(),
            ci,
            head_branch: "bump".into(),
            base_branch: "main".into(),
            fork: false,
            mentions: Vec::new(),
            labels: Vec::new(),
        }
    }

    fn reviewed(head: &str, verdict: Verdict, round: u32) -> Row {
        Row {
            round,
            reviewed: Some((head.into(), verdict)),
            ..Row::default()
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_fix_commit_is_pushed_to_the_pr_branch() {
        let root = std::env::temp_dir().join(format!("catnip-autopilot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let origin = root.join("acme/api.git");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--quiet", "-b", "main"]);
        git(
            &origin,
            &["commit", "--quiet", "--allow-empty", "-m", "base"],
        );
        git(&origin, &["checkout", "--quiet", "-b", "bump"]);
        git(
            &origin,
            &["commit", "--quiet", "--allow-empty", "-m", "bump"],
        );
        let head = git(&origin, &["rev-parse", "HEAD"]);
        git(&origin, &["checkout", "--quiet", "main"]);
        let ctx = Context {
            config: Config::default(),
            settings: Settings::default(),
            work: root.join("work"),
            clones: root.to_string_lossy().into_owned(),
        };
        let pr = pr(&head, Some(Ci::Passes));
        let dir = prepare(&ctx, &pr).unwrap();
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
        // A commit and a file from an earlier run, which the next fix must not carry.
        std::fs::write(dir.join("committed.txt"), "stale").unwrap();
        git(&dir, &["add", "committed.txt"]);
        git(&dir, &["commit", "--quiet", "-m", "unpushed"]);
        std::fs::write(dir.join("untracked.txt"), "stale").unwrap();
        let dir = prepare(&ctx, &pr).unwrap();
        std::fs::write(dir.join("fix.txt"), "fixed").unwrap();
        push(&dir, "bump", "fix: address autopilot review round 1").unwrap();
        assert_eq!(git(&origin, &["rev-parse", "bump~1"]), head);
        assert_eq!(
            git(&origin, &["diff", "--name-only", &head, "bump"]),
            "fix.txt"
        );
        assert_eq!(
            git(&origin, &["rev-parse", "main"]),
            git(&origin, &["rev-parse", "bump~2"])
        );
    }

    #[test]
    fn a_missing_or_partial_review_is_an_error_and_not_a_pass() {
        assert!(findings("/nonexistent/round-1.json").is_err());
        let partial =
            std::env::temp_dir().join(format!("catnip-partial-{}.json", std::process::id()));
        let output = r#"{"verdict": "pass", "findings": [], "degraded": ["grok"]}"#;
        std::fs::write(&partial, output).unwrap();
        assert!(findings(&partial.to_string_lossy()).is_err());
    }

    #[test]
    fn a_red_ci_with_no_log_stops_instead_of_an_empty_fix() {
        assert!(to_fix(&[], "").is_err());
        assert!(to_fix(&[], "error: test failed\n").is_ok());
    }

    #[test]
    fn a_pr_with_no_ci_stops_before_any_push() {
        let row = reviewed("a1", Verdict::Fail, 1);
        let action = step(&row, &pr("a1", None), Kind::Bot, &Config::default(), 0);
        assert!(matches!(action, Action::Stop(_)), "{action:?}");
    }

    #[test]
    fn a_comment_after_the_approval_keeps_the_pr_approved() {
        let mut head = pr("a1", Some(Ci::Passes));
        let review = |state| MyReview {
            state,
            commit: "a1".into(),
        };
        head.my_reviews = vec![
            review(ReviewState::Approved),
            review(ReviewState::Commented),
        ];
        let row = reviewed("a1", Verdict::Fail, 1);
        let action = step(&row, &head, Kind::Bot, &Config::default(), 0);
        assert_eq!(action, Action::Nothing);
    }

    #[test]
    fn a_passing_review_on_an_older_commit_does_not_approve() {
        let config = Config::default();
        let row = reviewed("a1", Verdict::Pass, 1);
        let fresh = step(&row, &pr("b2", Some(Ci::Passes)), Kind::Bot, &config, 0);
        assert_eq!(fresh, Action::Review);
        let same = step(&row, &pr("a1", Some(Ci::Passes)), Kind::Bot, &config, 0);
        assert_eq!(same, Action::Approve);
    }

    #[test]
    fn red_ci_after_a_fix_starts_a_new_round() {
        let config = Config::default();
        let row = reviewed("a1", Verdict::Fail, 1);
        let after_fix = step(&row, &pr("b2", Some(Ci::Fails)), Kind::Bot, &config, 0);
        assert_eq!(after_fix, Action::Review);
        let row = reviewed("b2", Verdict::Pass, 2);
        let red = step(&row, &pr("b2", Some(Ci::Fails)), Kind::Bot, &config, 0);
        assert_eq!(red, Action::Fix);
    }

    #[test]
    fn the_round_cap_stops_the_pr_for_the_user() {
        let config = Config::default();
        let row = reviewed("c3", Verdict::Fail, 3);
        let action = step(&row, &pr("c3", Some(Ci::Passes)), Kind::Bot, &config, 0);
        assert!(matches!(action, Action::Stop(_)), "{action:?}");
        let pushed = step(&row, &pr("d4", Some(Ci::Passes)), Kind::Human, &config, 0);
        assert!(
            matches!(pushed, Action::Stop(_)),
            "a new commit: {pushed:?}"
        );
    }

    #[test]
    fn a_human_pr_waits_for_a_new_commit_before_a_fix() {
        let config = Config::default();
        let head = pr("a1", Some(Ci::Passes));
        let mut row = reviewed("a1", Verdict::Fail, 1);
        assert_eq!(step(&row, &head, Kind::Human, &config, 0), Action::Comment);
        row.commented = Some(("a1".into(), 1000));
        let hour = 3600;
        assert_eq!(
            step(&row, &head, Kind::Human, &config, 1000 + hour),
            Action::Wait
        );
        let late = 1000 + config.wait_hours * hour;
        assert_eq!(step(&row, &head, Kind::Human, &config, late), Action::Fix);
        let pushed = step(
            &row,
            &pr("b2", Some(Ci::Passes)),
            Kind::Human,
            &config,
            1000,
        );
        assert_eq!(pushed, Action::Review);
    }
}
