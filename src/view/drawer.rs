//! The drawer: every PR the filters keep, with what the viewer did on it.

use std::borrow::Cow;

use rune::{El, Icon, Spring, SpringPair, Transition, col, el, icon, row, text};
use rune_kit::shell::{RowStatus, Sidebar, SidebarHeader, SidebarRow};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    TextInput, glyphs,
};

use super::{BUBBLE, GEAR, SORT, ci_help, ci_icon, mark_icon, verdict_words};
use crate::app::{self, App};
use crate::github::MAX_PAGES;
use crate::model::{self, Quick, Row, Sort, age, mark};
use crate::store;

const ROW: f32 = 48.0;

/// A PR row. Under a repository header its second line leaves the repository out.
fn pr_row(s: &App, i: usize, grouped: bool, now: i64, k: &Kit) -> El {
    let pr = &s.prs[i];
    let repo = match grouped {
        true => "",
        false => pr.repo.rsplit('/').next().unwrap_or(&pr.repo),
    };
    let mut subtitle = format!(
        "{repo}#{} · {} · {}",
        pr.number,
        pr.author,
        age(&pr.last_commit, now)
    );
    if pr.draft {
        subtitle.push_str(" · Draft");
    }
    let m = mark(pr, &s.me);
    if let Some(words) = verdict_words(m) {
        subtitle = format!("{subtitle} · {words}");
    }
    if let Some(words) = s
        .autopilot
        .get(&pr.key())
        .filter(|_| s.quick == Quick::Autopilot)
    {
        subtitle = format!("{subtitle} · {words}");
    }
    let id = pr.id.clone();
    let mut r = SidebarRow::new(pr.title.clone())
        .height(ROW)
        .subtitle(subtitle)
        .select_only()
        .avatar(
            pr.ci
                .map_or_else(el, |ci| ci_icon(ci, k).help(ci_help(Some(ci)))),
        )
        .selected(s.selected.as_ref() == Some(&pr.id))
        .on_select(move |s: &mut App, tx| {
            s.select(&id);
            tx.blur();
        });
    if let Some(e) = mark_icon(m, k) {
        r = r.status(RowStatus::Other(e));
    }
    let drafts = s.draft_count(pr);
    if drafts > 0 {
        r = r.badge(drafts.to_string());
    }
    r.build(k).key(pr.id.clone())
}

/// A row of the viewer's open threads: the latest comment, and where the thread is. A bubble
/// marks a thread whose latest comment is someone else's.
fn thread_row(s: &App, i: usize, now: i64, k: &Kit) -> El {
    let t = &s.my_threads[i];
    let repo = t.repo.rsplit('/').next().unwrap_or(&t.repo);
    let file = middle(t.path.rsplit('/').next().unwrap_or(&t.path), 24);
    let place = t.line.map_or(file.clone(), |l| format!("{file}:{l}"));
    let subtitle = format!(
        "{place} · {repo}#{} · {} {}",
        t.number,
        t.last.author,
        age(&t.last.at, now)
    );
    let first_line = t.last.body.lines().next().unwrap_or_default().to_owned();
    let mut r = SidebarRow::new(t.title.clone())
        .height(ROW)
        .subtitle(subtitle)
        .select_only()
        .selected(s.picked_thread.as_ref() == Some(&t.id))
        .on_select(move |s: &mut App, tx| {
            s.open_my_thread(i);
            tx.blur();
        });
    if t.resolved {
        let tick = icon(&glyphs::CHECK, 14.0).color(k.c.success.icon);
        r = r.status(RowStatus::Other(tick.help("Resolved")));
    } else if t.last.author != s.me {
        let bubble = icon(&BUBBLE, 14.0).color(k.c.bg_accent);
        r = r.status(RowStatus::Other(bubble.help("Someone answered after you")));
    }
    let row = r.build(k).help(first_line).key(format!("thread-{}", t.id));
    // A resolved thread fades, as it does in the diff.
    if t.resolved { row.opacity(0.6) } else { row }
}

/// `name` cut to `max` characters in the middle, so that its end, such as the extension, shows.
fn middle(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max {
        return name.to_owned();
    }
    let head = (max - 1) / 2;
    let tail = max - 1 - head;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}

/// One stack of placeholder PR cards: each drops in after the one above it. Stack 0 is the
/// empty list, which must mount before the first cards for their drop to play.
fn boot_stack(stack: u32, k: &Kit) -> El {
    const BARS: [(f32, f32); 6] = [
        (180.0, 110.0),
        (140.0, 90.0),
        (200.0, 120.0),
        (160.0, 100.0),
        (190.0, 80.0),
        (130.0, 115.0),
    ];
    let bar = |w: f32, h: f32| el().w(w).h(h).radius(h / 2.0).fill(k.c.border_muted);
    let drop = Transition::offset(0.0, -32.0)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::BOUNCY, Spring::BOUNCY));
    let count = if stack == 0 { 0 } else { BARS.len() };
    let cards = BARS[..count]
        .iter()
        .enumerate()
        .map(|(i, &(title, below))| {
            row()
                .key(format!("boot-card-{stack}-{i}"))
                .w_full()
                .h(ROW)
                .px(12.0)
                .gap(12.0)
                .items_center()
                .child(bar(16.0, 16.0))
                .child(
                    col()
                        .gap(6.0)
                        .child(bar(title, 10.0))
                        .child(bar(below, 8.0)),
                )
                .transition(Transition::asymmetric(drop, Transition::opacity()))
                .enter_delay(i as f32 * 0.12)
        });
    col().key("boot-stack").w_full().children(cards)
}

fn header_row(repo: &str, count: usize, folded: bool, k: &Kit) -> El {
    let name = repo.to_owned();
    SidebarHeader::new(repo)
        .count(count)
        .collapsed(folded)
        .on_toggle(move |s: &mut App, _| s.toggle_group(&name))
        .build(k)
}

fn row_key(s: &App, n: usize) -> Cow<'_, str> {
    match &s.rows[n] {
        Row::Pr(i) => Cow::Borrowed(s.prs[*i].id.as_str()),
        Row::Header { repo, .. } => Cow::Owned(format!("repo-{repo}")),
        Row::Thread(i) => Cow::Owned(format!("thread-{}", s.my_threads[*i].id)),
    }
}

fn search(s: &App, k: &Kit) -> El {
    TextInput::new(&s.pr_search)
        .placeholder("Search PRs  /")
        .label("Search PRs")
        .leading_icon(&glyphs::SEARCH)
        .clear_button()
        .width(None)
        .on_edit(|s: &mut App| &mut s.pr_search)
        .on_change(|s: &mut App, _| {
            let text = s.pr_search.text.clone();
            s.set_pr_search(&text);
        })
        .on_key(app::pr_search_key)
        .on_action(|s: &mut App, _| s.set_pr_search(""))
        .build(k)
        .key("pr-search")
}

/// The sort button right of the PR search, with its menu.
fn sort_menu(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let trigger = IconButton::new(&SORT)
        .variant(IconButtonVariant::GhostMuted)
        .label("Sort")
        .help(format!("Sort: {}", s.settings.sort.label()))
        .expanded(s.sort_menu)
        .on_press(|s: &mut App| s.sort_menu = !s.sort_menu)
        .build(k)
        .key("sort-menu");
    let mut menu = Menu::new("sort").trigger(trigger).open(s.sort_menu);
    for sort in Sort::ALL {
        menu = menu.item(
            MenuItem::new(sort.label())
                .checked(s.settings.sort == sort)
                .on_select(move |s: &mut App| s.set_sort(sort)),
        );
    }
    menu.on_close(|s: &mut App| s.sort_menu = false)
        .build(k, layer)
}

static GRAPH: Icon = Icon {
    name: "pr-graph",
    view: 16.0,
    body: r#"<circle cx="4" cy="4" r="1.8" stroke="currentColor" stroke-width="1.4" fill="none"/><circle cx="4" cy="12" r="1.8" stroke="currentColor" stroke-width="1.4" fill="none"/><circle cx="12" cy="8" r="1.8" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M4 5.8V10.2M5.6 4.9L10.4 7.1" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/>"#,
};

fn graph_button(s: &App, k: &Kit) -> El {
    IconButton::new(&GRAPH)
        .variant(IconButtonVariant::GhostMuted)
        .label("PR graph")
        .help("Show or hide the PR graph")
        .shortcut("g")
        .expanded(s.graph_open)
        .on_press(|s: &mut App| s.graph_open = !s.graph_open)
        .build(k)
        .key("graph")
}

/// The PR search, in the drawer's part of the title bar.
pub fn title(s: &App, k: &Kit) -> El {
    // The sidebar insets its header by 8 points, so the search starts where the icons do.
    row().w_full().pl(8.0).child(search(s, k).grow(1.0))
}

/// To review, Acted on, All, Threads and Autopilot, which pick what the list shows.
fn quick_filter(s: &App, k: &Kit) -> El {
    const KEYS: [&str; 5] = ["1", "2", "3", "4", "5"];
    let buttons = Quick::ALL.iter().enumerate().map(|(i, &quick)| {
        let glyph = match quick {
            Quick::ToReview => &glyphs::EYE,
            Quick::ActedOn => &glyphs::CHECK,
            Quick::All => &LIST,
            Quick::MyThreads => &BUBBLE,
            Quick::Autopilot => &PLANE,
        };
        let variant = match s.quick == quick {
            true => IconButtonVariant::Contrast,
            false => IconButtonVariant::GhostMuted,
        };
        IconButton::new(glyph)
            .variant(variant)
            .control_size(ControlSize::Large)
            .label(quick.label())
            .help(quick.label())
            .on_press(move |s: &mut App| s.set_quick(quick))
            .build(k)
            .help_keys([KEYS[i]])
            .key(format!("quick-{i}"))
    });
    row()
        .gap(4.0)
        .items_center()
        .children(buttons)
        .key("quick-filter")
}

static LIST: Icon = Icon {
    name: "pr-list",
    view: 16.0,
    body: r#"<path d="M6 4H13M6 8H13M6 12H13" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/><circle cx="3" cy="4" r="0.9" fill="currentColor"/><circle cx="3" cy="8" r="0.9" fill="currentColor"/><circle cx="3" cy="12" r="0.9" fill="currentColor"/>"#,
};

static PLANE: Icon = Icon {
    name: "autopilot",
    view: 16.0,
    body: r#"<path d="M2 7.5L14 2L9.5 14L7.5 9.5Z" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round" fill="none"/>"#,
};

/// The list icons on the left, and the sort and graph buttons on the right.
fn header(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(quick_filter(s, k))
        .child(el().grow(1.0))
        .child(sort_menu(s, k, layer))
        .child(graph_button(s, k))
}

fn footer(s: &App, k: &Kit) -> El {
    let line = |t: String| text(t).font(k.ty.small).color(k.c.text_muted).wrap();
    let mut footer = col().gap(6.0).px(4.0).py(4.0);
    let query = s.pr_search.text.trim();
    let found = || {
        model::visible(
            &s.prs,
            &s.me,
            s.quick,
            &s.picked,
            &s.picked_labels,
            query,
            s.settings.sort,
        )
        .len()
    };
    let status = match (&s.error, s.loading, s.has_scope()) {
        (Some(e), _, _) => e.clone(),
        (None, _, true) if s.quick == Quick::MyThreads => match s.threads_loading {
            true => "Loading your open threads…".into(),
            false => {
                let open = s.my_threads.iter().filter(|t| !t.resolved).count();
                format!("{open} open threads you wrote in")
            }
        },
        (None, false, true) if s.quick == Quick::Autopilot && s.autopilot.is_empty() => {
            "Autopilot runs on no PR. Start it with `catnip autopilot`.".into()
        }
        (None, true, _) => format!("Loading… {}", s.prs.len()),
        (None, false, false) => "Add a scope in Settings".into(),
        (None, false, true) if !query.is_empty() && found() == 0 => {
            format!("No PR in \"{}\" matches \"{query}\"", s.quick.label())
        }
        (None, false, true) => format!("{} of {} open", s.shown.len(), s.prs.len()),
    };
    let settings = IconButton::new(&GEAR)
        .variant(IconButtonVariant::GhostMuted)
        .label("Settings")
        .on_press(|s: &mut App| s.open_settings())
        .build(k)
        .key("open-settings");
    let any_open = s.my_threads.iter().any(|t| !t.resolved);
    let resolve_all = (s.quick == Quick::MyThreads && any_open).then(|| {
        let busy = s.resolve_batch.is_some();
        Button::new(if busy { "Resolving…" } else { "Resolve all" })
            .variant(ButtonVariant::Outline)
            .disabled(busy)
            .on_press(|s: &mut App| s.ask_resolve_all())
            .build(k)
            .key("resolve-all")
    });
    footer = footer.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(line(status).grow(1.0))
            .children(resolve_all)
            .child(settings),
    );
    if !s.has_scope() && !s.loading {
        let open = Button::new("Open Settings")
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut App| s.open_settings())
            .build(k);
        footer = footer.child(open);
    }
    if s.capped {
        footer = footer.child(line(format!(
            "Only the first {} PRs are listed. Narrow the scopes to see the rest.",
            MAX_PAGES * 50
        )));
    }
    footer
}

pub fn view(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let now = store::now();
    let kit = k.clone();
    let bar = Sidebar::new()
        .label("Pull requests")
        .row_height(ROW)
        .header(header(s, k, layer))
        .footer(footer(s, k));
    if s.loading && s.prs.is_empty() {
        return bar.child(boot_stack(s.boot_stack, k)).build(k);
    }
    bar.virtual_rows(s.rows.len(), row_key, move |s: &App, n| {
        let grouped = matches!(s.rows.first(), Some(Row::Header { .. }));
        match &s.rows[n] {
            Row::Pr(i) => pr_row(s, *i, grouped, now, &kit),
            Row::Thread(i) => thread_row(s, *i, now, &kit),
            Row::Header {
                repo,
                count,
                folded,
            } => header_row(repo, *count, *folded, &kit),
        }
    })
    .build(k)
}
