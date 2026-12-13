use app_core::streams::{
    AudioQuality, AudioQualityPreference, Codec, LiveQuality, LiveQualityPreference, VideoQuality,
    VideoQualityPreference,
};
use gpui_kit::{
    App, ClickEvent, Context, Div, Stateful, Window,
    assets::IconName,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    rems,
};

use crate::{
    SettingsView,
    preferences::media::{MediaPrefs, NetworkProfile, StreamPrefs},
};
use media_core::playback::{Buffer, HardwareDecode, SuperResolution, Volume};

use crate::ui::settings::{SECTION_GAP, SettingRow, hint, section};

use super::{
    Card, choice,
    controls::step_control,
    watching::{WatchRows, Row},
    segmented,
};

pub(super) const ENGINE: &str = "编码、解码与缓冲";
const HARDWARE: &str = "硬件解码模式";
const VIDEO_QUALITY: &str = "默认画质";
const AUDIO_QUALITY: &str = "默认音质";
const LIVE_QUALITY: &str = "直播默认画质";
const CODEC: &str = "首选编码";
const DECODING: &str = "编码与解码";
const BUFFERING: &str = "网络缓冲";
const RESET_BUFFERS: &str = "恢复默认缓冲设置";
const CODEC_CHOICES: [Codec; 3] = [Codec::Av1, Codec::Hevc, Codec::Avc];

fn codec_choice(codec: Codec) -> (Codec, &'static str) {
    let label = match codec {
        Codec::Av1 => "AV1 优先",
        Codec::Hevc => "HEVC 优先",
        Codec::Avc => "AVC 兼容",
    };
    (codec, label)
}

fn codec_help(profile: &StreamPrefs) -> String {
    let order = profile
        .codecs
        .iter()
        .map(|codec| codec.label())
        .collect::<Vec<_>>()
        .join(" → ");
    format!(
        "同一画质下，按 {order} 的顺序选择可用编码。\n播放 AV1 卡顿时，可改用 HEVC。较旧的设备可选 AVC。"
    )
}

#[derive(Clone, Copy)]
struct BufferLabels {
    title: &'static str,
    help: &'static str,
    size: &'static str,
    duration: &'static str,
}

const VOD_BUFFER: BufferLabels = BufferLabels {
    title: "点播缓冲",
    help: "网络不稳定时可增加预读时长。缓冲大小限制预读数据量，调大后可能占用更多内存。",
    size: "点播缓冲大小",
    duration: "点播缓冲时长",
};
const LIVE_BUFFER: BufferLabels = BufferLabels {
    title: "直播缓冲",
    help: "直播频繁卡顿时可适当增加缓冲。缓冲过大可能增加内存占用和直播延迟。",
    size: "直播缓冲大小",
    duration: "直播缓冲时长",
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StreamPreset {
    #[default]
    Regular,
    Cellular,
}

impl StreamPreset {
    const ALL: [(Self, &'static str); 2] = [(Self::Regular, "常规网络"), (Self::Cellular, "蜂窝网络")];

    fn for_network(network: NetworkProfile, selected: Self) -> Self {
        match network.selected_choice().0 {
            NetworkProfile::Automatic => selected,
            NetworkProfile::Regular => Self::Regular,
            NetworkProfile::Cellular => Self::Cellular,
        }
    }

    fn profile(self, prefs: &MediaPrefs) -> &StreamPrefs {
        match self {
            Self::Regular => &prefs.regular,
            Self::Cellular => &prefs.cellular,
        }
    }

    fn profile_mut(self, prefs: &mut MediaPrefs) -> &mut StreamPrefs {
        match self {
            Self::Regular => &mut prefs.regular,
            Self::Cellular => &mut prefs.cellular,
        }
    }

    fn summary(self, prefs: &MediaPrefs) -> String {
        let hardware = match prefs.hardware {
            HardwareDecode::Off => "软件解码",
            HardwareDecode::Auto => "自动硬解",
            HardwareDecode::AutoCopy => "兼容硬解",
        };
        let codec = self.profile(prefs).codecs.first().copied().unwrap_or_default();
        let (_, label) = codec_choice(codec);
        format!("{label} · {hardware}")
    }
}

pub(super) fn matches_quality(title: &str, query: &str) -> bool {
    title == ENGINE
        && [
            DECODING,
            BUFFERING,
            RESET_BUFFERS,
            "首选编码顺序",
            HARDWARE,
            "硬解",
            "软件解码",
            "播放引擎",
            "高级",
            "解码缓冲",
            "解码与网络缓冲",
        ]
        .into_iter()
        .chain(CODEC_CHOICES.map(|codec| codec_choice(codec).1))
        .chain(
            [VOD_BUFFER, LIVE_BUFFER]
                .into_iter()
                .flat_map(|labels| [labels.title, labels.size, labels.duration]),
        )
        .any(|label| label.to_lowercase().contains(query))
}

impl SettingsView {
    pub(super) fn volume_limit_row(&self, cx: &Context<Self>) -> Row {
        (
            Card::PlaybackBehavior,
            "最高音量",
            "",
            Self::stepper(
                "volume-limit",
                "最高音量",
                |settings| &mut settings.media.volume.limit,
                self.settings.media.volume.limit,
                Volume::LIMIT_RANGE,
                "%",
                cx,
            )
            .into_any_element(),
        )
    }

    pub(super) fn quality_rows(&self, rows: &mut WatchRows, cx: &Context<Self>) {
        let prefs = &self.settings.media;
        let preset = StreamPreset::for_network(prefs.network, rows.panel.read(cx).preset);
        let card = Card::PlaybackQuality;
        if prefs.network.selected_choice().0 == NetworkProfile::Automatic {
            let panel = rows.panel.clone();
            let label = "编辑预设";
            if rows.matches(card, label)
                || [ENGINE, VIDEO_QUALITY, LIVE_QUALITY, AUDIO_QUALITY]
                    .iter()
                    .any(|title| rows.matches(card, title))
            {
                rows.push(
                    card,
                    crate::ui::settings::SettingRow::new(
                        label,
                        segmented(
                            "media-preset",
                            StreamPreset::ALL,
                            preset,
                            move |_, value, _, cx| {
                                panel.update(cx, |panel, _| panel.preset = value);
                                cx.notify();
                            },
                            cx,
                        ),
                    )
                    .render(cx)
                    .id(label),
                );
            }
        }
        rows.extend(profile_rows(preset, preset.profile(prefs), cx), cx);
        rows.add(
            (
                card,
                "番剧默认超分辨率",
                "硬件解码设为自动或兼容模式时可用",
                segmented(
                    "default-super-resolution",
                    SuperResolution::ALL.map(|mode| (mode, mode.label())),
                    prefs.bangumi_super_resolution,
                    |view, value, window, cx| {
                        view.edit_settings(window, cx, |settings| {
                            settings.media.bangumi_super_resolution = value
                        })
                    },
                    cx,
                )
                .into_any_element(),
            ),
            cx,
        );
        if rows.matches(card, ENGINE) {
            let entry =
                crate::SettingsDetail::Engine.entry(hint(preset.summary(prefs), cx).truncate(), cx);
            rows.push(card, div().id("playback-engine").child(entry));
        }
    }

    pub(super) fn engine_controls(&self, preset: StreamPreset, cx: &Context<Self>) -> Div {
        let prefs = &self.settings.media;
        let preset = StreamPreset::for_network(prefs.network, preset);
        let profile = preset.profile(prefs);
        let codec = segmented(
            "preferred-codec",
            CODEC_CHOICES.map(codec_choice),
            profile.codecs.first().copied().unwrap_or_default(),
            move |view, value, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    preset.profile_mut(&mut settings.media).codecs = value.preference_order().to_vec();
                });
            },
            cx,
        );
        let hardware = segmented(
            "hardware-decode",
            HardwareDecode::ALL.map(|mode| (mode, mode.label())),
            prefs.hardware,
            |view, value, window, cx| {
                view.edit_settings(window, cx, |settings| settings.media.hardware = value)
            },
            cx,
        );
        let decoding = [
            SettingRow::new(CODEC, codec).help(codec_help(profile)),
            SettingRow::new(HARDWARE, hardware).help(
                "自动模式会尝试用显卡解码。出现绿屏或花屏时，可切换到兼容模式，仍有问题再关闭硬件解码。",
            ),
        ];
        let buffers = [
            SettingRow::new(
                VOD_BUFFER.title,
                buffer_control(VOD_BUFFER, prefs.vod_buffer, |prefs| &mut prefs.vod_buffer, cx),
            )
            .help(VOD_BUFFER.help),
            SettingRow::new(
                LIVE_BUFFER.title,
                buffer_control(LIVE_BUFFER, prefs.live_buffer, |prefs| &mut prefs.live_buffer, cx),
            )
            .help(LIVE_BUFFER.help),
        ];
        let reset = buffer_reset(
            prefs,
            cx.listener(|view, _, window, cx| {
                view.edit_settings(window, cx, |settings| settings.media.reset_buffers());
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap(SECTION_GAP)
            .child(section(
                DECODING,
                Some(hint("修改后下次播放生效", cx).into_any_element()),
                decoding.map(|row| row.render(cx)),
                cx,
            ))
            .child(section(
                BUFFERING,
                Some(reset.into_any_element()),
                buffers.map(|row| row.render(cx)),
                cx,
            ))
    }
}

fn buffer_reset(
    prefs: &MediaPrefs,
    reset: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div().h(rems(22. / 14.)).when(prefs.has_custom_buffers(), |slot| {
        slot.child(
            Button::new("reset-buffers")
                .ghost()
                .small()
                .h_full()
                .icon(IconName::RotateCcw)
                .label("恢复默认")
                .accessibility_label(RESET_BUFFERS)
                .debug_selector(|| RESET_BUFFERS.into())
                .on_click(reset),
        )
    })
}

fn buffer_control(
    labels: BufferLabels,
    buffer: Buffer,
    access: fn(&mut MediaPrefs) -> &mut Buffer,
    cx: &Context<SettingsView>,
) -> Stateful<Div> {
    let field = |label, control| {
        div()
            .max_w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().text_sm().child(label))
            .child(control)
    };
    div()
        .id(labels.title)
        .min_w_0()
        .max_w_full()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap_2()
        .child(field(
            "大小",
            step_control(
                "size",
                labels.size,
                buffer.mib,
                Buffer::MIB_RANGE,
                format!("{} MiB", buffer.mib),
                move |view, value, window, cx| {
                    view.edit_settings(window, cx, |settings| access(&mut settings.media).mib = value)
                },
                cx,
            ),
        ))
        .child(field(
            "时长",
            step_control(
                "duration",
                labels.duration,
                buffer.seconds,
                Buffer::SECONDS_RANGE,
                format!("{} 秒", buffer.seconds),
                move |view, value, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        access(&mut settings.media).seconds = value
                    })
                },
                cx,
            ),
        ))
}

fn profile_rows(preset: StreamPreset, profile: &StreamPrefs, cx: &Context<SettingsView>) -> [Row; 3] {
    let preset_id: usize = match preset {
        StreamPreset::Regular => 0,
        StreamPreset::Cellular => 1,
    };
    [
        (
            Card::PlaybackQuality,
            VIDEO_QUALITY,
            "",
            choice(
                ("video-quality", preset_id),
                VIDEO_QUALITY,
                std::iter::once(VideoQualityPreference::Automatic)
                    .chain(VideoQuality::ALL.iter().copied().map(VideoQualityPreference::Fixed))
                    .map(|value| (value, value.label())),
                (profile.video_quality, profile.video_quality.label()),
                move |view, value, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        preset.profile_mut(&mut settings.media).video_quality = value;
                    })
                },
                cx,
            )
            .into_any_element(),
        ),
        (
            Card::PlaybackQuality,
            LIVE_QUALITY,
            "",
            choice(
                ("live-quality", preset_id),
                LIVE_QUALITY,
                std::iter::once(LiveQualityPreference::Automatic)
                    .chain(LiveQuality::ALL.iter().copied().map(LiveQualityPreference::Fixed))
                    .map(|value| (value, value.label())),
                (profile.live, profile.live.label()),
                move |view, value, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        preset.profile_mut(&mut settings.media).live = value;
                    })
                },
                cx,
            )
            .into_any_element(),
        ),
        (
            Card::PlaybackQuality,
            AUDIO_QUALITY,
            "",
            choice(
                ("audio-quality", preset_id),
                AUDIO_QUALITY,
                std::iter::once(AudioQualityPreference::Automatic)
                    .chain(
                        AudioQuality::ALL
                            .iter()
                            .map(|quality| AudioQualityPreference::Fixed(quality.code())),
                    )
                    .map(|value| (value, audio_label(value))),
                (profile.audio, audio_label(profile.audio)),
                move |view, value, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        preset.profile_mut(&mut settings.media).audio = value;
                    })
                },
                cx,
            )
            .into_any_element(),
        ),
    ]
}

fn audio_label(preference: AudioQualityPreference) -> String {
    let AudioQualityPreference::Fixed(code) = preference else {
        return "自动".to_owned();
    };
    match AudioQuality::from_code(code) {
        Some(quality @ (AudioQuality::Dolby | AudioQuality::Dolby30255)) => {
            format!("{} ({code})", quality.label())
        }
        Some(quality) => quality.label().to_owned(),
        None => code.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_summary_uses_the_edited_profiles_codec_and_shared_decoder() {
        let mut prefs = MediaPrefs::default();
        StreamPreset::Cellular.profile_mut(&mut prefs).codecs =
            vec![Codec::Av1, Codec::Hevc, Codec::Avc];
        assert_eq!(StreamPreset::Cellular.summary(&prefs), "AV1 优先 · 自动硬解");
        assert_eq!(StreamPreset::Regular.summary(&prefs), "AVC 兼容 · 自动硬解");
        prefs.hardware = HardwareDecode::Off;
        assert_eq!(StreamPreset::Cellular.summary(&prefs), "AV1 优先 · 软件解码");
        assert!(matches_quality(ENGINE, "av1"));
        assert!(matches_quality(ENGINE, "硬件解码"));
        assert!(!matches_quality(ENGINE, "音视频同步"));
    }

    #[test]
    fn help_reflects_saved_order_until_a_preset_is_selected() {
        let mut profile = StreamPrefs {
            codecs: vec![Codec::Av1, Codec::Avc, Codec::Hevc],
            ..StreamPrefs::default()
        };
        assert!(codec_help(&profile).contains("AV1 → AVC → HEVC"));
        profile.codecs = Codec::Hevc.preference_order().to_vec();
        assert!(codec_help(&profile).contains("HEVC → AVC → AV1"));
        assert!(!matches_quality(ENGINE, "常规网络"));
        assert!(matches_quality(ENGINE, "首选编码顺序"));
    }

    #[test]
    fn hidden_profile_selector_never_edits_a_stale_network_preset() {
        use StreamPreset::{Cellular, Regular};
        assert_eq!(StreamPreset::for_network(NetworkProfile::Regular, Cellular), Regular);
        assert_eq!(StreamPreset::for_network(NetworkProfile::Cellular, Regular), Cellular);
        let automatic = StreamPreset::for_network(NetworkProfile::Automatic, Cellular);
        assert_eq!(
            automatic,
            if cfg!(target_os = "linux") {
                Cellular
            } else {
                Regular
            }
        );
    }
}

#[cfg(all(test, debug_assertions))]
mod interaction_tests {
    use super::*;
    use gpui_kit::{Modifiers, TestAppContext, TestDispatcher, component::Root, px};

    #[derive(Default)]
    struct Buffers(MediaPrefs);

    impl Render for Buffers {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let reset = buffer_reset(
                &self.0,
                cx.listener(|view, _, _, cx| {
                    view.0.reset_buffers();
                    cx.notify();
                }),
            );
            div().w(px(720.)).child(section(
                BUFFERING,
                Some(reset.into_any_element()),
                [SettingRow::new(VOD_BUFFER.title, div()).render(cx)],
                cx,
            ))
        }
    }

    #[test]
    fn buffer_reset_only_appears_for_changes_and_leaves_decoder_and_codec_intact() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let buffers = app.update(|cx| cx.new(|_| Buffers::default()));
        let (_, cx) = app.add_window_view(|window, cx| Root::new(buffers.clone(), window, cx));
        cx.run_until_parked();
        let row = cx.debug_bounds(VOD_BUFFER.title).unwrap();
        assert!(cx.debug_bounds(RESET_BUFFERS).is_none());
        for live in [true, false] {
            buffers.update(cx, |view, cx| {
                view.0.hardware = HardwareDecode::Off;
                view.0.regular.codecs = Codec::Av1.preference_order().to_vec();
                if live {
                    view.0.live_buffer.seconds += 1;
                } else {
                    view.0.vod_buffer.mib += 8;
                }
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds(VOD_BUFFER.title).unwrap(), row);
            let reset = cx.debug_bounds(RESET_BUFFERS).unwrap();
            cx.simulate_click(reset.center(), Modifiers::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds(RESET_BUFFERS).is_none());
            cx.read(|cx| {
                let prefs = &buffers.read(cx).0;
                assert_eq!(prefs.vod_buffer, Buffer::VOD);
                assert_eq!(prefs.live_buffer, Buffer::LIVE);
                assert_eq!(prefs.hardware, HardwareDecode::Off);
                assert_eq!(prefs.regular.codecs, Codec::Av1.preference_order());
            });
        }
    }
}
