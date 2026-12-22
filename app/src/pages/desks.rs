//! Saved desks: the arrangement stored under a name and switched to when the computers stand that
//! way again. The list is the same on every paired computer; switching changes the arrangement on
//! all of them. A saved desk is suggested when a computer is online that the arrangement leaves out.

use std::collections::BTreeSet;

use eframe::egui::{self, RichText};
use tc_session::{Command, Status, desks, layout_file};

use crate::app::App;
use crate::i18n::{tr, trf};
use crate::theme;

/// What the dialog about saved desks is doing.
#[derive(Clone)]
pub enum DeskDialog {
    /// Saving the arrangement under the name typed so far.
    Save(String),
    Rename {
        from: String,
        to: String,
    },
    Remove(String),
}

/// The saved desk that looks like the arrangement.
pub fn current(status: &Status) -> Option<String> {
    let me = status.fingerprint?;
    desks::current(&status.layout, |entry| {
        super::arrangement::canonical(status, &me, entry)
    })
    .map(|d| d.name.clone())
}

/// The computers online (this one included), as machine ids.
fn online(status: &Status) -> BTreeSet<String> {
    status
        .fingerprint
        .iter()
        .map(layout_file::machine_id)
        .chain(
            status
                .peers
                .iter()
                .filter(|p| p.link.is_some())
                .map(|p| layout_file::machine_id(&p.fingerprint)),
        )
        .collect()
}

/// A saved desk that fits the computers online better than the arrangement, and the key under
/// which "Not now" hides it (until other computers come or go).
pub fn suggestion(status: &Status) -> Option<(String, (String, BTreeSet<String>))> {
    let me = status.fingerprint?;
    let online = online(status);
    let desk = desks::suggestion(&status.layout, &online, |entry| {
        super::arrangement::canonical(status, &me, entry)
    })?;
    Some((desk.name.clone(), (desk.name.clone(), online)))
}

impl App {
    /// The suggestion to switch to a saved desk, as a banner (status and arrangement pages).
    pub fn desk_suggestion(&mut self, ui: &mut egui::Ui) {
        let Some((name, key)) = suggestion(&self.status) else {
            return;
        };
        if self.desk_dismissed.as_ref() == Some(&key) {
            return;
        }
        let text = trf(
            "The saved desk “{}” fits the computers that are on right now better than the arrangement.",
            &[&name],
        );
        let mut answer = None;
        theme::banner(ui, theme::Tone::Info, &text, |ui| {
            if theme::primary_button(ui, tr("Switch")).clicked() {
                answer = Some(true);
            }
            if ui.button(tr("Not now")).clicked() {
                answer = Some(false);
            }
        });
        ui.add_space(10.0);
        match answer {
            Some(true) => self.send(Command::UseDesk(name)),
            Some(false) => self.desk_dismissed = Some(key),
            None => {}
        }
    }

    /// The row above the desk: which saved desk is in use, switching, saving, renaming, removing.
    pub fn desk_bar(&mut self, ui: &mut egui::Ui, status: &Status) {
        let p = theme::colors(ui);
        let saved = &status.layout.desks;
        let in_use = current(status);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Saved desks"));
            let shown = in_use.clone().unwrap_or_else(|| {
                if saved.is_empty() {
                    tr("None yet").to_string()
                } else {
                    tr("Not saved").to_string()
                }
            });
            let mut chosen = None;
            ui.add_enabled_ui(!saved.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("saved-desks")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for desk in saved {
                            let selected = in_use.as_deref() == Some(desk.name.as_str());
                            if ui.selectable_label(selected, &desk.name).clicked() && !selected {
                                chosen = Some(desk.name.clone());
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr("Switches the arrangement on all paired computers."));
            });
            if let Some(name) = chosen {
                self.send(Command::UseDesk(name));
            }
            let label = if in_use.is_some() {
                tr("Save as …")
            } else {
                tr("Save …")
            };
            if ui
                .button(label)
                .on_hover_text(tr(
                    "Saves the arrangement under a name, to switch back to it when the computers stand this way again.",
                ))
                .clicked()
            {
                self.desk_dialog = Some(DeskDialog::Save(in_use.clone().unwrap_or_default()));
            }
            if let Some(name) = in_use.clone() {
                ui.menu_button("…", |ui| {
                    if ui.button(tr("Rename …")).clicked() {
                        self.desk_dialog = Some(DeskDialog::Rename {
                            from: name.clone(),
                            to: name.clone(),
                        });
                        ui.close();
                    }
                    if ui.button(tr("Remove …")).clicked() {
                        self.desk_dialog = Some(DeskDialog::Remove(name.clone()));
                        ui.close();
                    }
                });
            }
        });
        if saved.is_empty() {
            ui.label(
                RichText::new(tr(
                    "Several arrangements (at the office, on the sofa …) can be saved and switched with one click, \
                     here or in the menu of the status icon.",
                ))
                .small()
                .color(p.muted),
            );
        }
        ui.add_space(10.0);
    }

    /// The dialog for saving, renaming or removing a saved desk.
    pub fn desk_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.desk_dialog.clone() else { return };
        let saved: Vec<String> = self.status.layout.desks.iter().map(|d| d.name.clone()).collect();
        let exists = |name: &str| {
            let name = desks::clean_name(name).to_lowercase();
            saved.iter().any(|s| s.to_lowercase() == name)
        };
        let mut next = Some(dialog.clone());
        let mut command = None;
        let modal = egui::Modal::new(egui::Id::new("saved-desk")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            match &dialog {
                DeskDialog::Save(typed) | DeskDialog::Rename { to: typed, .. } => {
                    let renaming = matches!(dialog, DeskDialog::Rename { .. });
                    let title = if renaming {
                        tr("Rename the saved desk")
                    } else {
                        tr("Save the arrangement")
                    };
                    ui.label(RichText::new(title).size(16.0).strong());
                    ui.add_space(6.0);
                    let mut text = typed.clone();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text(tr("for example Office"))
                            .desired_width(f32::INFINITY),
                    );
                    if !response.has_focus() && !response.lost_focus() {
                        response.request_focus();
                    }
                    let name = desks::clean_name(&text);
                    let full = !renaming && !exists(&name) && saved.len() >= tc_protocol::MAX_DESKS;
                    let taken = match &dialog {
                        DeskDialog::Rename { from, .. } => exists(&name) && name.to_lowercase() != from.to_lowercase(),
                        _ => false,
                    };
                    if full {
                        ui.label(
                            RichText::new(tr("No more desks can be saved; remove one first."))
                                .color(theme::colors(ui).warn),
                        );
                    } else if taken {
                        ui.label(RichText::new(tr("Another saved desk has this name.")).color(theme::colors(ui).warn));
                    } else if !renaming && exists(&name) {
                        ui.label(
                            RichText::new(tr("Replaces the saved desk of this name.")).color(theme::colors(ui).muted),
                        );
                    }
                    ui.add_space(10.0);
                    let ok = !name.is_empty() && !full && !taken;
                    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        let label = if renaming { tr("Rename") } else { tr("Save") };
                        let go = ui
                            .add_enabled_ui(ok, |ui| theme::primary_button(ui, label))
                            .inner
                            .clicked();
                        if ok && (go || enter) {
                            command = Some(match &dialog {
                                DeskDialog::Rename { from, .. } => Command::RenameDesk {
                                    from: from.clone(),
                                    to: name.clone(),
                                },
                                _ => Command::SaveDesk(name.clone()),
                            });
                            next = None;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            next = None;
                        }
                    });
                    if next.is_some() {
                        next = Some(match &dialog {
                            DeskDialog::Rename { from, .. } => DeskDialog::Rename {
                                from: from.clone(),
                                to: text,
                            },
                            _ => DeskDialog::Save(text),
                        });
                    }
                }
                DeskDialog::Remove(name) => {
                    ui.label(
                        RichText::new(trf("Remove the saved desk “{}”?", &[name]))
                            .size(16.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(
                        "It disappears on all paired computers. The arrangement stays as it is.",
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, tr("Remove")).clicked() {
                            command = Some(Command::RemoveDesk(name.clone()));
                            next = None;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            next = None;
                        }
                    });
                }
            }
        });
        if modal.should_close() && command.is_none() {
            next = None;
        }
        self.desk_dialog = next;
        if let Some(command) = command {
            self.send(command);
        }
    }
}
