use std::path::Path;

use gxm_core::harness::{Capability, display};
use rune::{El, FileDialogOptions, ScrollSpec, Tx, col, el, row, text_input};

use super::{button, when};
use crate::chat::{Chat, Host, Input, Phase};
use crate::icons;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

fn image(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| IMAGES.iter().any(|kind| kind.eq_ignore_ascii_case(ext)))
}

fn submit<S: Host>(s: &mut S, tx: &mut Tx) {
    s.act(|chat| chat.input(Input::Send));
    tx.focus("agent-prompt", false);
    tx.scroll_to_bottom("agent-transcript");
}

pub(super) fn compose<S: Host>(c: &Chat, t: &Theme) -> El {
    let f = &c.flow;
    let mut controls = row().w_full().gap(8.).center_y();
    if c.supports(Capability::Images) {
        let dir = c.dir.clone();
        controls = controls.child(
            ui::icon_button(t, Variant::Ghost, &icons::ATTACH, None, "Attach an image or drop it here", false)
                .key("agent-attach")
                .on_press_tx(move |_: &mut S, tx| {
                    let dir = dir.clone();
                    let options = FileDialogOptions { title: "Attach an image".into(), ..Default::default() }
                        .filter("Images", IMAGES);
                    tx.open_file(options, move |s: &mut S, picked, tx| {
                        s.act(|c| {
                            if c.dir != dir {
                                return;
                            }
                            match picked {
                                Ok(Some(path)) if !c.flow.images.contains(&path) => c.flow.images.push(path),
                                Err(e) => c.flow.error = Some(e.to_string()),
                                _ => {}
                            }
                        });
                        tx.focus("agent-prompt", false);
                    });
                }),
        );
    }
    if !f.queue.is_empty() {
        let count = f.queue.len();
        controls = controls.child(
            button::<S>(t, "agent-clear-queue", &format!("Clear queue ({count})"), Variant::Ghost, true, |c| {
                c.flow.queue.clear();
            })
            .help(display::clean(&f.queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join("\n"))),
        );
    }
    controls = controls.child(el().grow(1.));
    if f.phase.busy() {
        let waiting = matches!(f.phase, Phase::Closing | Phase::Interrupting);
        let action = if f.phase == Phase::Interrupting { "End session" } else { "Stop" };
        controls =
            controls.child(button::<S>(t, "agent-stop", action, Variant::Danger, f.phase != Phase::Closing, |c| {
                if matches!(c.flow.phase, Phase::Updating | Phase::Interrupting) {
                    c.input(Input::Close);
                } else {
                    c.input(Input::Interrupt);
                }
            }));
        if !waiting && f.phase == Phase::Working && c.supports(Capability::Steer) {
            controls = controls.child(
                button::<S>(t, "agent-steer", "Steer", Variant::Secondary, f.can_send() && f.images.is_empty(), |c| {
                    c.input(Input::Steer);
                })
                .help("Add this message to the running turn"),
            );
        }
    }
    let action = if matches!(f.phase, Phase::Starting | Phase::Working) {
        "Queue"
    } else if f.planning {
        "Send plan request"
    } else {
        "Send"
    };
    let send = ui::button(t, Variant::Primary, None, action, None)
        .key("agent-send")
        .help("Enter to send · Shift Enter for a new line");
    controls = controls.child(when(send, c.ready() && f.can_send()).on_press_tx(submit::<S>));
    let placeholder = if f.phase.busy() {
        "Add a follow-up or steer the current turn…"
    } else if f.planning {
        "What would you like to plan?"
    } else {
        "Ask about this repository or describe a change…"
    };
    let input = text_input(&f.prompt, ty::BODY)
        .w_full()
        .min_w(0.)
        .color(t.ink)
        .key("agent-prompt")
        .label("Message to the agent")
        .placeholder(placeholder, t.ink_faint)
        .on_edit(|s: &mut S| s.edit(|chat| &mut chat.flow.prompt))
        .on_submit(submit::<S>);
    let mut box_ = col()
        .w_full()
        .max_w(820.)
        .padding(12.)
        .gap(8.)
        .radius(size::RADIUS_LG)
        .fill(t.raised)
        .box_shadow(Theme::ring(1., t.edge));
    if !f.images.is_empty() {
        let mut images = row().gap(6.).w_full().scroll_x();
        for (n, image) in f.images.iter().enumerate() {
            let label = format!("{}  ×", display::exact(&image.file_name().unwrap_or_default().to_string_lossy()));
            let path = image.clone();
            images = images.child(
                button::<S>(t, &format!("agent-image-{n}"), &label, Variant::Secondary, true, move |c| {
                    c.flow.images.retain(|p| *p != path);
                })
                .help(format!("Remove {}", display::exact(&image.to_string_lossy()))),
            );
        }
        box_ = box_.child(images);
    }
    box_ = box_.child(col().w_full().h(60.).scroll(ScrollSpec { stick_bottom: false }).child(input)).child(controls);
    if c.supports(Capability::Images) {
        box_ = box_.accepts_files(image).on_drop_files(|s: &mut S, files, tx| {
            s.act(|chat| {
                for path in files.iter().filter(|p| image(p)) {
                    if !chat.flow.images.contains(path) {
                        chat.flow.images.push(path.clone());
                    }
                }
            });
            tx.focus("agent-prompt", false);
        });
    }
    box_
}
