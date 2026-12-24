use gxm_core::harness::{Answer, ApprovalKind, AskId, Capability, Question, Request, display};
use rune::{El, ScrollSpec, col, el, row, text};

use crate::resolve_agent::{AgentSession, Input, Phase, Response};
use crate::resolve_window::ResolveWindow;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

pub(super) fn card(session: &AgentSession, form: &Response, t: &Theme) -> El {
    let id = form.ask.id;
    let open = session.flow.phase.answers() && !form.sending;
    let provider = session.harness().map_or("The agent", |h| h.name());
    let mut detail = col().w_full().gap(12.);
    let mut actions = row().gap(8.).center_y().w_full().flex_wrap();
    let title = match &form.ask.request {
        Request::Approval { kind, detail: body, grants } => {
            detail = detail.child(
                col()
                    .padding(14.)
                    .w_full()
                    .fill(t.well)
                    .radius(size::RADIUS_MD)
                    .child(text(display::exact(body)).font(ty::MONO).color(t.ink).wrap_anywhere()),
            );
            let reasoned = session.supports(Capability::DenyReason) && form.ask.takes_reason();
            if reasoned {
                detail = detail.child(ui::field(
                    t,
                    &form.reason,
                    "Reason for denying (optional)",
                    "Explain what should change",
                    "agent-reason",
                    move |s: &mut ResolveWindow| {
                        s.edit_answer(|c| {
                            c.flow
                                .asks
                                .front_mut()
                                .filter(|item| item.ask.id == id)
                                .map_or(&mut c.scratch, |a| &mut a.reason)
                        })
                    },
                    |field| field,
                ));
            }
            actions = actions
                .child(button(t, "agent-deny", "Deny", Variant::Danger, open, move |c| {
                    let reason =
                        front(c, id).map(|ask| ask.reason.text.trim().to_owned()).filter(|s| reasoned && !s.is_empty());
                    c.input(Input::Answer(id, reason.map_or(Answer::Deny, Answer::DenyWithReason)));
                }))
                .child(el().grow(1.));
            if grants.always() {
                if form.confirm_always {
                    detail = detail
                        .child(
                            text("This permission can carry over to future sessions.")
                                .font(ty::BODY)
                                .color(t.ink)
                                .wrap(),
                        )
                        .child(row().child(button(
                            t,
                            "agent-confirm-always",
                            "Allow in future sessions",
                            Variant::Secondary,
                            open,
                            move |c| c.input(Input::Answer(id, Answer::AllowAlways)),
                        )));
                }
                actions = actions.child(button(
                    t,
                    "agent-always",
                    if form.confirm_always { "Go back" } else { "Always allow…" },
                    Variant::Secondary,
                    open,
                    move |c| {
                        if let Some(response) = front(c, id) {
                            response.confirm_always = !response.confirm_always;
                        }
                    },
                ));
            }
            if grants.session() {
                actions = actions.child(button(
                    t,
                    "agent-allow-session",
                    "Allow for this session",
                    Variant::Secondary,
                    open,
                    move |c| c.input(Input::Answer(id, Answer::AllowSession)),
                ));
            }
            if grants.once() {
                // Codex keeps a permission until the turn ends, for every command in it.
                let label = if *kind == ApprovalKind::Permissions { "Allow for this turn" } else { "Allow once" };
                actions = actions.child(button(t, "agent-allow", label, Variant::Primary, open, move |c| {
                    c.input(Input::Answer(id, Answer::Allow));
                }));
            }
            match kind {
                ApprovalKind::Command => "run a command",
                ApprovalKind::Edit => "edit files",
                ApprovalKind::Permissions => "extend permissions",
                ApprovalKind::Tool => "use a tool",
                ApprovalKind::Elicitation => "open a request",
            }
        }
        Request::Questions(questions) => {
            for (n, q) in questions.iter().enumerate() {
                detail = detail.child(question(t, form, n, q));
            }
            actions = actions
                .child(button(t, "agent-dismiss", "Dismiss", Variant::Secondary, open, move |c| {
                    c.input(Input::Answer(id, Answer::Cancel));
                }))
                .child(el().grow(1.))
                .child(button(
                    t,
                    "agent-submit",
                    "Send answer",
                    Variant::Primary,
                    open && form.submit().is_some(),
                    move |c| {
                        if let Some(answer) = c.flow.asks.front().filter(|r| r.ask.id == id).and_then(Response::submit)
                        {
                            c.input(Input::Answer(id, answer));
                        }
                    },
                ));
            "ask a question"
        }
    };
    let heading = format!("{provider} wants to {title}");
    let place = display::exact(&session.place());
    let mut head = col()
        .gap(6.)
        .w_full()
        .child(ui::label(t, "Review request"))
        .child(text(heading).font(ty::DISPLAY_SM).color(t.ink).wrap())
        .child(text(place).font(ty::MONO).color(t.ink_muted).wrap_anywhere());
    if session.flow.asks.len() > 1 {
        head = head
            .child(text(format!("{} more waiting", session.flow.asks.len() - 1)).font(ty::CAPTION).color(t.ink_muted));
    }
    let mut context = col().gap(6.).w_full();
    let context_text = if session.flow.reply.is_empty() { &session.flow.request } else { &session.flow.reply };
    context = context.child(text(context_text.clone()).font(ty::BODY).color(t.ink_muted).wrap_anywhere());
    let content = col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(16.)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(head)
        .child(detail)
        .child(context);
    let mut foot = col().w_full().gap(6.).pt(12.).border_sides([1., 0., 0., 0.], t.line).child(actions);
    // A background agent asks with no turn to stop.
    if matches!(session.flow.phase, Phase::Working | Phase::Interrupting | Phase::Closing) {
        let interrupting = session.flow.phase == Phase::Interrupting;
        let label = if interrupting { "End session" } else { "Stop turn" };
        let enabled = session.flow.phase != Phase::Closing;
        foot = foot.child(button(t, "agent-stop", label, Variant::Ghost, enabled, move |c| {
            c.input(if interrupting { Input::Close } else { Input::Interrupt });
        }));
    }
    col().gap(14.).key("agent-request").w_full().max_w(820.).pt(20.).grow(1.).min_h(0.).child(content).child(foot)
}

fn question(t: &Theme, form: &Response, n: usize, q: &Question) -> El {
    let id = form.ask.id;
    let Some(field) = form.fields.get(n) else { return el() };
    let mut content = col()
        .gap(8.)
        .w_full()
        .key(format!("agent-question-{n}"))
        .child(text(display::exact(&q.prompt)).font(ty::BODY_SEMI).color(t.ink).wrap_anywhere());
    if q.multiple {
        content = content.child(text("Choose all that apply").font(ty::CAPTION).color(t.ink_muted));
    }
    for (index, choice) in q.options.iter().enumerate() {
        let label = choice.label.clone();
        let selected = field.chosen.contains(&label) && (q.multiple || field.text.text.trim().is_empty());
        let mut choice_text = col()
            .gap(2.)
            .min_w(0.)
            .grow(1.)
            .child(text(display::exact(&label)).font(ty::BODY_STRONG).color(t.ink).wrap_anywhere());
        if !choice.description.is_empty() {
            choice_text = choice_text
                .child(text(display::exact(&choice.description)).font(ty::CAPTION).color(t.ink_muted).wrap_anywhere());
        }
        let button = row()
            .key(format!("agent-choice-{n}-{index}"))
            .role("button")
            .w_full()
            .radius(size::RADIUS_MD)
            .padding(10.)
            .gap(10.)
            .center_y()
            .fill(if selected { t.accent_soft } else { t.control })
            .child(ui::check_box(t, selected))
            .child(choice_text)
            .on_press(move |s: &mut ResolveWindow| {
                if let Some(c) = &mut s.solver.session
                    && let Some(ask) = front(c, id)
                {
                    ask.choose(n, &label);
                }
            });
        content = content.child(button);
    }
    if q.free_text {
        let label = match (q.required, q.secret) {
            (_, true) => "Private answer",
            (true, _) => "Your answer",
            (false, _) => "Your answer (optional)",
        };
        content = content.child(ui::field(
            t,
            &field.text,
            label,
            "Type your answer",
            &format!("agent-value-{n}"),
            move |s: &mut ResolveWindow| {
                s.edit_answer(|c| {
                    c.flow
                        .asks
                        .front_mut()
                        .filter(|item| item.ask.id == id)
                        .and_then(|item| item.fields.get_mut(n))
                        .map_or(&mut c.scratch, |f| &mut f.text)
                })
            },
            |input| if q.secret { input.secure() } else { input },
        ));
    }
    content
}

fn front(session: &mut AgentSession, id: AskId) -> Option<&mut Response> {
    session.flow.asks.front_mut().filter(|item| item.ask.id == id && !item.sending)
}

fn button(
    t: &Theme,
    key: &str,
    label: &str,
    variant: Variant,
    enabled: bool,
    action: impl Fn(&mut AgentSession) + 'static,
) -> El {
    let b = ui::button(t, variant, None, label, None).key(key);
    if !enabled {
        return b.disabled(true).opacity(0.5);
    }
    b.on_press(move |s: &mut ResolveWindow| {
        if let Some(session) = &mut s.solver.session {
            action(session);
        }
    })
}
