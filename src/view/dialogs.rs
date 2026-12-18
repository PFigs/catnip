//! The review composer and the settings.

use std::collections::BTreeSet;

use rune::{El, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, Keybind, Kit, Menu, MenuItem,
    SegmentedControl, TextArea, TextInput, glyphs,
};

use crate::app::{App, SettingsTab};
use crate::keys;
use crate::launch;
use crate::model::ReviewState;

fn composer(s: &App, state: ReviewState, k: &Kit, layer: &mut Vec<El>) {
    let title = match state {
        ReviewState::ChangesRequested => "Request changes",
        _ => "Comment",
    };
    let field = TextArea::new(&s.review_edit)
        .placeholder("Leave a comment (⌘↵ to send)")
        .rows(6)
        .on_edit(|s: &mut App| &mut s.review_edit)
        .on_submit(move |s: &mut App, _| s.submit(state))
        .build(k)
        .w_full();
    let submit = match s.current_drafts().len() {
        0 => "Submit".to_owned(),
        1 => "Submit with 1 line comment".to_owned(),
        n => format!("Submit with {n} line comments"),
    };
    let buttons = row()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.review = None)
                .build(k),
        )
        .child(
            Button::new(submit)
                .variant(ButtonVariant::Submit)
                .disabled(!s.can_review())
                .on_press(move |s: &mut App| s.submit(state))
                .build(k),
        );
    Dialog::new("composer", title)
        .open(true)
        .width(560.0)
        .fit()
        .child(
            col()
                .gap(12.0)
                .px(16.0)
                .pb(16.0)
                .child(field)
                .child(buttons),
        )
        .on_close(|s: &mut App| s.review = None)
        .build(k, layer);
}

fn name_group(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let field = TextInput::new(&s.group_edit)
        .placeholder("bots")
        .on_edit(|s: &mut App| &mut s.group_edit)
        .on_submit(|s: &mut App, _| s.save_group())
        .build(k)
        .w_full();
    let authors = s.picked.iter().cloned().collect::<Vec<_>>().join(", ");
    let buttons = row()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.close_group_dialog())
                .build(k),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Submit)
                .disabled(s.group_edit.text.trim().is_empty())
                .on_press(|s: &mut App| s.save_group())
                .build(k),
        );
    Dialog::new("name-group", "Save author group")
        .open(true)
        .width(420.0)
        .fit()
        .child(
            col()
                .gap(12.0)
                .px(16.0)
                .pb(16.0)
                .child(text(authors).font(k.ty.small).color(k.c.text_muted).wrap())
                .child(field)
                .child(buttons),
        )
        .on_close(|s: &mut App| s.close_group_dialog())
        .build(k, layer);
}

/// Asks before the close of the open PR, and before the delete of its branch.
fn close_pr(s: &App, delete_branch: bool, k: &Kit, layer: &mut Vec<El>) {
    let (Some(pr), Some(d)) = (s.current(), s.detail.as_ref().and_then(|d| d.as_ref().ok())) else {
        return;
    };
    let mut ask = format!("Close {}#{} without a merge.", pr.repo, pr.number);
    if delete_branch {
        ask += &format!(" Then delete the branch {}.", d.head_branch);
    }
    let (title, label) = match (delete_branch, s.close_sending) {
        (_, true) => ("Close PR", "Closing…"),
        (true, false) => ("Close and delete branch", "Close and delete"),
        (false, false) => ("Close PR", "Close"),
    };
    let buttons = row()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.cancel_close())
                .build(k),
        )
        .child(
            Button::new(label)
                .variant(ButtonVariant::Danger)
                .disabled(s.close_sending)
                .on_press(|s: &mut App| s.confirm_close())
                .build(k)
                .key("confirm-close"),
        );
    Dialog::new("close-pr", title)
        .open(true)
        .width(420.0)
        .fit()
        .child(
            col()
                .gap(12.0)
                .px(16.0)
                .pb(16.0)
                .child(text(ask).font(k.ty.small).color(k.c.text_muted).wrap())
                .child(buttons),
        )
        .on_close(|s: &mut App| s.cancel_close())
        .build(k, layer);
}

fn resolve_all(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let open: Vec<_> = s.my_threads.iter().filter(|t| !t.resolved).collect();
    let prs: BTreeSet<&str> = open.iter().map(|t| t.pr_id.as_str()).collect();
    let ask = format!(
        "Resolve the {} open threads you wrote in, on {} PRs. They stay in the list until it \
         reloads, so you can unresolve one from its PR.",
        open.len(),
        prs.len()
    );
    let buttons = row()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.cancel_resolve_all())
                .build(k),
        )
        .child(
            Button::new("Resolve all")
                .variant(ButtonVariant::Submit)
                .on_press(|s: &mut App| s.confirm_resolve_all())
                .build(k)
                .key("confirm-resolve-all"),
        );
    Dialog::new("resolve-all", "Resolve all threads")
        .open(true)
        .width(420.0)
        .fit()
        .child(
            col()
                .gap(12.0)
                .px(16.0)
                .pb(16.0)
                .child(text(ask).font(k.ty.small).color(k.c.text_muted).wrap())
                .child(buttons),
        )
        .on_close(|s: &mut App| s.cancel_resolve_all())
        .build(k, layer);
}

fn group_row(name: &str, authors: &BTreeSet<String>, k: &Kit) -> El {
    let gone = name.to_owned();
    let remove = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label(format!("Remove {name}"))
        .on_press(move |s: &mut App| {
            s.settings.author_groups.remove(&gone);
        })
        .build(k);
    let members = authors.iter().cloned().collect::<Vec<_>>().join(", ");
    row()
        .key(format!("group-row-{name}"))
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text(name.to_owned()).font(k.ty.ui).color(k.c.text_base))
        .child(
            text(members)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0),
        )
        .child(remove)
}

fn scope_row(scope: &str, k: &Kit) -> El {
    let gone = scope.to_owned();
    let remove = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label(format!("Remove {scope}"))
        .on_press(move |s: &mut App| s.settings.scopes.retain(|x| *x != gone))
        .build(k);
    row()
        .key(format!("scope-{scope}"))
        .w_full()
        .items_center()
        .justify_between()
        .child(text(scope.to_owned()).font(k.ty.ui).color(k.c.text_base))
        .child(remove)
}

/// One field of the launch editor: `at` finds its text in the app.
fn field(
    edit: &rune::TextEdit,
    hint: &str,
    at: impl Fn(&mut App) -> &mut rune::TextEdit + 'static,
    k: &Kit,
) -> El {
    TextInput::new(edit)
        .placeholder(hint)
        .label(hint)
        .on_edit(move |s: &mut App| at(s))
        .build(k)
}

fn action_at(i: usize, f: usize) -> impl Fn(&mut App) -> &mut rune::TextEdit + 'static {
    move |s| &mut s.launch_edit.actions[i][f]
}

fn checkout_at(i: usize, f: usize) -> impl Fn(&mut App) -> &mut rune::TextEdit + 'static {
    move |s| &mut s.launch_edit.checkouts[i][f]
}

fn remove(label: &str, on: impl Fn(&mut App) + 'static, k: &Kit) -> El {
    IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label(label.to_owned())
        .on_press(on)
        .build(k)
}

/// The menu that fills the launcher with an example.
fn examples(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let trigger = Button::new("Start from")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut App| s.examples_menu = !s.examples_menu)
        .build(k)
        .key("examples-menu");
    let menu = Menu::new("examples").trigger(trigger).open(s.examples_menu);
    let menu = launch::EXAMPLES.iter().fold(menu, |m, &(name, launcher)| {
        m.item(MenuItem::new(name).on_select(move |s: &mut App| {
            s.launch_edit.launcher = rune::TextEdit::new(launcher);
            s.examples_menu = false;
        }))
    });
    menu.on_close(|s: &mut App| s.examples_menu = false)
        .build(k, layer)
}

/// The launch actions, the launcher that opens them, and the checkouts they run in.
fn launch_section(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let label = |t: &str| text(t.to_owned()).font(k.ty.ui_medium).color(k.c.text_base);
    let note = |t: &str| {
        text(t.to_owned())
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
    };
    let e = &s.launch_edit;
    let launcher = field(
        &e.launcher,
        "Launcher, such as kitty {command}",
        |s| &mut s.launch_edit.launcher,
        k,
    );
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(label("Launcher"))
        .child(note(
            "The shell line that opens a terminal and runs the command of an action in it.",
        ))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(launcher.grow(1.0))
                .child(examples(s, k, layer)),
        )
        .child(label("Actions"));
    let pr = s.current();
    if pr.is_none() && !e.actions.is_empty() {
        body = body.child(note("Select a PR to see the line each action runs."));
    }
    for (i, row_edit) in e.actions.iter().enumerate() {
        let at = |f| action_at(i, f);
        let line = row()
            .w_full()
            .gap(6.0)
            .items_center()
            .child(field(&row_edit[0], "Name", at(0), k).w(150.0))
            .child(field(&row_edit[1], "Key, such as alt+r", at(1), k).w(150.0))
            .child(field(&row_edit[2], "Command, such as claude {prompt}", at(2), k).grow(1.0))
            .child(remove(
                "Remove the action",
                move |s| {
                    s.launch_edit.actions.remove(i);
                },
                k,
            ));
        let prompt = field(&row_edit[3], "Prompt, such as Review {url}", at(3), k);
        let mut action = col().w_full().gap(6.0).child(line).child(prompt.w_full());
        if let Some(pr) = pr {
            let runs = text(format!("Runs: {}", e.preview(i, pr)))
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .wrap()
                .key(format!("preview-{i}"));
            action = action.child(runs);
        }
        body = body.child(action);
    }
    let add_action = Button::new("+ Action")
        .variant(ButtonVariant::GhostMuted)
        .on_press(|s: &mut App| {
            s.launch_edit
                .actions
                .push(["", "", "", ""].map(rune::TextEdit::new))
        })
        .build(k);
    body = body
        .child(row().child(add_action))
        .child(label("Placeholders"));
    body = launch::PLACEHOLDERS.iter().fold(body, |b, &(name, what)| {
        b.child(
            row()
                .w_full()
                .gap(8.0)
                .child(text(name).font(k.ty.mono).color(k.c.text_base).w(140.0))
                .child(note(what).grow(1.0)),
        )
    });
    body = body.child(label("Local checkouts")).child(note(
        "An action runs on the PR branch, in a worktree at ~/.catnip/<owner>/<repo>/<branch>. The worktree comes from the checkout of the repo here, or from a clone that Catnip makes for a repo with none.",
    ));
    for (i, row_edit) in e.checkouts.iter().enumerate() {
        let at = |f| checkout_at(i, f);
        body = body.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(field(&row_edit[0], "owner/repo", at(0), k).w(200.0))
                .child(field(&row_edit[1], "Folder, such as ~/code/api", at(1), k).grow(1.0))
                .child(remove(
                    "Remove the checkout",
                    move |s| {
                        s.launch_edit.checkouts.remove(i);
                    },
                    k,
                )),
        );
    }
    let add_checkout = Button::new("+ Checkout")
        .variant(ButtonVariant::GhostMuted)
        .on_press(|s: &mut App| {
            s.launch_edit
                .checkouts
                .push(["", ""].map(rune::TextEdit::new))
        })
        .build(k);
    body = body.child(row().child(add_checkout));
    if let Some(error) = &e.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    body
}

fn settings(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let label = |t: &str| text(t.to_owned()).font(k.ty.ui_medium).color(k.c.text_base);
    let note = |t: String| text(t).font(k.ty.small).color(k.c.text_muted).wrap();
    let add = TextInput::new(&s.scope_edit)
        .placeholder("org:acme, user:ann or repo:acme/api")
        .invalid(s.scope_error.is_some())
        .on_edit(|s: &mut App| &mut s.scope_edit)
        .on_submit(|s: &mut App, _| s.add_scope())
        .build(k)
        .w_full();
    let mut body = col()
        .gap(10.0)
        .px(16.0)
        .pb(16.0)
        .child(label("PRs come from"));
    let tab = usize::from(s.settings_tab == SettingsTab::Launch);
    let tabs = SegmentedControl::new(&["PRs", "Launch"], Some(tab))
        .fit()
        .on_pick(|s: &mut App, i, _| {
            s.settings_tab = match i {
                1 => SettingsTab::Launch,
                _ => SettingsTab::Prs,
            }
        })
        .build(k)
        .key("settings-tab");
    body = s
        .settings
        .scopes
        .iter()
        .fold(body, |b, scope| b.child(scope_row(scope, k)));
    body = body.child(add);
    if let Some(e) = &s.scope_error {
        body = body.child(text(e.clone()).font(k.ty.small).color(k.c.danger.fg).wrap());
    }
    let suggestions = s
        .suggestions
        .iter()
        .filter(|x| !s.settings.scopes.contains(x))
        .take(24)
        .fold(row().flex_wrap().gap(6.0), |r, scope| {
            let x = scope.clone();
            r.child(
                Button::new(format!("+ {scope}"))
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(move |s: &mut App| s.push_scope(x.clone()))
                    .build(k),
            )
        });
    body = body
        .child(note("Suggested from your activity".into()))
        .child(suggestions);
    if !s.settings.author_groups.is_empty() {
        body = s
            .settings
            .author_groups
            .iter()
            .fold(body.child(label("Author groups")), |b, (name, authors)| {
                b.child(group_row(name, authors, k))
            });
    }
    if cfg!(not(target_arch = "wasm32")) && s.settings_tab == SettingsTab::Launch {
        body = col()
            .gap(10.0)
            .px(16.0)
            .pb(16.0)
            .child(launch_section(s, k, layer));
    }
    let save = Button::new("Save")
        .variant(ButtonVariant::Submit)
        .on_press(|s: &mut App| s.save_settings())
        .build(k);
    body = body.child(row().justify_end().child(save));
    if cfg!(not(target_arch = "wasm32")) {
        body = col()
            .w_full()
            .gap(12.0)
            .child(row().px(16.0).child(tabs))
            .child(body);
    }
    Dialog::new("settings", "Settings")
        .open(true)
        .width(600.0)
        .fit()
        .child(body)
        .on_close(|s: &mut App| s.close_settings())
        .build(k, layer);
}

pub fn build(s: &App, k: &Kit, layer: &mut Vec<El>) {
    if s.settings_open {
        settings(s, k, layer);
    } else if let Some(state) = s.review {
        composer(s, state, k, layer);
    } else if s.naming_group {
        name_group(s, k, layer);
    } else if let Some(delete_branch) = s.closing {
        close_pr(s, delete_branch, k, layer);
    } else if s.resolving_all {
        resolve_all(s, k, layer);
    } else if s.keys_open {
        key_sheet(s, k, layer);
    }
}

/// Every key, in groups, in two columns.
fn key_sheet(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let group = |(title, lines): &(&str, &[keys::Line])| {
        let rows = lines.iter().map(|(caps, words)| {
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(text(*words).font(k.ty.ui).color(k.c.text_base).grow(1.0))
                .child(Keybind::new(caps).build(k))
        });
        col()
            .w_full()
            .gap(6.0)
            .child(text(*title).font(k.ty.ui_medium).color(k.c.text_muted))
            .children(rows)
    };
    let (left, right) = keys::SHEET.split_at(2);
    let column = |groups: &[(&str, &[keys::Line])]| {
        col().grow(1.0).gap(16.0).children(groups.iter().map(group))
    };
    let keyed = s.settings.actions.iter().filter_map(|a| {
        let chord = rune::Chord::parse(&a.key).ok()?;
        Some((a, chord.keycaps_on(rune::KeyPlatform::current())))
    });
    let launch = keyed.map(|(a, caps)| {
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                text(a.name.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .child(Keybind::new(&caps).build(k))
    });
    let launch: Vec<El> = launch.collect();
    let right = column(right);
    let right = match launch.is_empty() {
        true => right,
        false => right.child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Launch").font(k.ty.ui_medium).color(k.c.text_muted))
                .children(launch),
        ),
    };
    Dialog::new("key-sheet", "Keys")
        .open(true)
        .width(720.0)
        .fit()
        .child(
            row()
                .gap(32.0)
                .px(16.0)
                .pb(16.0)
                .child(column(left))
                .child(right),
        )
        .on_close(|s: &mut App| s.keys_open = false)
        .build(k, layer);
}
