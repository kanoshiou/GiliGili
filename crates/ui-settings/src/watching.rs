use std::collections::BTreeSet;

use gpui_kit::{AnyElement, Context, Div, Entity, Stateful, div, component::button::Button, prelude::*};
use ui_kit::ui::{
    Palette,
    settings::{SettingRow, hint},
};

use crate::{
    Card, Section, SettingsView, SettingsVisit, controls::disclosure_button, danmaku, media, playback,
    segments,
};

pub(super) type Row = (Card, &'static str, &'static str, AnyElement);

#[derive(Default)]
pub(super) struct PlaybackPanel {
    expanded: BTreeSet<Detail>,
}

impl PlaybackPanel {
    fn toggle(&mut self, detail: Detail) -> bool {
        if self.expanded.remove(&detail) {
            return false;
        }
        self.expanded.insert(detail)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Detail {
    Rates,
    Danmaku,
    Subtitle,
}

impl Detail {
    fn label(self) -> &'static str {
        match self {
            Self::Rates | Self::Danmaku => "自定义",
            Self::Subtitle => "精细排版",
        }
    }
}

pub(super) fn matches_setting(card: Card, title: &str, query: &str) -> bool {
    let any = |labels: &[&str]| labels.iter().any(|label| label.contains(query));
    match card {
        Card::PlaybackBehavior => {
            playback::matches_layout(title, query)
                || title == playback::MINI_PLAYER
                    && any(&[
                        playback::HOME_MINI,
                        playback::SCROLL_MINI,
                        "返回首页时在小窗继续播放",
                        "滚动播放页时显示迷你播放器",
                    ])
                || title == "播完后" && any(&["跟随来源", "按播放入口"])
                || title == playback::SPEED
                    && any(&["默认倍速", "长按倍速", "自定义倍速", "恢复默认倍速列表"])
        }
        Card::AutoSkip => title == segments::SPONSOR_BLOCK_TITLE && segments::matches(query),
        Card::PlaybackQuality => media::matches_quality(title, query),
        Card::Enhancement => media::matches_enhancement(title, query),
        Card::SystemMedia => {
            title == "接入系统媒体控制"
                && any(&[
                    "隐藏封面与标题",
                    "媒体键「上一曲 / 下一曲」",
                    "耳机",
                    "锁屏",
                    "控制中心",
                    "now playing",
                ])
        }
        Card::DanmakuDefaults => {
            title == danmaku::STYLE && any(&["弹幕渲染", "精致", "标准", "醒目", "自定义"])
        }
        Card::DanmakuFilters => {
            title == danmaku::RULES_TITLE
                && any(&[
                    "弹幕屏蔽规则",
                    "自定义屏蔽规则",
                    "自定义规则",
                    "弹幕屏蔽词",
                    "同步主账号屏蔽规则",
                    "正则",
                    "关键词",
                    "uid",
                ])
        }
        Card::SubtitleStyle => title == "字体大小" && any(&["精细排版", "字幕字号"]),
        _ => false,
    }
}

pub(super) struct WatchRows<'a> {
    panel: &'a Entity<PlaybackPanel>,
    pub(super) width: f32,
    pub(super) query: &'a str,
    selected: Section,
    matches: &'a dyn Fn(Card, &str) -> bool,
    rows: Vec<(Card, Stateful<Div>)>,
}

impl<'a> WatchRows<'a> {
    pub(super) fn new(
        visit: &'a SettingsVisit,
        query: &'a str,
        matches: &'a dyn Fn(Card, &str) -> bool,
        width: f32,
    ) -> Self {
        Self {
            panel: &visit.playback,
            width,
            query,
            selected: visit.section.get(),
            matches,
            rows: Vec::new(),
        }
    }

    pub(super) fn render(
        mut self,
        view: &SettingsView,
        palette: Palette,
        cx: &Context<SettingsView>,
    ) -> Vec<(Card, Stateful<Div>)> {
        let playback = self.shows(Section::Playback);
        if playback {
            view.quality_rows(&mut self, cx);
            view.enhancement_rows(&mut self, cx);
        }
        if playback || self.selected == Section::Subtitles {
            view.playback_rows(&mut self, palette, cx);
        }
        if playback {
            self.add(
                (
                    Card::AutoSkip,
                    "番剧片头与片尾",
                    "",
                    view.pgc_segment_settings(cx).into_any_element(),
                ),
                cx,
            );
            if self.matches(Card::AutoSkip, segments::SPONSOR_BLOCK_TITLE) {
                let sponsor = view.sponsor_entry(palette, cx);
                self.push(Card::AutoSkip, sponsor);
            }
            view.system_media_rows(&mut self, view.settings.media.system_media, cx);
        }
        if self.shows(Section::Danmaku) {
            view.danmaku_rows(&mut self, palette, cx);
        }
        self.rows
    }

    pub(super) fn shows(&self, section: Section) -> bool {
        !self.query.is_empty() || self.selected == section
    }

    pub(super) fn matches(&self, card: Card, title: &str) -> bool {
        (self.matches)(card, title)
    }

    pub(super) fn push(&mut self, card: Card, row: Stateful<Div>) {
        self.rows.push((card, row));
    }

    pub(super) fn add(&mut self, row: Row, cx: &Context<SettingsView>) {
        if self.matches(row.0, row.1) {
            self.push(row.0, render_row(row, cx));
        }
    }

    pub(super) fn extend(&mut self, rows: impl IntoIterator<Item = Row>, cx: &Context<SettingsView>) {
        for row in rows {
            self.add(row, cx);
        }
    }

    pub(super) fn expanded(&self, detail: Detail, cx: &Context<SettingsView>) -> bool {
        self.panel.read(cx).expanded.contains(&detail)
    }

    pub(super) fn toggle(&self, detail: Detail, cx: &Context<SettingsView>) -> Button {
        let panel = self.panel.clone();
        let label = detail.label();
        let reveal = detail == Detail::Subtitle && self.query.is_empty();
        disclosure_button(label, label, self.expanded(detail, cx)).on_click(cx.listener(
            move |view, _, _, cx| {
                let opened = panel.update(cx, |panel, _| panel.toggle(detail));
                if opened
                    && reveal
                    && let Some(visit) = &view.active
                {
                    visit.scroll.scroll_to_bottom();
                }
                cx.notify();
            },
        ))
    }

    pub(super) fn interaction_details<R: IntoIterator<Item = Row>>(
        &mut self,
        rows: impl FnOnce() -> R,
        cx: &Context<SettingsView>,
    ) {
        let card = Card::PlaybackBehavior;
        let detail = crate::SettingsDetail::Interaction;
        if self.matches(card, detail.entry_title())
            || matches!(self.query, "控件样式" | "音量细节")
            || self.matches(card, "控件与窗口")
            || rows().into_iter().any(|(_, label, _, _)| self.matches(card, label))
        {
            self.push(
                card,
                div()
                    .id(detail.title())
                    .child(detail.entry(hint("全屏、控件与音量", cx), cx)),
            );
        }
    }
}

pub(super) fn render_row(
    (_, title, description, control): Row,
    cx: &Context<SettingsView>,
) -> Stateful<Div> {
    SettingRow::new(title, control).help(description).render(cx).id(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_start_collapsed_and_toggle_independently() {
        let mut panel = PlaybackPanel::default();
        assert!(panel.expanded.is_empty());
        assert!(panel.toggle(Detail::Rates));
        assert!(panel.toggle(Detail::Danmaku));
        assert!(!panel.toggle(Detail::Rates));
        assert_eq!(panel.expanded.len(), 1);
        assert!(panel.expanded.contains(&Detail::Danmaku));
    }

    #[test]
    fn search_can_find_merged_and_conditional_controls() {
        for (card, row, query) in [
            (Card::PlaybackBehavior, playback::MINI_PLAYER, "迷你播放器"),
            (Card::PlaybackBehavior, playback::MINI_PLAYER, "返回首页续播"),
            (Card::PlaybackBehavior, playback::MINI_PLAYER, "滚动时悬浮"),
            (Card::PlaybackBehavior, "播完后", "跟随来源"),
            (Card::PlaybackBehavior, playback::SPEED, "默认倍速"),
            (Card::PlaybackBehavior, playback::SPEED, "长按倍速"),
            (Card::PlaybackBehavior, playback::SPEED, "恢复默认倍速列表"),
            (Card::AutoSkip, segments::SPONSOR_BLOCK_TITLE, "服务器地址"),
            (Card::SystemMedia, "接入系统媒体控制", "隐藏封面"),
            (Card::PlaybackQuality, media::ENGINE, "网络缓冲"),
            (Card::Enhancement, "通用", "fsrcnnx"),
            (Card::Enhancement, "番剧", "anime4k"),
            (Card::Enhancement, "通用", "影视超分"),
            (Card::PlaybackQuality, media::ENGINE, "直播缓冲时长"),
            (Card::DanmakuFilters, danmaku::RULES_TITLE, "正则"),
            (Card::SubtitleStyle, "字体大小", "精细排版"),
        ] {
            assert!(matches_setting(card, row, query), "{query}");
            assert!(!matches_setting(card, "其他", query));
        }
    }
}
