//! The data the app shows and the rules that sort and filter it. No I/O here.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use rune_kit::diff::{FileDiff, FileStatus, LineKind, parse};
use rune_kit::search::Fold;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    Commented,
    ChangesRequested,
}

/// One of the viewer's reviews on a PR, and the commit it was made on.
#[derive(Clone, Debug, PartialEq)]
pub struct MyReview {
    pub state: ReviewState,
    pub commit: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pr {
    pub id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub author: String,
    pub draft: bool,
    pub head: String,
    /// ISO 8601 time of the head commit; sorts as text.
    pub last_commit: String,
    /// ISO 8601 times of the last change and of the opening; they sort as text.
    pub updated: String,
    pub created: String,
    pub additions: u64,
    pub deletions: u64,
    /// The viewer's last ten reviews, oldest first.
    pub my_reviews: Vec<MyReview>,
    /// The CI state of the head commit; None when it has no CI.
    pub ci: Option<Ci>,
    pub head_branch: String,
    pub base_branch: String,
    /// The head branch lives in a fork.
    pub fork: bool,
    /// The PRs its body says it waits on, as `(owner/repo, number)`.
    pub mentions: Vec<(String, u64)>,
    pub labels: Vec<Label>,
}

impl Pr {
    /// `owner/name#number`, which names the PR across repositories.
    pub fn key(&self) -> String {
        format!("{}#{}", self.repo, self.number)
    }
}

/// A label of a PR, with its colour as six hex digits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Label {
    pub id: String,
    pub name: String,
    pub color: String,
}

/// The CI state of a commit, the same for the drawer row and the PR pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ci {
    Passes,
    Fails,
    Runs,
}

impl Ci {
    /// The state for a value of GitHub's `StatusState`.
    pub fn from_github(state: &str) -> Option<Ci> {
        match state {
            "SUCCESS" => Some(Ci::Passes),
            "FAILURE" | "ERROR" => Some(Ci::Fails),
            "PENDING" | "EXPECTED" => Some(Ci::Runs),
            _ => None,
        }
    }
}

/// One thing that happened to a PR, as the activity list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// ISO 8601 time; sorts as text.
    pub at: String,
    /// Who did it; empty for CI.
    pub who: String,
    pub what: Happened,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Happened {
    Commit {
        oid: String,
        headline: String,
    },
    ForcePush {
        after: String,
    },
    Review(ReviewState),
    Comment,
    /// A CI workflow finished on commit `oid`.
    Ci {
        name: String,
        passed: bool,
        oid: String,
    },
    ReadyForReview,
    Draft,
    Closed,
    Reopened,
    Merged,
    /// A review was asked of a person or a team.
    ReviewRequested(String),
}

/// What the viewer has done on a PR, shown as the mark in the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Mine,
    Todo,
    Acted(ReviewState),
    /// The viewer reviewed it, and the author pushed after that.
    NewCommits(ReviewState),
}

pub fn mark(pr: &Pr, me: &str) -> Mark {
    if pr.author == me {
        return Mark::Mine;
    }
    let Some(newest) = pr.my_reviews.last() else {
        return Mark::Todo;
    };
    let verdict = pr
        .my_reviews
        .iter()
        .rev()
        .map(|r| r.state)
        .find(|&s| s != ReviewState::Commented)
        .unwrap_or(ReviewState::Commented);
    if newest.commit == pr.head {
        Mark::Acted(verdict)
    } else {
        Mark::NewCommits(verdict)
    }
}

/// The order of the PR list and of its repository groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sort {
    #[default]
    LastCommit,
    Updated,
    Newest,
    Oldest,
    Status,
}

impl Sort {
    pub const ALL: [Sort; 5] = [
        Sort::LastCommit,
        Sort::Updated,
        Sort::Newest,
        Sort::Oldest,
        Sort::Status,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sort::LastCommit => "Last commit",
            Sort::Updated => "Last updated",
            Sort::Newest => "Newest",
            Sort::Oldest => "Oldest",
            Sort::Status => "Review status",
        }
    }
}

/// The place of a PR in the review-status sort: the viewer's work first, their own PRs last.
fn status_rank(pr: &Pr, me: &str) -> u8 {
    match mark(pr, me) {
        Mark::Todo => 0,
        Mark::NewCommits(_) => 1,
        Mark::Acted(ReviewState::ChangesRequested) => 2,
        Mark::Acted(ReviewState::Commented) => 3,
        Mark::Acted(ReviewState::Approved) => 4,
        Mark::Mine => 5,
    }
}

/// The order of two PRs under `sort`. Ties go to the newest commit.
pub fn compare(sort: Sort, me: &str, a: &Pr, b: &Pr) -> Ordering {
    let order = match sort {
        Sort::LastCommit => Ordering::Equal,
        Sort::Updated => b.updated.cmp(&a.updated),
        Sort::Newest => b.created.cmp(&a.created),
        Sort::Oldest => a.created.cmp(&b.created),
        Sort::Status => status_rank(a, me).cmp(&status_rank(b, me)),
    };
    order.then_with(|| b.last_commit.cmp(&a.last_commit))
}

/// Whether the viewer approved `head` and requested no changes after that approval.
pub fn approved_at(reviews: &[MyReview], head: &str) -> bool {
    reviews
        .iter()
        .rposition(|r| r.state == ReviewState::Approved && r.commit == head)
        .is_some_and(|at| {
            reviews[at..]
                .iter()
                .all(|r| r.state != ReviewState::ChangesRequested)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Quick {
    #[default]
    ToReview,
    ActedOn,
    All,
    /// The drawer lists the viewer's open review threads in place of PRs.
    MyThreads,
    /// The PRs that `catnip autopilot` runs on, with where each stands.
    Autopilot,
}

impl Quick {
    /// The web build has no Autopilot, which runs git and other programs.
    #[cfg(not(target_arch = "wasm32"))]
    pub const ALL: [Quick; 5] = [
        Quick::ToReview,
        Quick::ActedOn,
        Quick::All,
        Quick::MyThreads,
        Quick::Autopilot,
    ];
    #[cfg(target_arch = "wasm32")]
    pub const ALL: [Quick; 4] = [
        Quick::ToReview,
        Quick::ActedOn,
        Quick::All,
        Quick::MyThreads,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Quick::ToReview => "To review",
            Quick::ActedOn => "Acted on",
            Quick::All => "All",
            Quick::MyThreads => "Threads",
            Quick::Autopilot => "Autopilot",
        }
    }

    fn keeps(self, mark: Mark) -> bool {
        match self {
            Quick::ToReview => matches!(mark, Mark::Todo | Mark::NewCommits(_)),
            Quick::ActedOn => matches!(mark, Mark::Acted(_)),
            Quick::All | Quick::MyThreads | Quick::Autopilot => true,
        }
    }
}

/// The author chips: authors of the given PRs, the one with the newest commit first, then the
/// picked authors with no PR in the list.
pub fn author_chips(prs: &[Pr], picked: &BTreeSet<String>) -> Vec<String> {
    let authors = newest_first(prs, |pr| &pr.author);
    let without_prs = picked.iter().filter(|a| !authors.contains(&a.as_str()));
    authors
        .iter()
        .map(|&a| a.to_owned())
        .chain(without_prs.cloned())
        .collect()
}

/// The label buttons: every label of `prs`, the one on the newest commit first, then the
/// picked labels that no listed PR carries.
pub fn label_chips(prs: &[Pr], picked: &BTreeSet<String>) -> Vec<String> {
    let mut newest: Vec<&Pr> = prs.iter().collect();
    newest.sort_by(|a, b| b.last_commit.cmp(&a.last_commit));
    let mut names: Vec<String> = Vec::new();
    for label in newest.iter().flat_map(|pr| &pr.labels) {
        if !names.contains(&label.name) {
            names.push(label.name.clone());
        }
    }
    let without_prs: Vec<String> = (picked.iter())
        .filter(|l| !names.contains(l))
        .cloned()
        .collect();
    names.extend(without_prs);
    names
}

/// The distinct values of `key` over `prs`, the one with the newest commit first.
fn newest_first<'a>(prs: &'a [Pr], key: impl Fn(&'a Pr) -> &'a str) -> Vec<&'a str> {
    let mut newest: HashMap<&str, &str> = HashMap::new();
    for pr in prs {
        let at = newest.entry(key(pr)).or_insert(&pr.last_commit);
        if pr.last_commit.as_str() > *at {
            *at = &pr.last_commit;
        }
    }
    let mut keys: Vec<(&str, &str)> = newest.into_iter().collect();
    keys.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    keys.into_iter().map(|(k, _)| k).collect()
}

/// A row of the drawer: the header of a repository, or a PR by its index in the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// `count` PRs of `repo` pass the filters; `folded` hides them.
    Header {
        repo: String,
        count: usize,
        folded: bool,
    },
    Pr(usize),
    /// A thread of the viewer's open threads, by its index in that list.
    Thread(usize),
}

/// A review thread the viewer wrote in, unresolved when the list loaded, on an open PR, with its latest comment.
#[derive(Clone, Debug, PartialEq)]
pub struct MyThread {
    pub id: String,
    pub pr_id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub path: String,
    /// Its line in the diff; None for an outdated thread or a thread on a whole file.
    pub line: Option<u32>,
    pub last: Entry,
    /// Resolved since the list loaded. It stays listed, so that an unresolve can find it.
    pub resolved: bool,
}

/// The drawer rows of the threads that match `search`.
pub fn thread_rows(threads: &[MyThread], search: &str) -> Vec<Row> {
    let text = |t: &MyThread| format!("{} {} {} {}", t.title, t.path, t.last.author, t.last.body);
    (0..threads.len())
        .filter(|&i| matches(&text(&threads[i]), search))
        .map(Row::Thread)
        .collect()
}

/// The rows of the drawer for the `shown` PRs. With more than one repository in the list, the
/// PRs group under a header per repository, the one with the newest commit first; a folded
/// group lists no PR, unless `searching`.
pub fn drawer_rows(
    prs: &[Pr],
    shown: &[usize],
    folded: &BTreeSet<String>,
    searching: bool,
    sort: Sort,
    me: &str,
) -> Vec<Row> {
    let mut all: Vec<&Pr> = prs.iter().collect();
    all.sort_by(|a, b| compare(sort, me, a, b));
    let mut repos: Vec<&str> = Vec::new();
    for pr in all {
        if !repos.contains(&pr.repo.as_str()) {
            repos.push(&pr.repo);
        }
    }
    if repos.len() < 2 {
        return shown.iter().map(|&i| Row::Pr(i)).collect();
    }
    let mut rows = Vec::new();
    for repo in repos {
        let group: Vec<usize> = shown
            .iter()
            .copied()
            .filter(|&i| prs[i].repo == repo)
            .collect();
        if group.is_empty() {
            continue;
        }
        let hidden = !searching && folded.contains(repo);
        rows.push(Row::Header {
            repo: repo.to_owned(),
            count: group.len(),
            folded: hidden,
        });
        if !hidden {
            rows.extend(group.into_iter().map(Row::Pr));
        }
    }
    rows
}

/// Whether `text` holds every word of `query`: no case, and a query with no accent matches a
/// text with one. An empty query matches everything.
pub fn matches(text: &str, query: &str) -> bool {
    query
        .split_whitespace()
        .all(|word| Fold::default().contains(text, word))
}

/// Whether a PR's title, repository, number or author holds every word of `query`.
fn found(pr: &Pr, query: &str) -> bool {
    let text = format!("{} {} #{} {}", pr.title, pr.repo, pr.number, pr.author);
    matches(&text, query)
}

/// Indexes of the PRs the drawer lists, newest commit first. An empty author set keeps all.
/// `search` narrows inside the quick filter and the authors, by title, repository, number and
/// author.
pub fn visible(
    prs: &[Pr],
    me: &str,
    quick: Quick,
    authors: &BTreeSet<String>,
    labels: &BTreeSet<String>,
    search: &str,
    sort: Sort,
) -> Vec<usize> {
    let has_label = |pr: &Pr| pr.labels.iter().any(|l| labels.contains(&l.name));
    let mut keep: Vec<usize> = (0..prs.len())
        .filter(|&i| authors.is_empty() || authors.contains(&prs[i].author))
        .filter(|&i| labels.is_empty() || has_label(&prs[i]))
        .filter(|&i| quick.keeps(mark(&prs[i], me)))
        .filter(|&i| found(&prs[i], search))
        .collect();
    keep.sort_by(|&a, &b| compare(sort, me, &prs[a], &prs[b]));
    keep
}

/// Whether a search scope is `org:<name>`, `user:<name>` or `repo:<owner>/<name>`, the
/// qualifiers GitHub joins with OR.
pub fn is_scope(scope: &str) -> bool {
    let name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    match scope.split_once(':') {
        Some(("org" | "user", login)) => name(login),
        Some(("repo", repo)) => repo
            .split_once('/')
            .is_some_and(|(owner, repo)| name(owner) && name(repo)),
        _ => false,
    }
}

/// One entry of a PR's conversation, or a comment of a review thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub author: String,
    pub bot: bool,
    pub at: String,
    pub body: String,
    /// The verdict of a review; `None` for a comment.
    pub review: Option<ReviewState>,
    /// GitHub's id, which an edit or a delete names.
    pub id: String,
    pub kind: EntryKind,
    /// GitHub lets the viewer edit it.
    pub can_edit: bool,
    /// GitHub lets the viewer delete it.
    pub can_delete: bool,
}

/// What an entry is on GitHub, which picks the mutation that edits or deletes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryKind {
    Description,
    #[default]
    Comment,
    Review,
    LineComment,
}

/// The indexes of the entries under the description, newest first unless `oldest_first`.
/// Folded: at most three, picked by reviews first, then comments by people, then comments by
/// bots, the newest of each group first. Unfolded: all.
pub fn conversation(entries: &[Entry], unfolded: bool, oldest_first: bool) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..entries.len()).collect();
    if !unfolded {
        let group = |e: &Entry| match (e.review, e.bot) {
            (Some(_), _) => 0,
            (None, false) => 1,
            (None, true) => 2,
        };
        shown.sort_by(|&x, &y| {
            let (a, b) = (&entries[x], &entries[y]);
            group(a).cmp(&group(b)).then(b.at.cmp(&a.at))
        });
        shown.truncate(3);
    }
    shown.sort_by(|&x, &y| entries[x].at.cmp(&entries[y].at));
    if !oldest_first {
        shown.reverse();
    }
    shown
}

/// How many events the folded conversation shows.
const FOLDED_EVENTS: usize = 10;

/// One row of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineItem {
    /// A comment or a review with its text, by its index in the entries.
    Entry(usize),
    /// An event, by its index in the events.
    Event(usize),
}

/// The entries and the events under the description, in time order, newest first unless
/// `oldest_first`. A comment or a review shows as its entry only. Folded: the entries that
/// [`conversation`] picks and the newest [`FOLDED_EVENTS`] events.
pub fn timeline(
    entries: &[Entry],
    events: &[Event],
    unfolded: bool,
    oldest_first: bool,
) -> Vec<TimelineItem> {
    let has_entry = |e: &Event| {
        matches!(e.what, Happened::Comment | Happened::Review(_))
            && entries.iter().any(|x| x.author == e.who && x.at == e.at)
    };
    let mut shown: Vec<usize> = (0..events.len())
        .filter(|&i| !has_entry(&events[i]))
        .collect();
    shown.sort_by(|&a, &b| events[b].at.cmp(&events[a].at));
    if !unfolded {
        shown.truncate(FOLDED_EVENTS);
    }
    let entries_shown = conversation(entries, unfolded, true).into_iter();
    let mut items: Vec<(&str, TimelineItem)> = entries_shown
        .map(|i| (entries[i].at.as_str(), TimelineItem::Entry(i)))
        .chain(
            shown
                .into_iter()
                .map(|i| (events[i].at.as_str(), TimelineItem::Event(i))),
        )
        .collect();
    items.sort_by(|a, b| a.0.cmp(b.0));
    if !oldest_first {
        items.reverse();
    }
    items.into_iter().map(|(_, item)| item).collect()
}

/// The open PR of `prs` whose head branch is the base branch of `pr`: same repository, not from
/// a fork, the newest commit first. An empty branch name matches nothing.
pub fn base_pr<'a>(prs: &'a [Pr], pr: &Pr) -> Option<&'a Pr> {
    if pr.base_branch.is_empty() {
        return None;
    }
    prs.iter()
        .filter(|p| p.repo == pr.repo && !p.fork && p.id != pr.id)
        .filter(|p| p.head_branch == pr.base_branch)
        .max_by(|a, b| a.last_commit.cmp(&b.last_commit))
}

/// Seconds since 1970 of a GitHub time such as `2026-11-14T17:28:51Z`.
fn unix(iso: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 719_469;
    Some(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?)
}

/// "5m", "3h", "2d", "4mo" from a GitHub time to `now`, in seconds since 1970.
pub fn age(iso: &str, now: i64) -> String {
    let Some(t) = unix(iso) else {
        return String::new();
    };
    span(now - t)
}

/// "5m", "3h", "2d", "4mo" of `secs` seconds.
pub fn span(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        86_400..2_592_000 => format!("{}d", s / 86_400),
        _ => format!("{}mo", s / 2_592_000),
    }
}

/// The line of `lines`, a file's lines on one side in order, that holds the code a thread was
/// made on: the last line of `hunk` on the thread's side, `left` for the old one. Of the lines
/// that hold it, the one with the most of the hunk's lines just before it wins; a tie places
/// nothing.
pub fn relocate(hunk: &str, left: bool, lines: &[(u32, &str)]) -> Option<u32> {
    let other = if left { '+' } else { '-' };
    if hunk.lines().last()?.starts_with(other) {
        return None;
    }
    let side: Vec<&str> = hunk
        .lines()
        .filter(|l| !l.starts_with("@@") && !l.starts_with(other))
        .map(|l| l.get(1..).unwrap_or("").trim())
        .collect();
    let (target, before) = side.split_last()?;
    if target.is_empty() {
        return None;
    }
    let context = |i: usize| {
        before
            .iter()
            .rev()
            .zip(lines[..i].iter().rev())
            .zip(1..)
            .take_while(|((want, (n, text)), k)| *n + k == lines[i].0 && text.trim() == **want)
            .count()
    };
    let mut scores: Vec<(usize, u32)> = (0..lines.len())
        .filter(|&i| lines[i].1.trim() == *target)
        .map(|i| (context(i), lines[i].0))
        .collect();
    scores.sort_unstable_by_key(|s| std::cmp::Reverse(s.0));
    match scores.as_slice() {
        [(best, n), (next, _), ..] if best > next => Some(*n),
        [(_, n)] => Some(*n),
        _ => None,
    }
}

/// Whether `file` hides unchanged lines that its whole text can fill in.
pub fn fillable(file: &FileDiff) -> bool {
    let both_sides = matches!(file.status, FileStatus::Modified | FileStatus::Renamed);
    both_sides && !file.binary && !file.hunks.is_empty() && !file.expandable()
}

/// `file` with its unchanged lines filled in from `text`, its whole text at the head commit, so
/// every unchanged range can be expanded. None when the file has no lines to fill (added, deleted
/// or binary) or when `text` does not hold the lines its hunks show.
pub fn whole(file: &FileDiff, text: &str) -> Option<FileDiff> {
    if !fillable(file) {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let context = |n: usize| lines.get(n - 1).map(|t| (' ', *t, false));
    // Each line of the full patch: its mark, its text, and whether the file ends after it
    // without a line break.
    let mut rows = Vec::new();
    let mut next = 1;
    for h in &file.hunks {
        let first = (h.new_start + u32::from(h.new_count == 0)) as usize;
        for n in next..first {
            rows.push(context(n)?);
        }
        for l in &h.lines {
            if l.new
                .is_some_and(|n| lines.get(n as usize - 1) != Some(&l.text.as_str()))
            {
                return None;
            }
            let mark = match l.kind {
                LineKind::Context => ' ',
                LineKind::Added => '+',
                LineKind::Removed => '-',
            };
            rows.push((mark, l.text.as_str(), l.no_newline));
        }
        next = first + h.new_count as usize;
    }
    for n in next..=lines.len() {
        rows.push(context(n)?);
    }
    if next <= lines.len() && !text.ends_with('\n') {
        rows.last_mut()?.2 = true;
    }
    let count = |side: char| rows.iter().filter(|r| r.0 == ' ' || r.0 == side).count();
    let mut body = format!("@@ -1,{} +1,{} @@\n", count('-'), count('+'));
    for (mark, text, end) in &rows {
        body.push(*mark);
        body.push_str(text);
        body.push('\n');
        if *end {
            body.push_str("\\ No newline at end of file\n");
        }
    }
    let patch = file.patch();
    let head = &patch[..patch.find("\n@@")? + 1];
    let folded = parse(&format!("{head}{body}")).pop()?.fold(3);
    folded.expandable().then_some(folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Line 10 of a file of 20 lines changes.
    const ONE_CHANGE: &str = "diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -7,7 +7,7 @@
 line 7
 line 8
 line 9
-line 10
+line ten
 line 11
 line 12
 line 13
";

    fn head_text() -> String {
        (1..=20)
            .map(|i| match i {
                10 => "line ten\n".to_owned(),
                _ => format!("line {i}\n"),
            })
            .collect()
    }

    #[test]
    fn a_label_filter_keeps_the_prs_with_any_picked_label() {
        let label = |name: &str| Label {
            id: String::new(),
            name: name.into(),
            color: "d73a4a".into(),
        };
        let mut bug = pr("bug", "ann", "2026-01-03T00:00:00Z", &[]);
        bug.labels = vec![label("bug")];
        let mut urgent = pr("urgent", "ann", "2026-01-02T00:00:00Z", &[]);
        urgent.labels = vec![label("api"), label("urgent")];
        let plain = pr("plain", "ann", "2026-01-01T00:00:00Z", &[]);
        let prs = [bug, urgent, plain];
        let none = BTreeSet::new();
        let picked = BTreeSet::from(["bug".to_owned(), "urgent".to_owned()]);
        let shown = |labels| -> Vec<&str> {
            visible(&prs, "me", Quick::All, &none, labels, "", Sort::LastCommit)
                .into_iter()
                .map(|i| prs[i].id.as_str())
                .collect()
        };
        assert_eq!(shown(&picked), ["bug", "urgent"]);
        assert_eq!(shown(&none), ["bug", "urgent", "plain"]);
    }

    #[test]
    fn whole_fills_the_unchanged_lines_around_the_hunks() {
        let file = &parse(ONE_CHANGE)[0];
        let full = whole(file, &head_text()).unwrap();
        assert!(full.expandable());
        assert_eq!(full.hunks.len(), 1);
        assert_eq!(
            full.hunks[0].lines, file.hunks[0].lines,
            "the same lines as the patch"
        );
        let old = full.text(rune_kit::diff::Side::Old).unwrap();
        assert!(
            old.contains("line 10\n") && old.contains("line 20\n"),
            "{old}"
        );
    }

    #[test]
    fn whole_keeps_the_patch_when_the_text_does_not_hold_its_lines() {
        let file = &parse(ONE_CHANGE)[0];
        assert!(whole(file, &head_text().replace("line ten", "line 10")).is_none());
        assert!(whole(file, "line 1\n").is_none(), "a shorter text");
    }

    fn pr(id: &str, author: &str, last_commit: &str, reviews: &[(ReviewState, &str)]) -> Pr {
        Pr {
            id: id.into(),
            repo: "org/repo".into(),
            number: 1,
            title: id.into(),
            url: String::new(),
            author: author.into(),
            draft: false,
            head: "head".into(),
            last_commit: last_commit.into(),
            updated: String::new(),
            created: String::new(),
            additions: 0,
            deletions: 0,
            my_reviews: reviews
                .iter()
                .map(|&(state, commit)| MyReview {
                    state,
                    commit: commit.into(),
                })
                .collect(),
            ci: None,
            head_branch: String::new(),
            base_branch: String::new(),
            fork: false,
            mentions: Vec::new(),
            labels: Vec::new(),
        }
    }

    fn entry(author: &str, bot: bool, at: &str, review: Option<ReviewState>) -> Entry {
        Entry {
            author: author.into(),
            bot,
            at: at.into(),
            body: String::new(),
            review,
            ..Entry::default()
        }
    }

    #[test]
    fn authors_sort_by_their_newest_commit_not_their_oldest() {
        let prs = [
            pr("a1", "old", "2025-01-01T00:00:00Z", &[]),
            pr("b1", "busy", "2024-06-01T00:00:00Z", &[]),
            pr("b2", "busy", "2026-11-01T00:00:00Z", &[]),
            pr("c1", "mid", "2026-05-01T00:00:00Z", &[]),
        ];
        assert_eq!(author_chips(&prs, &BTreeSet::new()), ["busy", "mid", "old"]);
    }

    #[test]
    fn each_sort_orders_the_prs_and_the_groups() {
        let at = |day: u8| format!("2026-01-{day:02}T00:00:00Z");
        let listed = |id: &str, repo: &str, author: &str, days: [u8; 3], review| Pr {
            repo: repo.into(),
            last_commit: at(days[0]),
            updated: at(days[1]),
            created: at(days[2]),
            ..pr(id, author, "", review)
        };
        let prs = [
            // To review.
            listed("a", "r1", "ann", [3, 2, 2], &[]),
            // Yours.
            listed("b", "r2", "me", [4, 5, 3], &[]),
            // Approved at the head.
            listed(
                "c",
                "r1",
                "bob",
                [2, 4, 4],
                &[(ReviewState::Approved, "head")],
            ),
            // New commits since your request for changes.
            listed(
                "d",
                "r2",
                "cyd",
                [1, 3, 1],
                &[(ReviewState::ChangesRequested, "old")],
            ),
        ];
        let rows = |sort| {
            let shown = visible(
                &prs,
                "me",
                Quick::All,
                &BTreeSet::new(),
                &BTreeSet::new(),
                "",
                sort,
            );
            drawer_rows(&prs, &shown, &BTreeSet::new(), false, sort, "me")
                .into_iter()
                .map(|r| match r {
                    Row::Header { repo, .. } => repo,
                    Row::Pr(i) => prs[i].id.clone(),
                    Row::Thread(_) => unreachable!("no thread rows here"),
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(rows(Sort::LastCommit), "r2 b d r1 a c");
        assert_eq!(rows(Sort::Updated), "r2 b d r1 c a");
        assert_eq!(rows(Sort::Newest), "r1 c a r2 b d");
        assert_eq!(rows(Sort::Oldest), "r2 d b r1 a c");
        assert_eq!(rows(Sort::Status), "r1 a c r2 d b");
    }

    #[test]
    fn a_picked_author_without_open_prs_keeps_a_chip() {
        let prs = [pr("a1", "ann", "2026-01-01T00:00:00Z", &[])];
        let picked = BTreeSet::from(["ann".to_owned(), "gone".to_owned()]);
        assert_eq!(author_chips(&prs, &picked), ["ann", "gone"]);
    }

    #[test]
    fn a_push_after_my_review_brings_the_pr_back() {
        let reviewed = pr("p", "bob", "t", &[(ReviewState::Approved, "head")]);
        let pushed = pr("p", "bob", "t", &[(ReviewState::Approved, "older")]);
        assert_eq!(mark(&reviewed, "me"), Mark::Acted(ReviewState::Approved));
        assert_eq!(mark(&pushed, "me"), Mark::NewCommits(ReviewState::Approved));
        assert_eq!(mark(&pr("p", "me", "t", &[]), "me"), Mark::Mine);
    }

    #[test]
    fn a_reply_after_my_approval_keeps_the_approval_mark() {
        let replied = [
            (ReviewState::ChangesRequested, "older"),
            (ReviewState::Approved, "older"),
            (ReviewState::Commented, "head"),
        ];
        assert_eq!(
            mark(&pr("p", "bob", "t", &replied), "me"),
            Mark::Acted(ReviewState::Approved)
        );
        let only_replies = [
            (ReviewState::Commented, "older"),
            (ReviewState::Commented, "older"),
        ];
        assert_eq!(
            mark(&pr("p", "bob", "t", &only_replies), "me"),
            Mark::NewCommits(ReviewState::Commented)
        );
    }

    #[test]
    fn quick_filters_split_todo_from_acted_and_respect_authors() {
        let prs = [
            pr("todo", "bob", "2026-01-03", &[]),
            pr(
                "acted",
                "bob",
                "2026-01-02",
                &[(ReviewState::Commented, "head")],
            ),
            pr(
                "pushed",
                "ann",
                "2026-01-01",
                &[(ReviewState::Commented, "older")],
            ),
            pr("mine", "me", "2026-01-04", &[]),
        ];
        let none = BTreeSet::new();
        let ids = |v: Vec<usize>| {
            v.into_iter()
                .map(|i| prs[i].id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(visible(
                &prs,
                "me",
                Quick::ToReview,
                &none,
                &BTreeSet::new(),
                "",
                Sort::LastCommit
            )),
            ["todo", "pushed"]
        );
        assert_eq!(
            ids(visible(
                &prs,
                "me",
                Quick::ActedOn,
                &none,
                &BTreeSet::new(),
                "",
                Sort::LastCommit
            )),
            ["acted"]
        );
        assert_eq!(
            ids(visible(
                &prs,
                "me",
                Quick::All,
                &none,
                &none,
                "",
                Sort::LastCommit
            )),
            ["mine", "todo", "acted", "pushed"]
        );
        let ann = BTreeSet::from(["ann".to_owned()]);
        assert_eq!(
            ids(visible(
                &prs,
                "me",
                Quick::ToReview,
                &ann,
                &BTreeSet::new(),
                "",
                Sort::LastCommit
            )),
            ["pushed"]
        );
    }

    #[test]
    fn pr_search_matches_title_repo_number_and_author_inside_the_filters() {
        let mut fix = pr("fix", "bob", "2026-01-04", &[]);
        fix.title = "Fix the Résumé upload".into();
        let mut web = pr("web", "cat", "2026-01-03", &[]);
        web.repo = "acme/web".into();
        let mut numbered = pr("numbered", "bob", "2026-01-02", &[]);
        numbered.number = 4217;
        let mut acted = pr(
            "acted",
            "bob",
            "2026-01-01",
            &[(ReviewState::Commented, "head")],
        );
        acted.title = "Fix the login".into();
        let prs = [fix, web, numbered, acted];
        let none = BTreeSet::new();
        let found = |query: &str, authors: &BTreeSet<String>| {
            visible(
                &prs,
                "me",
                Quick::ToReview,
                authors,
                &none,
                query,
                Sort::LastCommit,
            )
            .into_iter()
            .map(|i| prs[i].id.as_str())
            .collect::<Vec<_>>()
        };
        assert_eq!(found("resume", &none), ["fix"]);
        assert_eq!(found("FIX upload", &none), ["fix"]);
        assert_eq!(found("acme/web", &none), ["web"]);
        assert_eq!(found("4217", &none), ["numbered"]);
        assert_eq!(found("#4217", &none), ["numbered"]);
        assert_eq!(found("cat", &none), ["web"]);
        assert_eq!(
            found("fix", &none),
            ["fix"],
            "the quick filter hides the acted PR"
        );
        let cat = BTreeSet::from(["cat".to_owned()]);
        assert!(found("fix", &cat).is_empty(), "the author chips hide bob");
        assert_eq!(found("  ", &none).len(), 3);
    }

    fn event(who: &str, at: &str, what: Happened) -> Event {
        Event {
            at: at.into(),
            who: who.into(),
            what,
        }
    }

    #[test]
    fn the_timeline_mixes_comments_and_events_by_time_and_shows_each_comment_once() {
        let entries = [
            entry("ann", false, "2026-01-02", None),
            entry("bob", false, "2026-01-04", Some(ReviewState::Approved)),
        ];
        let ci = Happened::Ci {
            name: "test".into(),
            passed: true,
            oid: "a".into(),
        };
        let commit = Happened::Commit {
            oid: "a".into(),
            headline: "x".into(),
        };
        let events = [
            event(
                "cyd",
                "2026-01-05",
                Happened::Review(ReviewState::Commented),
            ),
            event("bob", "2026-01-04", Happened::Review(ReviewState::Approved)),
            event("", "2026-01-03", ci),
            event("ann", "2026-01-02", Happened::Comment),
            event("ann", "2026-01-01", commit),
        ];
        let oldest = [
            TimelineItem::Event(4),
            TimelineItem::Entry(0),
            TimelineItem::Event(2),
            TimelineItem::Entry(1),
            TimelineItem::Event(0),
        ];
        assert_eq!(timeline(&entries, &events, true, true), oldest);
        let mut newest = oldest.to_vec();
        newest.reverse();
        assert_eq!(timeline(&entries, &events, true, false), newest);
    }

    #[test]
    fn a_folded_timeline_keeps_the_picked_comments_and_the_newest_events() {
        let entries = [entry(
            "ann",
            false,
            "2026-01-01",
            Some(ReviewState::ChangesRequested),
        )];
        let commit = || Happened::Commit {
            oid: "a".into(),
            headline: "x".into(),
        };
        let events: Vec<Event> = (10..30)
            .map(|day| event("bob", &format!("2026-01-{day}"), commit()))
            .collect();
        let want: Vec<TimelineItem> = std::iter::once(TimelineItem::Entry(0))
            .chain((10..20).map(TimelineItem::Event))
            .collect();
        assert_eq!(timeline(&entries, &events, false, true), want);
    }

    #[test]
    fn conversation_puts_reviews_and_people_before_bots() {
        let entries = [
            entry("ci", true, "2026-01-01", None),
            entry(
                "ann",
                false,
                "2026-01-02",
                Some(ReviewState::ChangesRequested),
            ),
            entry("bob", false, "2026-01-03", None),
            entry("cat", false, "2026-01-04", None),
            entry("ci", true, "2026-01-05", None),
        ];
        let at = |v: Vec<usize>| {
            v.iter()
                .map(|&n| entries[n].at.as_str())
                .collect::<Vec<_>>()
        };
        let folded = ["2026-01-04", "2026-01-03", "2026-01-02"];
        assert_eq!(at(conversation(&entries, false, false)), folded);
        let oldest: Vec<&str> = folded.iter().rev().copied().collect();
        assert_eq!(at(conversation(&entries, false, true)), oldest);
        let in_time_order: Vec<&str> = entries.iter().map(|e| e.at.as_str()).collect();
        assert_eq!(at(conversation(&entries, true, true)), in_time_order);
        let newest: Vec<&str> = in_time_order.iter().rev().copied().collect();
        assert_eq!(at(conversation(&entries, true, false)), newest);
    }

    #[test]
    fn scopes_accept_only_owner_and_repo_qualifiers() {
        for scope in [
            "org:acme",
            "user:bob-1",
            "repo:acme/api.rs",
            "repo:acme/my_api",
        ] {
            assert!(is_scope(scope), "{scope}");
        }
        for scope in [
            "involves:@me",
            "review-requested:@me",
            "is:pr",
            "acme",
            "org:",
            "repo:acme",
            "repo:acme/",
            "repo:a/b/c",
            "user:bob/x",
            "org:acme is:draft",
        ] {
            assert!(!is_scope(scope), "{scope}");
        }
    }

    #[test]
    fn github_times_convert_to_unix_seconds() {
        assert_eq!(unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix("2026-11-14T17:28:51Z"), Some(1_794_677_331));
    }

    #[test]
    fn the_base_pr_is_the_open_pr_of_the_same_repo_whose_head_is_the_base_branch() {
        let at = |id: &str, repo: &str, head: &str, base: &str, fork: bool, when: &str| Pr {
            repo: repo.into(),
            head_branch: head.into(),
            base_branch: base.into(),
            fork,
            ..pr(id, "ann", when, &[])
        };
        let prs = [
            at(
                "top",
                "org/repo",
                "ann/step-2",
                "ann/step-1",
                false,
                "2026-11-01",
            ),
            at(
                "older",
                "org/repo",
                "ann/step-1",
                "main",
                false,
                "2026-11-02",
            ),
            at(
                "newer",
                "org/repo",
                "ann/step-1",
                "main",
                false,
                "2026-11-03",
            ),
            at("fork", "org/repo", "ann/step-1", "main", true, "2026-11-09"),
            at(
                "other",
                "org/web",
                "ann/step-1",
                "main",
                false,
                "2026-11-09",
            ),
            at("fork-main", "org/repo", "main", "main", true, "2026-11-09"),
            at("no-base", "org/repo", "ann/x", "", false, "2026-11-01"),
            at("no-head", "org/repo", "", "main", false, "2026-11-01"),
        ];
        let base = |i: usize| base_pr(&prs, &prs[i]).map(|p| p.id.as_str());
        assert_eq!(
            base(0),
            Some("newer"),
            "the newest of two, no fork, same repo"
        );
        assert_eq!(base(1), None, "a fork whose head branch is main is no base");
        assert_eq!(base(6), None, "an empty branch name matches nothing");
    }

    #[test]
    fn relocate_finds_the_one_line_that_holds_the_code() {
        let hunk = "@@ -1,4 +1,4 @@\n fn cap() {\n-    let n = 2;\n+    let n = 4;\n     n * size";
        let moved = [
            (10, "fn cap() {"),
            (11, "    let n = 4;"),
            (12, "    n * size"),
        ];
        assert_eq!(
            relocate(hunk, false, &moved),
            Some(12),
            "the line moved down"
        );
        let twice = [
            (3, "    let n = 9;"),
            (4, "    n * size"),
            (20, "    let n = 4;"),
            (21, "    n * size"),
        ];
        assert_eq!(
            relocate(hunk, false, &twice),
            Some(21),
            "the line before breaks the tie"
        );
        let tie = [(3, "    n * size"), (9, "    n * size")];
        assert_eq!(
            relocate(hunk, false, &tie),
            None,
            "two equal matches place nothing"
        );
        let gone = [(10, "fn cap() {"), (11, "    n * size * 2")];
        assert_eq!(
            relocate(hunk, false, &gone),
            None,
            "an edited line places nothing"
        );
        let gap = [
            (5, "    let n = 4;"),
            (40, "    n * size"),
            (60, "    n * size"),
        ];
        assert_eq!(
            relocate(hunk, false, &gap),
            None,
            "lines apart in the file are no context"
        );
        let old = [(30, "fn cap() {"), (31, "    let n = 2;")];
        assert_eq!(
            relocate("@@ -1,2 +1,2 @@\n fn cap() {\n-    let n = 2;", true, &old),
            Some(31),
            "a thread on the old side matches the old lines"
        );
        assert_eq!(
            relocate("@@ -1,2 +1,1 @@\n fn cap() {\n-    let n = 2;", false, &old),
            None,
            "a hunk that ends on the other side holds no line of this side"
        );
    }
}
