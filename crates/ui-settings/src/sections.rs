use gpui_kit::{Context, Div, FontWeight, div, prelude::*, rgb};
use ui_kit::ui::{
    Palette,
    page::{underline_tab, underline_tabs},
    rem,
};

use crate::{Section, SettingsEvent, SettingsView};

pub(super) fn tabs(active: Section, palette: Palette, cx: &Context<SettingsView>) -> Option<Div> {
    let tabs = active.category().tabs();
    if tabs.is_empty() {
        return None;
    }
    let controls = underline_tabs("settings-tabs")
        .gap_x_5()
        .children(tabs.iter().copied().map(|tab| {
            underline_tab(tab.label(), tab.label(), active == tab, palette)
                .px_0()
                .text_size(rem(16.))
                .font_weight(FontWeight::BOLD)
                .on_click(cx.listener(move |_, _, _, cx| {
                    if active != tab {
                        cx.emit(SettingsEvent::SelectSection(tab));
                    }
                }))
        }));
    Some(
        div()
            .w_full()
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(controls),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_core::navigation::SettingsCategory as Category;

    #[test]
    fn toolbar_keeps_the_active_subtab() {
        for category in Category::ALL {
            let first = category.target(Section::Accounts);
            assert_eq!(first.category(), category);
            if let Some(&tab) = category.tabs().first() {
                assert_eq!(first, tab);
            }
            for &section in category.tabs() {
                assert_eq!(section.category(), category);
                assert_eq!(category.target(section), section);
            }
        }
    }

    #[test]
    fn secondary_tabs_follow_their_toolbar_category() {
        assert!(Category::Appearance.tabs().is_empty());
        assert!(Category::Accounts.tabs().is_empty());
        assert_eq!(Category::Accounts.target(Section::Playback), Section::Accounts);
        assert_eq!(
            Category::Viewing.tabs(),
            &[Section::Playback, Section::Danmaku, Section::Subtitles]
        );
        assert!(Category::Content.tabs().is_empty());
        assert_eq!(
            Category::System.tabs(),
            &[Section::General, Section::Shortcuts, Section::NetworkData]
        );
    }
}
