use storage::{backup, cache::Cache, offline};

fn main() {
    assert!(std::env::var_os("GILIGILI_PERF_WORKER").is_some());
    if let Ok(url) = std::env::var("GILIGILI_PERF_DANMAKU") {
        let Some(link) = app_core::links::VideoLink::parse(&url) else {
            std::process::exit(2);
        };
        return app_ui::soak::run_danmaku(
            backup::LocalFiles,
            media_mpv::MpvBackend::default(),
            |prefs| {
                let cache = Cache::open_or_memory(prefs.cache_max_bytes);
                Ok(app_core::Application::new(
                    adapter::connect(prefs, cache)?,
                    storage::Repositories,
                    backup::WebDav,
                    offline::LocalFiles,
                )
                .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()))
            },
            link,
        );
    }
    app_ui::soak::run_perf(
        backup::LocalFiles,
        media_mpv::MpvBackend::default(),
        |prefs| {
            let cache = Cache::open_or_memory(prefs.cache_max_bytes);
            Ok(app_core::Application::new(
                adapter::memory_soak(prefs, cache)?,
                storage::Repositories,
                backup::WebDav,
                offline::LocalFiles,
            )
            .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()))
        },
        std::env::var("GILIGILI_PERF_VIDEO").ok(),
    );
}
