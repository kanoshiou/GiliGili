use std::{io, path::PathBuf, time::Duration};
use app_core::{Application, NetworkPrefs, backup::LocalData, links::Bvid};
use media_core::playback::Backend;
use gpui_kit::{AsyncWindowContext, WeakEntity};
pub use ui_detail::playback_test::{Sample, Step};
use super::{MainView, Route, Settings, VideoId, VideoLink, VideoOpen};

pub enum Input {
    File(PathBuf),
    Online(Bvid),
}

async fn measure(
    main: WeakEntity<MainView>,
    input: Input,
    cx: &mut AsyncWindowContext,
    report: impl Fn(Sample) -> bool,
) -> gpui_kit::Result<()> {
    let detail = main.update_in(cx, |main, window, cx| {
        match input {
            Input::File(path) => main.open_local_video(path, window, cx),
            Input::Online(bvid) => main.open_detail(
                VideoLink { id: VideoId::Bv(bvid), part: None, start: None },
                VideoOpen { play_now: true, ..Default::default() },
                window,
                cx,
            ),
        }
        let Route::Detail { view, .. } = main.history.current() else {
            return Err(io::Error::other("无法进入播放页"));
        };
        view.update(cx, |view, cx| view.begin_sample(Step::Open, window, cx))?;
        Ok(view.downgrade())
    })??;
    let mut passed = true;
    for step in [Step::Open, Step::Forward, Step::Backward, Step::Refresh] {
        if !matches!(step, Step::Open) {
            detail.update_in(cx, |view, window, cx| view.begin_sample(step, window, cx))??;
        }
        loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            cx.update(|window, cx| window.draw(cx).clear(cx))?;
            if let Some(sample) = detail.update_in(cx, |view, _, _| view.take_sample())?? {
                passed &= report(sample);
                break;
            }
        }
    }
    if !passed {
        return Err(io::Error::other("播放指标未达标").into());
    }
    Ok(())
}

pub fn run(
    local: impl LocalData<Settings> + 'static,
    backend: impl Backend + 'static,
    connect: impl FnOnce(&NetworkPrefs) -> Result<Application, String> + Send + 'static,
    input: Input,
    report: impl Fn(Sample) -> bool + 'static,
) {
    let backend = move |_: &app_core::NetworkPrefs| backend;
    crate::run_with(local, backend, connect, true, move |window, cx| {
        cx.spawn_in(window, async move |main, cx| {
            if let Err(error) = measure(main, input, cx, report).await {
                eprintln!("播放测试中止，{error:#}");
                std::process::exit(1);
            }
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
    });
}
