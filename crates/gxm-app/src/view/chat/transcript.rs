use gxm_core::harness::{Capability, History, display};
use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::markdown::Markdown;

use super::button;
use crate::chat::{Change, Chat, Host, Speaker};
use crate::icons;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

pub(super) fn empty<S: Host>(chat: &Chat, t: &Theme) -> El {
    let repo = display::exact(&chat.dir.file_name().unwrap_or_default().to_string_lossy());
    let (heading, sub) = if chat.jobs.opening() {
        ("Opening agent chat…".into(), "Reading this computer’s agent profiles.")
    } else if !chat.ready() {
        (
            "Connect a coding agent".into(),
            "Open Agent settings to check the installation and sign in. Then use the refresh button.",
        )
    } else {
        (format!("Work on {repo}"), "Choose a starting point or write your own message.")
    };
    let mut panel = col()
        .gap(10.)
        .center()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .child(icon(&icons::SPARKLE, 26.).color(t.accent))
        .child(text(heading).font(ty::NOTES_H2).color(t.ink).truncate())
        .child(text(sub).font(ty::BODY).color(t.ink_muted).wrap());
    if chat.ready() && matches!(chat.flow.history, History::New) {
        let mut examples = row().gap(8.).pt(8.).flex_wrap().justify_center();
        let suggestions = [
            (
                "Review my changes",
                "Review the uncommitted changes. Report issues and missing tests. Leave files as they are.",
            ),
            ("Explain this branch", "Summarize my commits and flag what still needs attention before a pull request."),
            ("Suggest tests", "Which tests would best cover these changes? Explain the risks each one covers."),
        ];
        for (i, (label, message)) in suggestions.into_iter().enumerate() {
            let b = ui::button(t, Variant::Secondary, None, label, None).key(format!("agent-suggestion-{i}"));
            examples =
                examples.child(super::when(b, chat.flow.prompt.text.is_empty()).on_press_tx(move |s: &mut S, tx| {
                    s.act(|c| c.flow.prompt = rune::TextEdit::new(message));
                    tx.focus("agent-prompt", false);
                }));
        }
        panel = panel.child(examples);
    }
    panel
}

pub(super) fn log<S: Host>(chat: &Chat, t: &Theme) -> El {
    let f = &chat.flow;
    let mut list = col().w_full().gap(14.).py(18.);
    let style = t.chat_markdown();
    for (n, entry) in f.feed.entries.iter().enumerate() {
        let label = match entry.speaker {
            Speaker::You => "You",
            Speaker::Instruction => "Your instruction",
            Speaker::Agent => chat.harness().map_or("Agent", |h| h.name()),
            Speaker::Plan => "Proposed plan",
            Speaker::Activity | Speaker::Problem => "",
        };
        let mut item = col().key(format!("agent-entry-{n}")).w_full().gap(6.);
        if !label.is_empty() {
            let top = row()
                .w_full()
                .gap(6.)
                .center_y()
                .child(text(label).font(ty::BODY_SEMI).color(t.ink))
                .child(el().grow(1.))
                .child(
                    ui::icon_button(t, Variant::Ghost, &icons::COPY, None, "Copy message", false)
                        .key(format!("agent-copy-{n}"))
                        .on_press_tx(move |s: &mut S, tx| {
                            if let Some(entry) = s.chat().and_then(|c| c.flow.feed.entries.get(n)) {
                                tx.copy(entry.text.clone());
                            }
                        }),
                );
            item = item.child(top);
        }
        match entry.speaker {
            Speaker::Agent | Speaker::Plan => {
                let rendered = Markdown::new(entry.text.clone())
                    .tasks_read_only()
                    .selectable(true)
                    .scroll_wide(true)
                    .streaming(f.phase.busy() && n + 1 == f.feed.entries.len())
                    .on_link_tx(|_: &mut S, url, tx| {
                        if url.starts_with("https://") || url.starts_with("http://") {
                            tx.open_url(url).ok();
                        }
                    })
                    .render(&style)
                    .key(format!("agent-body-{n}"));
                item = item.child(rendered);
                if entry.speaker == Speaker::Plan {
                    item = item.padding(14.).radius(size::RADIUS_MD).box_shadow(Theme::ring(1., t.accent));
                }
            }
            Speaker::You | Speaker::Instruction => {
                item = item
                    .px(14.)
                    .py(10.)
                    .radius(size::RADIUS_LG)
                    .fill(t.chrome)
                    .child(text(entry.text.clone()).font(ty::CONVERSATION).color(t.ink).wrap_anywhere());
            }
            Speaker::Activity | Speaker::Problem => {
                let ink = if entry.speaker == Speaker::Problem { t.removed } else { t.ink_muted };
                let summary = text(entry.text.clone()).font(ty::MONO).color(ink).wrap_anywhere();
                if entry.output.is_empty() {
                    item = item.child(summary);
                } else {
                    let toggle = button::<S>(
                        t,
                        &format!("agent-result-{n}"),
                        if entry.expanded { "Hide output" } else { "Show output" },
                        Variant::Ghost,
                        true,
                        move |c| {
                            if let Some(entry) = c.flow.feed.entries.get_mut(n) {
                                entry.expanded = !entry.expanded;
                            }
                        },
                    );
                    let mut top = row().w_full().center_y().gap(8.).child(summary.min_w(0.).grow(1.)).child(toggle);
                    if entry.expanded {
                        top = top.child(
                            ui::icon_button(t, Variant::Ghost, &icons::COPY, None, "Copy output", false)
                                .key(format!("agent-copy-output-{n}"))
                                .on_press_tx(move |s: &mut S, tx| {
                                    if let Some(entry) = s.chat().and_then(|c| c.flow.feed.entries.get(n)) {
                                        tx.copy(display::clean(entry.output.text()));
                                    }
                                }),
                        );
                    }
                    item = item.child(top);
                    if entry.expanded {
                        let mut output = col()
                            .key(format!("agent-output-{n}"))
                            .w_full()
                            .gap(6.)
                            .padding(12.)
                            .radius(size::RADIUS_MD)
                            .fill(t.chrome);
                        if entry.output.cut() {
                            output = output
                                .child(text("Showing the end of the output").font(ty::MONO_SM).color(t.ink_muted));
                        }
                        item = item.child(output.child(
                            text(display::clean(entry.output.text())).font(ty::MONO).color(t.ink).wrap_anywhere(),
                        ));
                    }
                }
            }
        }
        if let Some(id) = entry.checkpoint.clone()
            && chat.supports(Capability::ForkAt)
        {
            item = item.child(
                row().child(
                    button::<S>(t, &format!("agent-fork-{n}"), "Fork here", Variant::Ghost, !f.active(), move |c| {
                        c.change(Change::Fork(Some(id.clone())));
                    })
                    .help("Start a copy up to this turn. Files stay as they are."),
                ),
            );
        }
        list = list.child(item);
    }
    col()
        .key("agent-transcript")
        .w_full()
        .max_w(820.)
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec { stick_bottom: true })
        .child(list)
}
