use std::num::NonZeroU64;

use media_core::source::Source;

use super::{
    AudioQuality, AudioQualityPreference, Codec, Selection, StreamCatalog, StreamOptions, VideoQuality,
    VideoQualityPreference,
};
use crate::{Application, RequestError, links::Bvid};

#[derive(Clone, Copy)]
pub enum VideoPreview {
    Hover,
    QuickLook,
}

impl VideoPreview {
    fn selection(self, catalog: &StreamCatalog) -> Selection {
        let quality = match self {
            Self::Hover => VideoQuality::P360,
            Self::QuickLook => VideoQuality::P720,
        };
        let mut selection = catalog.default_selection(
            VideoQualityPreference::Fixed(quality),
            AudioQualityPreference::Fixed(AudioQuality::Kbps132.code()),
            &[Codec::Avc],
        );
        if matches!(self, Self::Hover) {
            selection.audio = None;
        }
        selection
    }
}

impl Application {
    pub fn preview_source(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        preview: VideoPreview,
        account: &crate::accounts::PlaybackAccount,
    ) -> Result<Source, RequestError> {
        let catalog = self.streams().stream_catalog(
            bvid,
            cid,
            None,
            StreamOptions {
                guest_1080: false,
                authenticated: account.authenticated,
                cookie: account.cookie.as_ref(),
                translation: None,
            },
        )?;
        let media = self.vod_media(&catalog, preview.selection(&catalog), None, false);
        if media.candidates.is_empty() {
            return Err(RequestError::Unavailable("该视频没有可用的预览。".into()));
        }
        Ok(Source::Online(media))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::{AudioTrack, AudioTranslation, PlaybackAccess, VideoTrack};

    #[test]
    fn quick_look_keeps_audio_and_falls_back_below_720p() {
        let mut catalog = StreamCatalog {
            video: [
                VideoQuality::P1080,
                VideoQuality::P480,
                VideoQuality::P360,
                VideoQuality::P720,
            ]
            .map(|quality| VideoTrack {
                quality: quality.code(),
                label: String::new(),
                codec: Some(Codec::Avc),
                separate_audio: true,
                sources: vec![],
            })
            .into(),
            audio: vec![AudioTrack {
                quality: AudioQuality::Kbps132.code(),
                label: String::new(),
                bitrate_bps: None,
                urls: vec![],
            }],
            translations: vec![],
            translation: AudioTranslation::Off,
            access: PlaybackAccess::Full,
            advertised_formats: vec![],
            account_uid: None,
            pgc_segments: vec![],
            resume_position: None,
            referer: String::new(),
        };
        let quick = VideoPreview::QuickLook.selection(&catalog);
        assert_eq!(quick.video, 3);
        assert_eq!(quick.audio, Some(0));
        let hover = VideoPreview::Hover.selection(&catalog);
        assert_eq!(hover.video, 2);
        assert_eq!(hover.audio, None);
        catalog.video.pop();
        assert_eq!(VideoPreview::QuickLook.selection(&catalog).video, 1);
    }
}
