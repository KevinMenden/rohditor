//! The groups of the panel: titles that collapse the sections below them.

use gpui::{AnyElement, Context, Div, FontWeight, IntoElement, Role, Stateful, div, prelude::*};
use rohditor_edit::EditRecipe;

use super::DevelopPanel;
use super::control::Control;
use crate::panels::adjustments::{Group, GroupId};
use crate::panels::controls::{ControlPanel as _, Header, SectionHeaders as _};
use crate::theme::theme;
use crate::ui::test_id::TestId as _;

impl DevelopPanel {
    /// Open the header's section and its group, for something that is shown in there.
    pub(super) fn expand(&mut self, header: Control) {
        let group = header.group().map(Control::Group);
        for control in std::iter::once(header).chain(group) {
            self.controls.collapsed.remove(&control);
        }
    }

    /// The group's title and sections, or `None` when the filter hides all of them.
    pub(super) fn group(
        &self,
        group: &Group,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let mode = self
            .shows_color_mode(group, recipe, defaults, cx)
            .then(|| self.color_mode(recipe, cx).into_any_element());
        let listed = group
            .sections
            .iter()
            .filter_map(|section| self.section(group, section, recipe, defaults, cx))
            .map(IntoElement::into_any_element);
        let sections: Vec<_> = mode.into_iter().chain(listed).collect();
        let changed = group.sections.iter().any(|section| {
            let section = section.section;
            section.has_effect(recipe) && section.is_changed(recipe, defaults)
        });
        let title = match group.only_section() {
            Some(section) => {
                let header = Header {
                    control: Control::Group(group.id),
                    title: group.id.title().into(),
                    id: format!("{:?}", section.section).into(),
                    changed,
                };
                let title = self.group_title(group.id, header.clone(), cx);
                self.header_row(section.section, &header, title, cx)
                    .into_any_element()
            }
            None => {
                // The sections tell it themselves while they are listed.
                let open = self.is_open(Control::Group(group.id), cx);
                self.plain_group_title(group.id, changed && !open, cx)
            }
        };
        self.titled(group.id, title, sections, cx)
    }

    /// What belongs to the photo rather than to its look: its saved versions and what is known
    /// about it. Without a recipe, only what does not need one.
    pub(super) fn photo_group(
        &self,
        developed: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let presets = developed.then(|| self.presets(cx)).flatten();
        let snapshots = developed.then(|| self.snapshots(cx)).flatten();
        let metadata = self.metadata(cx);
        let info = developed.then(|| self.info(cx)).flatten();
        let sections = [
            presets.map(IntoElement::into_any_element),
            snapshots.map(IntoElement::into_any_element),
            metadata.map(IntoElement::into_any_element),
            info.map(IntoElement::into_any_element),
        ];
        let title = self.plain_group_title(GroupId::Photo, false, cx);
        self.titled(
            GroupId::Photo,
            title,
            sections.into_iter().flatten().collect(),
            cx,
        )
    }

    pub(super) fn plain_group_title(
        &self,
        group: GroupId,
        changed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = Header {
            control: Control::Group(group),
            title: group.title().into(),
            id: format!("group-{group:?}").into(),
            changed,
        };
        self.group_title(group, header, cx).into_any_element()
    }

    fn group_title(
        &self,
        group: GroupId,
        header: Header<Control>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.collapsing_title(header, Some(group.icon()), cx)
            .font_weight(FontWeight::SEMIBOLD)
            .test_id(format!("group:{group:?}"))
    }

    /// The title above the sections while the group is open, or `None` without any.
    pub(super) fn titled(
        &self,
        group: GroupId,
        title: AnyElement,
        sections: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if sections.is_empty() {
            return None;
        }
        let open = self.is_open(Control::Group(group), cx);
        Some(
            div()
                .id(group.title())
                .role(Role::Group)
                .aria_label(group.title())
                .pt_2()
                .child(
                    div()
                        .mx_2()
                        .mb_1()
                        .border_b_1()
                        .border_color(theme().border)
                        .child(title),
                )
                .children(sections.into_iter().filter(|_| open)),
        )
    }
}
