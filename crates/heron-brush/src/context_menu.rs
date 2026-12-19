//! The right-click menu in egui: `editor_core::context_menu`'s sections drawn as a popup
//! at the pointer, in the same rows as the menu bar's menus.

use editor_core::context_menu::{Action, Item, Outcome};
use editor_core::document::Document;
use eframe::egui;

use crate::menu::{self, Entry};

/// A menu captures indices and a selection from this particular map revision.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stamp(u64, u64);

impl Stamp {
    pub fn of(document: &Document) -> Self {
        Self(document.generation(), document.revision())
    }
}

pub struct Picked {
    stamp: Stamp,
    action: Action,
}

impl Picked {
    pub fn run(self, document: &mut Document, step: f64) -> Outcome {
        // The detached window may have processed keyboard edits since the click.
        if self.stamp != Stamp::of(document) {
            return Outcome::Done;
        }
        editor_core::context_menu::run(&self.action, document, step)
    }
}

/// A menu open at a point.
pub struct Open {
    /// Where it opened, in screen points.
    pub at: egui::Pos2,
    /// What it offers.
    pub sections: Vec<Vec<Item>>,
    /// The frame it opened in, whose own click must not close it again.
    pub frame: u64,
    pub stamp: Stamp,
}

fn entries(items: &[Item]) -> Vec<Entry<Action>> {
    items
        .iter()
        .map(|item| match item {
            Item::Action(label, action) => Entry::item(label.clone(), action.clone()),
            Item::Submenu(label, children) => Entry::sub(label.clone(), entries(children)),
        })
        .collect()
}

/// Draws the menu. Returns the action picked, and whether the menu should close.
pub fn show(ctx: &egui::Context, open: &Open, document: &Document) -> (Option<Picked>, bool) {
    if open.stamp != Stamp::of(document) {
        return (None, true);
    }
    let mut all = Vec::new();
    for (index, section) in open.sections.iter().enumerate() {
        if index > 0 {
            all.push(Entry::Separator);
        }
        all.extend(entries(section));
    }
    let picked = menu::popup(ctx, egui::Id::unique("map-context-menu"), open.at, &all);
    let opening = ctx.cumulative_frame_nr() == open.frame;
    let dismissed = !opening
        && (menu::pressed_outside(ctx, None) || ctx.input(|i| i.key_pressed(egui::Key::Escape)));
    let close = picked.is_some() || dismissed;
    (
        picked.map(|action| Picked {
            action,
            stamp: open.stamp,
        }),
        close,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_layers_invalidate_the_menu_and_an_already_picked_action() {
        let mut doc = Document::new(Default::default());
        let a = doc.add_layer("A");
        let b = doc.add_layer("B");
        doc.add_layer("C");
        let stamp = Stamp::of(&doc);
        let open = Open {
            at: egui::pos2(0., 0.),
            sections: vec![],
            frame: 0,
            stamp,
        };
        let picked = Picked {
            stamp,
            action: Action::MakeLayerActive(b),
        };
        assert!(doc.remove_layer(a));
        doc.set_current_layer(0);
        assert_eq!(doc.layers()[b].name, "C");
        let (pick, close) = show(&egui::Context::default(), &open, &doc);
        assert!(close && pick.is_none());
        picked.run(&mut doc, 1.);
        assert_eq!(doc.current_layer(), 0);

        let fresh = Picked {
            stamp: Stamp::of(&doc),
            action: Action::MakeLayerActive(b),
        };
        doc.mark_changed_presence();
        fresh.run(&mut doc, 1.);
        assert_eq!(doc.current_layer(), b);
        assert!(
            Stamp::of(&Document::new(Default::default()))
                != Stamp::of(&Document::new(Default::default()))
        );
    }
}
