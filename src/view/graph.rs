//! The PR graph, in place of the PR pane.

use std::fmt::Write;

use rune::{El, ScrollSpec, col, text};
use rune_kit::{Kit, MarkdownStyle};

use crate::app::App;
use crate::graph::{ci_class, flowchart};
use crate::model::Ci;

pub fn view(s: &App, k: &Kit) -> El {
    let note = |t: String| text(t).font(k.ty.small).color(k.c.text_muted).wrap();
    let pane = col()
        .key("pr-graph")
        .w_full()
        .h_full()
        .min_h(0.0)
        .px(20.0)
        .pt(14.0)
        .pb(14.0)
        .gap(10.0)
        .child(text("PR graph").font(k.ty.body_medium).color(k.c.text_base));
    let Some((mut src, left_out)) = flowchart(&s.prs) else {
        return pane.child(note(
            "No PR links to another. A stack links two PRs, and so does a line such as \
             \"Depends on #12\" in a PR description."
                .into(),
        ));
    };
    let colours = [
        (Ci::Passes, k.c.success.icon),
        (Ci::Fails, k.c.danger.icon),
        (Ci::Runs, k.c.warning.icon),
    ];
    for (ci, colour) in colours {
        let _ = writeln!(src, "  classDef {} stroke:{}", ci_class(ci), colour.hex());
    }
    let style = MarkdownStyle::from_kit(k);
    let open = |s: &mut App, url: &str, _: &mut rune::Tx| s.open_pr_url(url);
    let drawing = rune_kit::mermaid::render_with_links(&src, &style, open)
        .unwrap_or_else(|| note("The graph did not draw.".into()));
    let scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(drawing);
    pane.child(scroll).child(note(format!(
        "Solid arrows are stacks, dotted arrows are links in a PR description. {left_out} more PRs link to no other PR."
    )))
}
