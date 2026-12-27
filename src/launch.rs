//! Launch actions: a command for a PR, run in the terminal the user's launcher opens, in a
//! worktree of the PR.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rune::{Chord, TextEdit};
use serde::{Deserialize, Serialize};

use crate::keys;
use crate::model::Pr;
use crate::store::Settings;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Action {
    pub name: String,
    /// A key such as `alt+r`, or empty for none.
    pub key: String,
    pub command: String,
    pub prompt: String,
}

/// What a launch needs, taken off the UI thread.
#[derive(Clone, Debug)]
pub struct Job {
    pub launcher: String,
    pub action: Action,
    pub pr: Pr,
    pub source: Source,
    /// The folder of the worktrees, and of the clones Catnip makes.
    pub root: PathBuf,
}

/// Where the code of a PR comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A checkout of the user's.
    Checkout(PathBuf),
    /// A clone of this URL, which Catnip makes in the folder of the repo under the root.
    Clone(String),
}

/// The folder of the worktrees, and of the clones Catnip makes.
pub const ROOT: &str = "~/.catnip";

/// The launch settings as the Settings dialog edits them.
pub struct Editor {
    pub launcher: TextEdit,
    /// The name, key, command and prompt of each action.
    pub actions: Vec<[TextEdit; 4]>,
    /// The repository and its checkout folder, one pair per row.
    pub checkouts: Vec<[TextEdit; 2]>,
    pub error: Option<String>,
}

/// The placeholders of the launcher and of an action, with what each one gives.
pub const PLACEHOLDERS: [(&str, &str); 13] = [
    (
        "{command}",
        "The command of the action, as words. For the launcher.",
    ),
    (
        "{quoted_command}",
        "The command as one word, for a launcher that takes a shell line.",
    ),
    ("{label}", "The repo, PR and action, such as api#12 Review."),
    ("{dir}", "The worktree of the PR."),
    ("{prompt}", "The prompt of the action. For the command."),
    ("{url}", "The link to the PR."),
    ("{repo}", "The repo as owner/repo."),
    ("{name}", "The repo without its owner."),
    ("{number}", "The PR number."),
    ("{title}", "The PR title."),
    ("{author}", "The PR author."),
    ("{branch}", "The branch of the PR."),
    ("{base}", "The branch the PR merges into."),
];

/// Launchers to start from, by the terminal they open.
pub const EXAMPLES: [(&str, &str); 4] = [
    (
        "herdr, in a new workspace",
        "p=$(herdr workspace create --cwd {dir} --label {label} --focus | jq -r .result.root_pane.pane_id) && herdr pane run \"$p\" {quoted_command}",
    ),
    ("kitty", "kitty --title {label} {command}"),
    ("WezTerm", "wezterm start --cwd {dir} -- {command}"),
    (
        "tmux, in a new window",
        "tmux new-window -c {dir} -n {label} {quoted_command}",
    ),
];

impl Editor {
    pub fn new(settings: &Settings) -> Self {
        let actions = settings
            .actions
            .iter()
            .map(|a| [&a.name, &a.key, &a.command, &a.prompt].map(|t| TextEdit::new(t.as_str())));
        let checkouts = settings.checkouts.iter();
        Editor {
            launcher: TextEdit::new(settings.launcher.as_str()),
            actions: actions.collect(),
            checkouts: checkouts
                .map(|(r, p)| [TextEdit::new(r.as_str()), TextEdit::new(p.as_str())])
                .collect(),
            error: None,
        }
    }

    /// Writes the edits into `settings`, or keeps them out and says what is wrong. Empty rows
    /// drop out.
    pub fn save(&mut self, settings: &mut Settings) -> bool {
        let text = |e: &TextEdit| e.text.trim().to_owned();
        let mut actions = Vec::new();
        let mut keys = Vec::new();
        for a in (0..self.actions.len()).map(|i| self.action(i)) {
            if a == Action::default() {
                continue;
            }
            if let Err(e) = check_key(&a.key, &mut keys) {
                self.error = Some(e);
                return false;
            }
            actions.push(a);
        }
        let checkouts = self.checkouts.iter().map(|row| row.each_ref().map(text));
        settings.checkouts = checkouts
            .filter(|[r, p]| !r.is_empty() && !p.is_empty())
            .map(|[r, p]| (r, p))
            .collect();
        settings.launcher = text(&self.launcher);
        settings.actions = actions;
        self.error = None;
        true
    }

    /// Action `i` as its fields read now.
    fn action(&self, i: usize) -> Action {
        let [name, key, command, prompt] =
            self.actions[i].each_ref().map(|e| e.text.trim().to_owned());
        Action {
            name,
            key,
            command,
            prompt,
        }
    }

    /// The shell line that action `i` runs for `pr` once saved.
    pub fn preview(&self, i: usize, pr: &Pr) -> String {
        let dir = folder(&home(ROOT), pr);
        line(self.launcher.text.trim(), &self.action(i), pr, &dir)
    }
}

/// Refuses a key that does not parse, that the key sheet lists, or that an action in `used`
/// already has. An empty key is no key.
fn check_key(key: &str, used: &mut Vec<Chord>) -> Result<(), String> {
    if key.is_empty() {
        return Ok(());
    }
    let chord =
        Chord::parse(key).map_err(|_| format!("\"{key}\" is not a key. Write it as alt+r."))?;
    if keys::listed(&chord) || used.contains(&chord) {
        return Err(format!("{key} already does something. Pick another key."));
    }
    used.push(chord);
    Ok(())
}

/// `value` as one `sh` word.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// `template` with each `{name}` that `value` knows replaced. Other braces stay, so `${HOME}`
/// still reaches the shell.
fn fill(template: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let known = after
            .find('}')
            .and_then(|close| Some((close, value(&after[..close])?)));
        match known {
            Some((close, v)) => {
                out.push_str(&v);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

/// The shell line that opens `action` for `pr` in `dir`. Each value is one quoted word; the
/// prompt goes into the command, and the command goes into the launcher as its own words.
pub fn line(launcher: &str, action: &Action, pr: &Pr, dir: &Path) -> String {
    let name = pr.repo.rsplit('/').next().unwrap_or(&pr.repo);
    let label = format!("{name}#{} {}", pr.number, action.name);
    let field = |key: &str| {
        Some(match key {
            "repo" => pr.repo.clone(),
            "name" => name.to_owned(),
            "number" => pr.number.to_string(),
            "url" => pr.url.clone(),
            "title" => pr.title.clone(),
            "author" => pr.author.clone(),
            "branch" => pr.head_branch.clone(),
            "base" => pr.base_branch.clone(),
            "dir" => dir.display().to_string(),
            "label" => label.clone(),
            _ => return None,
        })
    };
    let prompt = fill(&action.prompt, field);
    let command = fill(&action.command, |key| match key {
        "prompt" => Some(quote(&prompt)),
        _ => field(key).map(|v| quote(&v)),
    });
    fill(launcher, |key| match key {
        "command" => Some(command.clone()),
        "quoted_command" => Some(quote(&command)),
        _ => field(key).map(|v| quote(&v)),
    })
}

/// Where the code of `repo` comes from: the checkout of the user, or else a clone from GitHub.
pub fn source(checkouts: &BTreeMap<String, String>, repo: &str) -> Source {
    match checkouts.get(repo) {
        Some(checkout) => Source::Checkout(home(checkout)),
        None => Source::Clone(format!("https://github.com/{repo}.git")),
    }
}

/// The worktree folder of `pr` under `root`.
pub fn folder(root: &Path, pr: &Pr) -> PathBuf {
    root.join(&pr.repo).join(&pr.head_branch)
}

/// `path` with a leading `~` read as the home folder.
pub fn home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{git, start, worktree};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{Job, Source, folder, line};
    use crate::model::Pr;

    /// How long a launcher has to fail before its launch counts as started. A launcher that
    /// runs the terminal itself, such as `kitty -e`, keeps going past it.
    const SETTLE: Duration = Duration::from_secs(3);

    fn last_line(bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let line = text.lines().rev().find(|l| !l.trim().is_empty());
        line.unwrap_or("it gave no reason").trim().to_owned()
    }

    /// Runs git in `dir`. The error is the last line git wrote.
    pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Can't run git: {e}"))?;
        match out.status.success() {
            true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
            false => Err(format!("git {}: {}", args[0], last_line(&out.stderr))),
        }
    }

    /// The git repo that the worktrees of `pr` come from: the checkout of the user, or the
    /// clone of Catnip, made when it is missing.
    fn repo(root: &Path, source: &Source, pr: &Pr) -> Result<PathBuf, String> {
        let url = match source {
            Source::Checkout(dir) => return Ok(dir.clone()),
            Source::Clone(url) => url,
        };
        let parent = root.join(&pr.repo);
        let dir = parent.join(".repo");
        if !dir.exists() {
            std::fs::create_dir_all(&parent)
                .map_err(|e| format!("Can't make {}: {e}", parent.display()))?;
            git(
                &parent,
                &["clone", "--quiet", "--no-checkout", url, ".repo"],
            )?;
        }
        Ok(dir)
    }

    /// The worktree of `pr` under `root`, made when it is missing, on the PR branch and
    /// tracking it. A local branch that is only behind moves up to the PR. A fork PR, whose
    /// branch is not on `origin`, gets its head detached. An existing worktree stays as it is,
    /// so the work in it is kept.
    pub fn worktree(root: &Path, source: &Source, pr: &Pr) -> Result<PathBuf, String> {
        let dir = folder(root, pr);
        if dir.exists() {
            return Ok(dir);
        }
        let checkout = &repo(root, source, pr)?;
        let path = dir.to_string_lossy();
        if pr.fork {
            let head = format!("pull/{}/head", pr.number);
            git(checkout, &["fetch", "--quiet", "origin", &head])?;
            let add = [
                "worktree",
                "add",
                "--quiet",
                "--detach",
                &path,
                "FETCH_HEAD",
            ];
            return git(checkout, &add).map(|_| dir.clone());
        }
        let branch = pr.head_branch.as_str();
        let tracking = format!("origin/{branch}");
        let refspec = format!("+refs/heads/{branch}:refs/remotes/{tracking}");
        git(checkout, &["fetch", "--quiet", "origin", &refspec])?;
        let local = format!("refs/heads/{branch}");
        if git(checkout, &["show-ref", "--verify", "--quiet", &local]).is_ok() {
            git(checkout, &["worktree", "add", "--quiet", &path, branch])?;
            // A branch with commits of its own stays where it is.
            let _ = git(&dir, &["merge", "--ff-only", "--quiet", &tracking]);
        } else {
            let add = [
                "worktree", "add", "--quiet", "--track", "-b", branch, &path, &tracking,
            ];
            git(checkout, &add)?;
        }
        Ok(dir)
    }

    /// Makes the worktree and runs the launcher in it. The error is the last line the
    /// launcher wrote, when it fails at once.
    pub fn start(job: &Job) -> Result<(), String> {
        let dir = worktree(&job.root, &job.source, &job.pr)?;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(line(&job.launcher, &job.action, &job.pr, &dir))
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Can't start the launcher: {e}"))?;
        let started = Instant::now();
        while started.elapsed() < SETTLE {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(status) if status.success() => return Ok(()),
                Some(_) => {
                    let out = child.wait_with_output().map_err(|e| e.to_string())?;
                    return Err(format!("The launcher failed: {}", last_line(&out.stderr)));
                }
                None => thread::sleep(Duration::from_millis(50)),
            }
        }
        thread::spawn(move || child.wait_with_output());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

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

    /// A repo whose PR 1 head sits on branch `feat/x` and at `refs/pull/1/head`, as on GitHub,
    /// and a clone of it. Returns the origin, the clone and the head commit.
    fn checkout(tag: &str) -> (PathBuf, PathBuf, String) {
        let root = std::env::temp_dir().join(format!("catnip-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let origin = root.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--quiet"]);
        git(
            &origin,
            &["commit", "--quiet", "--allow-empty", "-m", "base"],
        );
        git(&origin, &["commit", "--quiet", "--allow-empty", "-m", "pr"]);
        let head = git(&origin, &["rev-parse", "HEAD"]);
        git(&origin, &["update-ref", "refs/pull/1/head", &head]);
        git(&origin, &["branch", "feat/x", &head]);
        git(&origin, &["reset", "--quiet", "--hard", "HEAD~1"]);
        let clone = root.join("clone");
        git(&root, &["clone", "--quiet", "origin", "clone"]);
        (origin, clone, head)
    }

    /// The checkout `clone` as the source of a launch.
    fn mine(clone: &Path) -> Source {
        Source::Checkout(clone.to_path_buf())
    }

    /// The root of the worktrees, next to the clone.
    fn home_of(clone: &Path) -> PathBuf {
        clone.with_file_name("home")
    }

    #[test]
    fn a_launch_makes_a_worktree_on_the_pr_branch() {
        let (_, clone, head) = checkout("make");
        // Tracking holds even when git would not set it up by itself.
        git(&clone, &["config", "branch.autoSetupMerge", "false"]);
        let root = home_of(&clone);
        let dir = worktree(&root, &mine(&clone), &pr("t")).unwrap();
        assert_eq!(dir, root.join("acme/api/feat/x"));
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            git(&dir, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
            "origin/feat/x"
        );
    }

    #[test]
    fn a_repo_with_no_checkout_is_cloned_once() {
        let (origin, clone, head) = checkout("clone");
        git(&origin, &["branch", "feat/y", &head]);
        let root = home_of(&clone);
        let source = Source::Clone(origin.to_string_lossy().into_owned());
        let y = Pr {
            head_branch: "feat/y".into(),
            ..pr("t")
        };
        for pr in [pr("t"), y] {
            let dir = worktree(&root, &source, &pr).unwrap();
            assert_eq!(
                git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
                pr.head_branch
            );
            assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        }
        assert!(root.join("acme/api/.repo").is_dir());
    }

    #[test]
    fn a_local_branch_behind_the_pr_moves_up_to_it() {
        let (_, clone, head) = checkout("behind");
        git(&clone, &["branch", "--no-track", "feat/x", "HEAD"]);
        let dir = worktree(&home_of(&clone), &mine(&clone), &pr("t")).unwrap();
        assert_eq!(git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "feat/x");
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn a_fork_pr_gets_its_head_detached() {
        let (origin, clone, head) = checkout("fork");
        git(&origin, &["branch", "-D", "feat/x"]);
        let fork = Pr {
            fork: true,
            ..pr("t")
        };
        let dir = worktree(&home_of(&clone), &mine(&clone), &fork).unwrap();
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    }

    #[test]
    fn a_second_launch_reuses_the_worktree() {
        let (origin, clone, _) = checkout("reuse");
        let dir = worktree(&home_of(&clone), &mine(&clone), &pr("t")).unwrap();
        std::fs::write(dir.join("notes.txt"), "work").unwrap();
        // A second fetch would fail now.
        git(&origin, &["branch", "-D", "feat/x"]);
        assert_eq!(
            worktree(&home_of(&clone), &mine(&clone), &pr("t")).unwrap(),
            dir
        );
        assert!(dir.join("notes.txt").exists());
    }

    fn pr(title: &str) -> Pr {
        Pr {
            id: "PR_1".into(),
            repo: "acme/api".into(),
            number: 1,
            title: title.into(),
            url: "https://github.com/acme/api/pull/1".into(),
            author: "ann".into(),
            draft: false,
            head: String::new(),
            last_commit: String::new(),
            updated: String::new(),
            created: String::new(),
            additions: 0,
            deletions: 0,
            my_reviews: Vec::new(),
            ci: None,
            head_branch: "feat/x".into(),
            base_branch: "main".into(),
            fork: false,
            mentions: Vec::new(),
            labels: Vec::new(),
        }
    }

    fn action(command: &str, prompt: &str) -> Action {
        Action {
            name: "Review".into(),
            key: String::new(),
            command: command.into(),
            prompt: prompt.into(),
        }
    }

    /// The words `sh` splits `line` into.
    fn words(line: &str) -> Vec<String> {
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("for w in {line}; do printf '%s\\n' \"$w\"; done"))
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(Into::into)
            .collect()
    }

    #[test]
    fn a_value_with_shell_characters_stays_one_word() {
        let title = r#"it's "done"; rm -rf ~ $HOME `id`"#;
        let line = line(
            "{title} {repo}",
            &action("", ""),
            &pr(title),
            Path::new("/w"),
        );
        assert_eq!(words(&line), [title, "acme/api"]);
    }

    #[test]
    fn the_launcher_gets_the_command_as_words() {
        let a = action("claude --model opus {prompt}", "Review {url} on {branch}");
        let line = line("{label} {command}", &a, &pr("t"), Path::new("/w"));
        assert_eq!(
            words(&line),
            [
                "api#1 Review",
                "claude",
                "--model",
                "opus",
                "Review https://github.com/acme/api/pull/1 on feat/x",
            ]
        );
    }

    #[test]
    fn the_quoted_command_is_one_word_that_reads_back_as_the_command() {
        let prompt = r#"Review {url}; "now" $HOME `id`"#;
        let line = line(
            "{quoted_command}",
            &action("claude {prompt}", prompt),
            &pr("t"),
            Path::new("/w"),
        );
        let one = words(&line);
        assert_eq!(one.len(), 1);
        let url = r#"Review https://github.com/acme/api/pull/1; "now" $HOME `id`"#;
        assert_eq!(words(&one[0]), ["claude", url]);
    }

    #[test]
    fn the_preview_is_the_line_a_launch_runs() {
        let mut e = Editor::new(&Settings::default());
        e.launcher = TextEdit::new("run {dir} {command}");
        e.actions
            .push(["Review", "", "claude {prompt}", "Review {url}"].map(TextEdit::new));
        let a = action("claude {prompt}", "Review {url}");
        let dir = home("~/.catnip/acme/api/feat/x");
        assert_eq!(
            e.preview(0, &pr("t")),
            line("run {dir} {command}", &a, &pr("t"), &dir)
        );
    }
}
