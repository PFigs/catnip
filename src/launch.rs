//! Launch actions: a command for a PR, run in the terminal the user's launcher opens, in a
//! worktree of the PR.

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
    pub checkout: PathBuf,
}

/// The launch settings as the Settings dialog edits them.
pub struct Editor {
    pub launcher: TextEdit,
    /// The name, key, command and prompt of each action.
    pub actions: Vec<[TextEdit; 4]>,
    /// The repository and its checkout folder, one pair per row.
    pub checkouts: Vec<[TextEdit; 2]>,
    pub error: Option<String>,
}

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
        for [name, key, command, prompt] in self.actions.iter().map(|row| row.each_ref().map(text))
        {
            if [&name, &key, &command, &prompt]
                .iter()
                .all(|t| t.is_empty())
            {
                continue;
            }
            if let Err(e) = check_key(&key, &mut keys) {
                self.error = Some(e);
                return false;
            }
            actions.push(Action {
                name,
                key,
                command,
                prompt,
            });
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
        _ => field(key).map(|v| quote(&v)),
    })
}

/// `path` with a leading `~` read as the home folder.
pub fn home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{start, worktree};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{Job, line};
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
    fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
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

    /// Keeps `.catnip/` out of the untracked files of the checkout.
    fn exclude(checkout: &Path) -> Result<(), String> {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let info = PathBuf::from(git(checkout, &args)?).join("info");
        let file = info.join("exclude");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if text.lines().any(|l| l.trim() == ".catnip/") {
            return Ok(());
        }
        let gap = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        std::fs::create_dir_all(&info)
            .and_then(|_| std::fs::write(&file, format!("{text}{gap}.catnip/\n")))
            .map_err(|e| format!("Can't write {}: {e}", file.display()))
    }

    /// The worktree of `pr` under `checkout`, made from the PR head when it is missing. An
    /// existing one stays as it is, so the work in it is kept.
    pub fn worktree(checkout: &Path, pr: &Pr) -> Result<PathBuf, String> {
        let dir = checkout.join(".catnip").join(&pr.head_branch);
        if dir.exists() {
            return Ok(dir);
        }
        exclude(checkout)?;
        let head = format!("pull/{}/head", pr.number);
        git(checkout, &["fetch", "--quiet", "origin", &head])?;
        let path = dir.to_string_lossy();
        git(
            checkout,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                &path,
                "FETCH_HEAD",
            ],
        )?;
        Ok(dir)
    }

    /// Makes the worktree and runs the launcher in it. The error is the last line the
    /// launcher wrote, when it fails at once.
    pub fn start(job: &Job) -> Result<(), String> {
        let dir = worktree(&job.checkout, &job.pr)?;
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

    /// A repo whose PR 1 head sits at `refs/pull/1/head`, as on GitHub, and a clone of it.
    /// Returns the origin, the clone and the head commit.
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
        git(&origin, &["reset", "--quiet", "--hard", "HEAD~1"]);
        let clone = root.join("clone");
        git(&root, &["clone", "--quiet", "origin", "clone"]);
        (origin, clone, head)
    }

    #[test]
    fn a_launch_makes_a_worktree_of_the_pr_head() {
        let (_, clone, head) = checkout("make");
        let dir = worktree(&clone, &pr("t")).unwrap();
        assert_eq!(dir, clone.join(".catnip/feat/x"));
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            git(&clone, &["status", "--porcelain"]),
            "",
            "the worktree is not excluded"
        );
    }

    #[test]
    fn a_second_launch_reuses_the_worktree() {
        let (origin, clone, _) = checkout("reuse");
        let dir = worktree(&clone, &pr("t")).unwrap();
        std::fs::write(dir.join("notes.txt"), "work").unwrap();
        // A second fetch would fail now.
        git(&origin, &["update-ref", "-d", "refs/pull/1/head"]);
        assert_eq!(worktree(&clone, &pr("t")).unwrap(), dir);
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
}
