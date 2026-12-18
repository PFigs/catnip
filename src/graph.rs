//! The PR graph: which PR waits on which, from stacks and from links in PR bodies, drawn as a
//! mermaid flowchart.

use std::fmt::Write;

use crate::model::{self, Ci, Pr};

/// The words that start the links of a PR body.
const PHRASES: [&str; 4] = ["depends on", "stacked on", "requires", "blocked by"];
/// The characters of a title that a node label keeps.
const LABEL: usize = 40;

/// Why one PR waits on another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Its base branch is the head branch of the other.
    Stack,
    /// Its body says it depends on the other.
    Mention,
}

/// The PRs a PR body says it waits on, as `(owner/repo, number)`: a line with "depends on",
/// "stacked on", "requires" or "blocked by", then `#12`, `owner/repo#12` or a PR link. A bare
/// `#12` is a PR of `repo`.
pub fn mentions(body: &str, repo: &str) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    for line in body.lines() {
        let lower = line.to_ascii_lowercase();
        let ends = PHRASES
            .iter()
            .filter_map(|p| Some(lower.find(p)? + p.len()));
        let Some(start) = ends.min() else {
            continue;
        };
        let words = line[start..].split(|c: char| c.is_whitespace() || "[](),;".contains(c));
        for word in words {
            let word = word.trim_end_matches(['.', ':', '!', '?']);
            if let Some(r) = reference(word, repo).filter(|r| !found.contains(r)) {
                found.push(r);
            }
        }
    }
    found
}

/// `#12`, `owner/repo#12` or a PR link as `(owner/repo, 12)`.
fn reference(word: &str, repo: &str) -> Option<(String, u64)> {
    let word = match word.strip_prefix("https://github.com/") {
        Some(path) => path.replacen("/pull/", "#", 1),
        None => word.to_owned(),
    };
    let (owner_repo, number) = word.split_once('#')?;
    let number = number.parse().ok()?;
    match owner_repo {
        "" => Some((repo.to_owned(), number)),
        r if r.split('/').count() == 2 => Some((r.to_owned(), number)),
        _ => None,
    }
}

/// Each `(from, to, link)`: the PR at index `to` waits on the PR at index `from`.
pub fn edges(prs: &[Pr]) -> Vec<(usize, usize, Link)> {
    let mut out: Vec<(usize, usize, Link)> = Vec::new();
    for (to, pr) in prs.iter().enumerate() {
        let base = model::base_pr(prs, pr);
        if let Some(from) = base.and_then(|b| prs.iter().position(|p| std::ptr::eq(p, b))) {
            out.push((from, to, Link::Stack));
        }
        for (repo, number) in &pr.mentions {
            let from = prs
                .iter()
                .position(|p| p.number == *number && p.repo.eq_ignore_ascii_case(repo));
            if let Some(from) =
                from.filter(|&f| f != to && !out.iter().any(|e| (e.0, e.1) == (f, to)))
            {
                out.push((from, to, Link::Mention));
            }
        }
    }
    out
}

/// The mermaid class of a node with CI state `ci`.
pub fn ci_class(ci: Ci) -> &'static str {
    match ci {
        Ci::Passes => "passes",
        Ci::Fails => "fails",
        Ci::Runs => "runs",
    }
}

/// `title` cut to [`LABEL`] characters, without the quote that would end a mermaid label.
fn label(title: &str) -> String {
    let cut: String = title
        .chars()
        .take(LABEL)
        .collect::<String>()
        .replace('"', "'");
    match title.chars().count() > LABEL {
        true => format!("{cut}…"),
        false => cut,
    }
}

/// The graph as a mermaid flowchart, one box per repo, with each node in the class of its CI
/// state and linked to its PR; and the count of PRs left out because they link to no PR.
/// None when no PR links to another.
pub fn flowchart(prs: &[Pr]) -> Option<(String, usize)> {
    let edges = edges(prs);
    let mut shown: Vec<usize> = edges.iter().flat_map(|e| [e.0, e.1]).collect();
    shown.sort_unstable();
    shown.dedup();
    if shown.is_empty() {
        return None;
    }
    let mut repos: Vec<&str> = shown.iter().map(|&i| prs[i].repo.as_str()).collect();
    repos.sort_unstable();
    repos.dedup();
    let mut src = String::from("flowchart LR\n");
    for (r, repo) in repos.iter().enumerate() {
        let _ = writeln!(src, "  subgraph r{r} [\"{repo}\"]");
        for &i in shown.iter().filter(|&&i| prs[i].repo == *repo) {
            let _ = writeln!(
                src,
                "    p{i}[\"#{} {}\"]",
                prs[i].number,
                label(&prs[i].title)
            );
        }
        src.push_str("  end\n");
    }
    for (from, to, link) in &edges {
        let arrow = match link {
            Link::Stack => "-->",
            Link::Mention => "-.->",
        };
        let _ = writeln!(src, "  p{from} {arrow} p{to}");
    }
    for &i in &shown {
        if let Some(ci) = prs[i].ci {
            let _ = writeln!(src, "  class p{i} {}", ci_class(ci));
        }
        let _ = writeln!(src, "  click p{i} \"{}\"", prs[i].url);
    }
    Some((src, prs.len() - shown.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(id: &str, repo: &str, number: u64) -> Pr {
        Pr {
            id: id.into(),
            repo: repo.into(),
            number,
            title: id.into(),
            url: String::new(),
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
            head_branch: format!("{id}-branch"),
            base_branch: "main".into(),
            fork: false,
            mentions: Vec::new(),
            labels: Vec::new(),
        }
    }

    #[test]
    fn a_body_gives_its_mentions() {
        let body = "Depends on #3 and acme/web#4.\n\
            Stacked on https://github.com/acme/lib/pull/5\n\
            See #9 for the context.\n\
            BLOCKED BY [#6](https://github.com/acme/api/pull/6)";
        let found = mentions(body, "acme/api");
        let want = [
            ("acme/api", 3),
            ("acme/web", 4),
            ("acme/lib", 5),
            ("acme/api", 6),
        ];
        assert_eq!(found, want.map(|(r, n)| (r.to_owned(), n)));
    }

    #[test]
    fn a_stack_is_a_stack_edge() {
        let base = pr("base", "acme/api", 1);
        let top = Pr {
            base_branch: "base-branch".into(),
            ..pr("top", "acme/api", 2)
        };
        assert_eq!(edges(&[base, top]), [(0, 1, Link::Stack)]);
    }

    #[test]
    fn a_mention_is_an_edge_across_repos() {
        let web = pr("web", "acme/web", 3);
        let api = Pr {
            mentions: vec![("acme/web".into(), 3)],
            labels: Vec::new(),
            ..pr("api", "acme/api", 1)
        };
        assert_eq!(edges(&[web, api]), [(0, 1, Link::Mention)]);
    }

    #[test]
    fn a_lone_pr_stays_out_and_counts() {
        let base = pr("base", "acme/api", 1);
        let top = Pr {
            base_branch: "base-branch".into(),
            ..pr("top", "acme/api", 2)
        };
        let (src, left_out) = flowchart(&[base, pr("lone", "acme/api", 3), top]).unwrap();
        assert_eq!(left_out, 1);
        assert!(!src.contains("lone"));
        assert_eq!(flowchart(&[pr("lone", "acme/api", 3)]), None);
    }

    #[test]
    fn a_mention_of_an_unloaded_pr_or_itself_is_no_edge() {
        let api = Pr {
            mentions: vec![("acme/web".into(), 99), ("acme/api".into(), 1)],
            labels: Vec::new(),
            ..pr("api", "acme/api", 1)
        };
        // acme/api#99 is loaded, but the mention names acme/web#99.
        assert_eq!(edges(&[api, pr("lone", "acme/api", 99)]), []);
    }
}
